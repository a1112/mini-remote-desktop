#!/usr/bin/env python3
"""Verify a packaged minimal macOS kernel without opening the product store."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
ROLES = {"capture", "hardware-codec", "input", "openh264", "resident", "transport"}


def run_test(profile, env, package, target, test_name):
    selector = ["--lib"] if package == target else ["--test", target]
    compile_command = [os.environ.get("CARGO", "cargo"), "test", "--release", "--locked", "--no-run",
                       "--target-dir", str(profile.parent), "-p", package, *selector,
                       "--message-format=json-render-diagnostics"]
    result = subprocess.run(compile_command, cwd=ROOT, env=env, check=True, text=True,
                            stdout=subprocess.PIPE)
    artifacts = []
    for line in result.stdout.splitlines():
        if not line.startswith("{"):
            continue
        message = json.loads(line)
        if (message.get("reason") == "compiler-artifact" and message.get("executable")
                and message["target"]["name"] == target.replace("-", "_")):
            artifacts.append(message["executable"])
    if len(artifacts) != 1:
        raise RuntimeError(f"expected one {target} fixture executable, got {artifacts}")
    # The verifier's installation root is the executable directory, so the
    # scratch fixture uses the genuine signed catalogue without a debug override.
    with tempfile.NamedTemporaryFile(prefix="mrd-control-smoke-", dir=profile, delete=False) as file:
        staged = Path(file.name)
    try:
        shutil.copy2(artifacts[0], staged)
        subprocess.run([str(staged), test_name, "--ignored", "--nocapture", "--test-threads=1"],
                       cwd=ROOT, env=env, timeout=60, check=True)
    finally:
        staged.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target-dir", type=Path, default=ROOT / "target" / "mrd-remote-control")
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--capture-source", help="use the specified macOS display/window with consent")
    parser.add_argument("--native-input", action="store_true",
                        help="also verify Quartz dispatch through a test event interceptor")
    args = parser.parse_args()
    if sys.platform != "darwin":
        parser.error("the signed remote-control smoke uses macOS native media")
    profile = args.target_dir.resolve() / "release"
    bundle = profile / "MrdService.app"
    launcher = bundle / "Contents/MacOS/mrd-service"
    catalog = bundle / "Contents/Resources/mrd-plugins/active.json"
    envelope = json.loads(catalog.read_text(encoding="utf-8"))
    installed = {entry["id"] for entry in json.loads(envelope["manifest"])["backends"]}
    if installed != ROLES:
        raise RuntimeError(f"unexpected signed catalogue roles: {sorted(installed)}")
    subprocess.run(["codesign", "--verify", "--deep", "--strict", str(bundle)], check=True)
    probe = subprocess.check_output([str(launcher), "--probe-remote-control-backends"],
                                    text=True, timeout=30)
    if set(probe.split()) != ROLES - {"resident"}:
        raise RuntimeError(f"unexpected capability probe: {probe}")
    print(probe.strip(), flush=True)
    env = {name: value for name, value in os.environ.items() if not name.startswith("MRD_PERF")}
    env.pop("MRD_TEST_SIGNED_CAPTURE_SOURCE", None)
    if args.capture_source:
        env["MRD_TEST_SIGNED_CAPTURE_SOURCE"] = args.capture_source
    if args.offline:
        env["CARGO_NET_OFFLINE"] = "true"
    env.setdefault("CARGO_PROFILE_RELEASE_STRIP", "none")
    env.setdefault("MACOSX_DEPLOYMENT_TARGET", "13.0")
    run_test(profile, env, "mrd-service", "mrd-service",
             "attended_lan_remote_control_reaches_input_after_consent")
    if args.native_input:
        run_test(profile, env, "mrd-input", "macos_native",
                 "native_keyboard_pointer_drag_and_wheels_reach_the_macos_event_stream")


if __name__ == "__main__":
    main()
