# macOS browser control acceptance

本机实测入口：在 `apps/Rdesk` 运行 `pnpm test:browser:macos`。先启动
Rdesk 和 Vite，将当前临时密码保存在仓库外的私有文件，设置下方环境变量。
Debug 和 Release 构建默认都需要在受控端 Rdesk 确认本次画面、鼠标和键盘权限。
测试驱动等待操作者作出决定后，再检查签名会话和授权。
真实解码、验证路由、输入确认、原生文字及释放全部成立才算通过。

macOS 钥匙串、屏幕录制、辅助功能和输入监控仍由系统授权管理。

This harness verifies the production guest-browser path through real WebRTC
decoding and input delivered to a native AppKit window. It
does not inject events itself and does not treat a browser API response as
proof of OS input. The Swift observer filters on CoreGraphics'
`eventSourceUnixProcessID` field for the supplied `mrd-service` PID and uses a
listen-only tap, so matching events are still delivered to the foreground
application. There is no application-defined event marker. The observer stays
alive until the runner writes an explicit stop marker after the browser driver
has released all pressed inputs.

The bundled browser driver uses the current production server, target device
code, the normal attended-consent protocol, and a short-lived password without
placing credentials in this repository. The default run waits for approval in the target Rdesk UI. The service
produces the signed grant and input scopes after that decision. A caller may
supply a custom driver after
`--` for negative tests. The runner and driver first perform read-only local IPC preflight, verify the
registered device and authenticated signaling state, and compare the Vite
`SERVER_API_URL` with the service's safe public API URL before submitting the
temporary password.
The runner passes these paths to the driver:

| Variable | Meaning |
| --- | --- |
| `MRD_SERVICE_PID` | Optional override; otherwise the runner obtains the PID from read-only local IPC |
| `MRD_MACOS_OBSERVER_READY` | Ready marker written after the CGEvent tap is enabled |
| `MRD_MACOS_OBSERVER_OUTPUT` | JSONL event evidence written by the observer |
| `MRD_MACOS_BROWSER_CONTROL_REPORT_DIR` | Directory for the runner report |
| `MRD_BROWSER_DEVICE_ID` | Registered target device ID used by the production guest flow |
| `MRD_BROWSER_PASSWORD_FILE` | Caller-owned temporary-password file; never copied into evidence |
| `MRD_BROWSER_URL` | Vite dev-server URL (default `http://127.0.0.1:9531`) |
| `MRD_PLAYWRIGHT_MODULE` | Playwright ESM module (default package `playwright`; Codex runtime may use `/absolute/path/to/playwright/index.mjs`) |

The runner also starts a small foreground AppKit target window. The browser
driver derives a safe point inside that window from
`MRD_MACOS_CONTROL_TARGET_READY`; the target records what WindowServer
delivered to the foreground app, while the separate listen-only observer
records the global CGEvent stream. Both records must contain the resolved local
`mrd-service` PID for a pass.

Run it on an unlocked Mac with Screen Recording and Accessibility granted to
the running `mrd-service` identity. The listen-only observer needs Input
Monitoring in its own execution context. Existing active sessions block the
test before it starts. Start Vite separately with `pnpm --dir apps/Rdesk dev`:

```bash
MRD_BROWSER_DEVICE_ID=<registered-device-id> \
MRD_BROWSER_PASSWORD_FILE=/secure/path/password \
MRD_PLAYWRIGHT_MODULE=/absolute/path/to/playwright/index.mjs \
node tests/browser-control-macos/run.mjs \
  --timeout-ms 120000
```

Omit the `-- <driver>` suffix to use the bundled production-source driver. A
custom driver is useful only for negative tests; an exit code of zero by itself
cannot pass because the browser evidence, PID-filtered observer, and foreground
AppKit receiver are all asserted.

The driver performs the production guest-browser flow, waits for the service's
normal consent result, waits for two decoded WebRTC video frames and calls
`markVideoReady`, then sends at least one pointer move and button down/up, one
key down/up, and one vertical or horizontal wheel event. Every input call must
resolve its signed acknowledgement before the driver releases inputs and
exits. It may read `MRD_BROWSER_PASSWORD_FILE` or another caller-owned secret
source. Do not put passwords, JWTs, or private keys in driver arguments because
the runner records only the driver executable name but shell history and
process lists may still expose arguments.

The runner writes `report.json`, `report.md`, and `macos-events.jsonl` under
`artifacts/e2e/browser-control-macos/<timestamp>/` by default. Exit status is:

- `0`: browser driver completed and all required PID-filtered macOS input events were observed;
- `1`: driver, observer, or event assertions failed;
- `2`: a prerequisite is blocked, including platform, permissions, credentials,
  or a pending consent decision. A default run can return `2` until the user approves the request in Rdesk.

The browser deadline is bounded by `--timeout-ms`; native observer/fixture
processes receive an additional 15-second cleanup allowance, and a timed-out
driver receives a bounded cleanup interval before forced termination.

The observer and AppKit target binaries are compiled with the local macOS Swift
toolchain into the evidence directory. Pass `--observer /path/to/MacosInputObserver`
or `--target /path/to/MacosControlTarget` to reuse prebuilt binaries. The
assertion regression tests can run without macOS or a service:

```bash
node --test tests/browser-control-macos/*.test.mjs
```
