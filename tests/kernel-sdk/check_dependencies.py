"""Check production Rust package boundaries on the selected native target."""
import argparse
import os
from pathlib import Path
import subprocess

ROOT = Path(__file__).resolve().parents[2]
UI_FORBIDDEN = (
    "mrd-application", "mrd-audio", "mrd-backend-", "mrd-capture-", "mrd-codec-",
    "mrd-decode", "mrd-encode-", "mrd-input", "mrd-kernel", "mrd-resident",
    "mrd-sdk", "mrd-service", "mrd-session", "mrd-signal-", "mrd-store-",
    "mrd-transport-", "mrd-workbench", "openh264",
)
SDK_PACKAGES = {"mrd-sdk", "mrd-kernel", "mrd-plugin-api", "mrd-pipeline-core", "mrd-proto"}
RESIDENT_IMPLEMENTATIONS = {
    "cpal", "mrd-backend-audio", "mrd-backend-capture", "mrd-backend-hardware-codec",
    "mrd-backend-input", "mrd-backend-openh264", "mrd-backend-transport",
    "mrd-capture-dxgi", "mrd-capture-macos", "mrd-capture-pipewire", "mrd-capture-winrt",
    "mrd-codec-videotoolbox", "mrd-decode", "mrd-decode-nvdec", "mrd-decode-openh264",
    "mrd-encode-nvenc", "mrd-encode-nvenc-av1", "mrd-encode-openh264", "pipewire",
    "quinn", "screencapturekit", "webrtc",
    "mrd-transport-quic-quinn", "mrd-transport-webrtc",
}


def dependencies(package, target):
    command = [os.environ.get("CARGO", "cargo"), "tree", "--offline", "--locked",
               "-p", package, "-e", "normal", "--prefix", "none", "--format", "{p}"]
    if target:
        command.extend(["--target", target])
    result = subprocess.run(command, cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE)
    return {line.split()[0] for line in result.stdout.splitlines() if line.strip()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", help="Cargo target triple (defaults to the host)")
    args = parser.parse_args()
    ui = dependencies("app", args.target)
    sdk = dependencies("mrd-sdk", args.target)
    resident = dependencies("mrd-resident", args.target)
    forbidden = {
        "app": sorted(name for name in ui if name.startswith(UI_FORBIDDEN)),
        "mrd-sdk": sorted(name for name in sdk if name.startswith("mrd-") and name not in SDK_PACKAGES),
        "mrd-resident": sorted(resident & RESIDENT_IMPLEMENTATIONS),
    }
    violations = [f"{package} links {', '.join(names)}" for package, names in forbidden.items() if names]
    if violations:
        raise SystemExit("\n".join(violations))
    print(f"UI, SDK and resident production dependency boundaries passed ({args.target or 'host'}).")


if __name__ == "__main__":
    main()
