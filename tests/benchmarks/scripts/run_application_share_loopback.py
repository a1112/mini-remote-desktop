"""Run the signed mrd-service application-view fixture against two owned macOS apps."""
import argparse
from contextlib import contextmanager
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import sys
import tempfile
import time

CASE = "lan_discovery::tests::attended_macos_application_share_loopback"


@contextmanager
def with_signed_catalog(binary):
    if (binary.parent / "mrd-plugins" / "active.json").is_file():
        yield binary
        return
    profile = binary.parent.parent
    if binary.parent.name != "deps" or not (profile / "mrd-plugins" / "active.json").is_file():
        raise ValueError("build a matching signed backend catalog before running the service test")
    with tempfile.NamedTemporaryFile(prefix="mrd-application-test-", dir=profile, delete=False) as temp:
        staged = Path(temp.name)
    try:
        shutil.copy2(binary, staged)
        yield staged
    finally:
        staged.unlink()


def exercise(service_test, work, children, env):
    command = [str(service_test), CASE, "--exact", "--ignored", "--nocapture", "--test-threads=1"]
    with tempfile.TemporaryFile(mode="w+") as log:
        test = subprocess.Popen(command, env=env, stdout=log, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 65
            while test.poll() is None:
                if (work / "restart-target").exists() and len(children) == 2 and children[0].poll() is not None:
                    exe = children[0].args[0]
                    children.append(subprocess.Popen([exe, str(work), "relaunch"]))
                if time.monotonic() >= deadline:
                    raise TimeoutError("application share loopback exceeded 65 seconds")
                time.sleep(0.05)
        finally:
            if test.poll() is None:
                test.kill()
                test.wait()
        log.seek(0)
        return test.returncode, log.read()


def run(service_test, output):
    source = Path(__file__).with_name("MacosApplicationShareFixture.swift")
    with tempfile.TemporaryDirectory(prefix="rdesk-application-windows-") as temp:
        work = Path(temp)
        binary = work / "windows"
        subprocess.run(["xcrun", "swiftc", str(source), "-o", str(binary)], check=True)
        children = []
        try:
            for role in ("target", "cover"):
                name = "RdeskFixture" + role.title()
                contents = work / (name + ".app") / "Contents"
                exe = contents / "MacOS" / name
                exe.parent.mkdir(parents=True)
                shutil.copy2(binary, exe)
                with (contents / "Info.plist").open("wb") as plist:
                    plistlib.dump(dict(CFBundleExecutable=name, CFBundleName=name, CFBundlePackageType="APPL",
                                       CFBundleIdentifier="org.rdesk.fixture." + role,
                                       CFBundleVersion="1", LSUIElement=True), plist)
                subprocess.run(["codesign", "-s", "-", "--force", str(contents.parent)], check=True)
                children.append(subprocess.Popen([str(exe), str(work), role]))
            for child, role in zip(children, ("target", "cover")):
                ready = work / (role + "-ready")
                deadline = time.monotonic() + 10
                while not ready.is_file() and child.poll() is None and time.monotonic() < deadline:
                    time.sleep(0.05)
                if not ready.is_file() or int(ready.read_text()) != child.pid:
                    raise RuntimeError(f"{role} fixture window failed to start")
            env = {k: v for k, v in os.environ.items() if not k.startswith("MRD_")}
            env.update(MRD_APPLICATION_SHARE_FIXTURE=str(work), MRD_MACOS_RENDER_PROXY_COMPRESSED_MEDIA="0")
            status, transcript = exercise(service_test, work, children, env)
            if output:
                output.write_text(transcript, encoding="utf-8")
            print(transcript, end="")
            return status or int("1 passed" not in transcript or "MRD_APPLICATION_SHARE_RESULT" not in transcript)
        finally:
            for role in ("target", "cover", "relaunch"):
                (work / ("quit-" + role)).touch()
            for child in children:
                try:
                    child.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    child.terminate()
                    child.wait(timeout=3)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--service-test", required=True, type=Path,
                        help="mrd-service --lib test binary in a signed Cargo profile or its deps directory")
    parser.add_argument("--output", type=Path, help="optional text transcript; stores counts only")
    args = parser.parse_args()
    with with_signed_catalog(args.service_test.resolve()) as test:
        sys.exit(run(test, args.output))
