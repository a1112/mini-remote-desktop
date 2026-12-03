"""Run against a built, catalogued desktop profile. No product identity or desktop is used."""
import concurrent.futures
import ctypes as c
import json
import os
from pathlib import Path
import shutil
import socket
import struct
import time
import subprocess
import sys
import tempfile
import unittest

PROFILE = Path(os.environ["MRD_TEST_PROFILE"]).resolve()
SUFFIX = {"darwin": ".dylib", "win32": ".dll", "linux": ".so"}[sys.platform]
EXE = ".exe" if sys.platform == "win32" else ""
SDK = c.CDLL(str(PROFILE / (("" if EXE else "lib") + "mrd_sdk" + SUFFIX)))
CALLBACK = c.CFUNCTYPE(c.c_int32, c.c_void_p, c.c_void_p, c.c_size_t)
OUT = c.POINTER(c.c_void_p)
SDK.mrd_sdk_open.argtypes = [c.c_char_p, c.c_void_p, OUT]
SDK.mrd_sdk_close.argtypes = [c.c_void_p]
SDK.mrd_sdk_close.restype = None
SDK.mrd_sdk_host_open.argtypes = [c.c_void_p, c.c_void_p, c.c_size_t, c.c_void_p, OUT]
SDK.mrd_sdk_host_request.argtypes = [c.c_void_p, c.c_void_p, c.c_size_t, CALLBACK, c.c_void_p]
SDK.mrd_sdk_host_close.argtypes = [c.c_void_p]

def request(host, command, **fields):
    payload = json.dumps({"type": command, **fields}).encode()
    responses = []
    @CALLBACK
    def collect(_, data, size):
        responses.append(json.loads(c.string_at(data, size)))
        return 0
    status = SDK.mrd_sdk_host_request(host, payload, len(payload), collect, None)
    assert status == 0 and len(responses) == 1, (command, status)
    return responses[0]

class RuntimeTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.publisher = bytes.fromhex((PROFILE / "mrd-official.pub").read_text())
        self.kernel = c.c_void_p()
        self.assertEqual(0, SDK.mrd_sdk_open(os.fsencode(PROFILE / "mrd-plugins"), self.publisher, c.byref(self.kernel)))
        self.addCleanup(SDK.mrd_sdk_close, self.kernel)

    def open_host(self, name, key, expected=0, **network):
        directory = self.root / name
        directory.mkdir(mode=0o700, exist_ok=True)
        opts = json.dumps({"data_directory": str(directory), "device_name": name, **network}).encode()
        host = c.c_void_p()
        self.assertEqual(expected, SDK.mrd_sdk_host_open(self.kernel, opts, len(opts), key, c.byref(host)))
        return host

    def test_private_session_hosts(self):
        ka, kb = os.urandom(32), os.urandom(32)
        a, b = self.open_host("controller", ka), self.open_host("target", kb)
        try:
            da = request(a, "ListDevices")["devices"][0]
            db = request(b, "ListDevices")["devices"][0]
            self.assertNotEqual(da["device_id"], db["device_id"])
            self.assertFalse(self.open_host("controller", ka, -2).value)
            self.assertEqual("E_SDK_COMMAND_DENIED", request(a, "ListDirectory")["code"])
            self.assertEqual("KernelProtocol", request(b, "GetKernelProtocol")["type"])
            self.assertEqual("E_REMOTE_SESSION_NOT_FOUND", request(a, "GetRemoteSession", session_id="missing")["code"])
        finally:
            self.assertEqual(0, SDK.mrd_sdk_host_close(a))
            self.assertEqual(0, SDK.mrd_sdk_host_close(b))
        self.assertFalse(self.open_host("controller", kb, -2).value)
        reopened = self.open_host("controller", ka)
        try:
            self.assertEqual(da, request(reopened, "ListDevices")["devices"][0])
        finally:
            self.assertEqual(0, SDK.mrd_sdk_host_close(reopened))

    @unittest.skipUnless(sys.platform == "darwin", "macOS application layout")
    def test_embedded_host_loads_the_resident_from_the_signed_app_bundle(self):
        resources = PROFILE / "MrdService.app/Contents/Resources"
        kernel, host = c.c_void_p(), c.c_void_p()
        self.assertEqual(0, SDK.mrd_sdk_open(os.fsencode(resources / "mrd-plugins"), self.publisher, c.byref(kernel)))
        self.addCleanup(SDK.mrd_sdk_close, kernel)
        directory = self.root / "bundled"
        directory.mkdir(mode=0o700)
        options = json.dumps({"data_directory": str(directory), "device_name": "bundled"}).encode()
        self.assertEqual(0, SDK.mrd_sdk_host_open(kernel, options, len(options), os.urandom(32), c.byref(host)))
        try:
            self.assertEqual("KernelProtocol", request(host, "GetKernelProtocol")["type"])
        finally:
            self.assertEqual(0, SDK.mrd_sdk_host_close(host))

    def test_invalid_host_options_keep_the_public_abi_error(self):
        host = c.c_void_p()
        self.assertEqual(-1, SDK.mrd_sdk_host_open(self.kernel, b"{", 1, os.urandom(32), c.byref(host)))
        self.assertFalse(host.value)

    def test_service_rejects_missing_or_modified_runtime(self):
        executable = self.root / ("mrd-service" + EXE)
        shutil.copy2(PROFILE / executable.name, executable)
        def probe():
            return subprocess.run([executable, "--probe-openh264"], capture_output=True, timeout=15)
        self.assertNotEqual(0, probe().returncode)
        catalog = self.root / "mrd-plugins"
        catalog.mkdir()
        shutil.copy2(PROFILE / "mrd-official.pub", self.root)
        shutil.copy2(PROFILE / "mrd-plugins/active.json", catalog)
        self.assertNotEqual(0, probe().returncode)
        entries = json.loads(json.loads((catalog / "active.json").read_text())["manifest"])["backends"]
        for entry in entries:
            path = catalog / entry["file"]
            if entry["id"] == "resident":
                path.write_bytes(b"invalid runtime image")
            else:
                shutil.copyfile(PROFILE / "mrd-plugins" / entry["file"], path)
        result = probe()
        self.assertNotEqual(0, result.returncode)
        self.assertIn(b"digest mismatch", result.stderr)

    def test_catalog_authentication(self):
        directory = self.root / "plugins"
        shutil.copytree(PROFILE / "mrd-plugins", directory)
        handle = c.c_void_p()
        def rejected(key):
            self.assertLess(SDK.mrd_sdk_open(os.fsencode(directory), key, c.byref(handle)), 0)
            self.assertFalse(handle.value)
        rejected(os.urandom(32))
        path = directory / "active.json"
        envelope = json.loads(path.read_text())
        envelope["manifest"] += " "
        path.write_text(json.dumps(envelope))
        rejected(self.publisher)
        path.unlink()
        rejected(self.publisher)

    def test_independent_capability_images_are_verified(self):
        executable = PROFILE / ("mrd-service" + EXE)
        result = subprocess.run([executable, "--probe-kernel-backends"],
                                capture_output=True, timeout=30, check=True)
        self.assertEqual({"capture", "input", "audio", "hardware-codec", "transport", "openh264"},
                         set(result.stdout.decode().split()))

        # Stage only active images. Mutating this installation must leave the
        # packaged files usable, including in the remaining SDK tests.
        staged = self.root / executable.name
        shutil.copy2(executable, staged)
        shutil.copy2(PROFILE / "mrd-official.pub", self.root)
        catalog = self.root / "mrd-plugins"
        catalog.mkdir()
        active = shutil.copy2(PROFILE / "mrd-plugins/active.json", catalog)
        entries = json.loads(json.loads(Path(active).read_text())["manifest"])["backends"]
        for entry in entries:
            filename = entry["file"]
            if entry["id"] == "audio":
                (catalog / filename).write_bytes(b"modified audio image")
                continue
            try:
                (catalog / filename).hardlink_to(PROFILE / "mrd-plugins" / filename)
            except OSError:
                shutil.copy2(PROFILE / "mrd-plugins" / filename, catalog)
        rejected = subprocess.run([staged, "--probe-kernel-backends"],
                                  capture_output=True, timeout=30)
        self.assertNotEqual(0, rejected.returncode)
        self.assertIn(b"digest mismatch", rejected.stderr)
        subprocess.run([staged, "--probe-openh264"], capture_output=True, timeout=30, check=True)

    def test_attended_lan_denial(self):
        # Reserve both loopback discovery ports before opening either runtime.
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sa, socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sb:
            sa.bind(("127.0.0.1", 0))
            sb.bind(("127.0.0.1", 0))
            pa, pb = sa.getsockname()[1], sb.getsockname()[1]
        a = self.open_host("controller", os.urandom(32), discovery_port=pa, probe_endpoints=[f"127.0.0.1:{pb}"])
        self.addCleanup(SDK.mrd_sdk_host_close, a)
        b = self.open_host("target", os.urandom(32), discovery_port=pb, probe_endpoints=[f"127.0.0.1:{pa}"])
        self.addCleanup(SDK.mrd_sdk_host_close, b)
        aid = request(a, "ListDevices")["devices"][0]["device_id"]
        bid = request(b, "ListDevices")["devices"][0]["device_id"]
        for host, peer in ((a, bid), (b, aid)):
            deadline = time.monotonic() + 12
            while True:
                candidates = request(host, "ListLanPairingCandidates")["candidates"]
                candidate = next((c for c in candidates if c["device_id"] == peer), None)
                if candidate or time.monotonic() >= deadline:
                    break
                time.sleep(0.15)
            self.assertIsNotNone(candidate, "expected a signed first-pairing candidate")
            approval = {key: candidate[key] for key in ("candidate_id", "device_id", "peer_key_id", "key_epoch", "discovery_endpoint")}
            approval["permission_ceiling"] = ["screen.view"]
            response = request(host, "ApproveLanPairing", approval=approval)
            self.assertEqual("TrustedDeviceUpdated", response["type"], response)

        session = "sdk-attended-denial"
        with concurrent.futures.ThreadPoolExecutor(1) as pool:
            pending = pool.submit(request, a, "RequestRemoteSession", request={
                "session_id": session, "target_device_id": bid, "requested_scopes": ["screen.view"],
                "access_mode": "attended", "requested_profile": None})
            deadline = time.monotonic() + 12
            while time.monotonic() < deadline:
                snapshot = request(b, "GetRemoteSession", session_id=session).get("session")
                if snapshot and snapshot["authorization_state"] == "awaiting_local_consent":
                    break
                time.sleep(0.1)
            else:
                self.fail(f"attended request did not reach the target: {pending.result(timeout=10)}")
            self.assertEqual([], snapshot["granted_scopes"])
            decision = request(b, "RespondToConsent", response={"session_id": session, "decision": "deny",
                "approved_scopes": [], "expected_policy_revision": snapshot["policy_revision"]})
            self.assertNotEqual("Error", decision["type"], decision)
            pending.result(timeout=15)
            ended = request(b, "GetRemoteSession", session_id=session)["session"]
            self.assertEqual("denied", ended["authorization_state"])
            self.assertEqual([], ended["granted_scopes"])

    def test_workbench_process(self):
        with subprocess.Popen([PROFILE / ("mrd-workbench" + EXE), self.root],
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE) as child:
            try:
                for command in ("test_list_scenarios", "test_harness_get_chain"):
                    data = json.dumps({"command": command}).encode()
                    child.stdin.write(struct.pack(">I", len(data)) + data)
                    child.stdin.flush()
                    size, = struct.unpack(">I", child.stdout.read(4))
                    self.assertLess(size, 16 * 1024 * 1024)
                    self.assertTrue(json.loads(child.stdout.read(size))["Ok"])
                child.stdin.close()
                self.assertEqual(0, child.wait(timeout=10))
            finally:
                if child.poll() is None:
                    child.kill()

if __name__ == "__main__":
    unittest.main()
