# Windows Single-Application Capture Performance Design

## Goal

Complete the Windows single-window capture validation path and make performance testing reproducible for a concrete `windows:window:0xHWND` source.

## Scope

The existing WinRT/Windows Graphics Capture implementation remains the capture backend. This change closes the validation gaps around the service and benchmark entry points.

The deliverable will:

- keep the selected HWND as the source identity throughout source selection and LAN capture creation;
- preserve explicit source-loss errors without falling back to display capture;
- register the Windows loopback integration tests as Cargo targets;
- make component-matrix cases declare and validate their window-handle prerequisite;
- make missing HWND input an explicit skip with a machine-readable reason;
- run the ignored window capture performance tests when a real HWND is supplied;
- report capture latency, throughput, success ratio, and shared-texture hit rate;
- document that repeated dequeue throughput is separate from source content refresh rate.

## Architecture

Rdesk and mrd-service continue to select and own a concrete HWND source. The service chooses WinRT CPU capture when a hardware shared-texture path is unavailable or when scaling requires a CPU path. It chooses shared WinRT capture when the encoder can consume shared BGRA frames.

The component runner will inspect the case metadata before starting the test. Cases requiring a window handle will skip with an explicit reason when `MRD_CAPTURE_WINDOW_HWND` is absent or invalid. With a valid handle, the runner will preserve the environment value and require a result report.

The Windows QUIC loopback test remains an ignored hardware canary. Its PowerShell wrapper will build the registered test target, execute it with report-only controls, collect CPU, working-set, GPU-counter, and capture/encode/transport/decode timing data, and leave the JSON report under the requested artifact directory. The current target stops at NVDEC decode, so the report does not claim a D3D11 Present measurement.

## Testing

Pure Rust tests will cover component prerequisite decisions and result semantics. Cargo target registration will be verified with a no-run build. Existing WinRT unit tests will remain the fast baseline.

On an interactive Windows desktop, the CPU and shared-texture window tests will run with a visible, continuously updating HWND. The report will include p50, p95, p99, success ratio, throughput, and zero-copy ratio. The end-to-end loopback canary will measure capture-to-NVDEC timing and target/measured FPS separately. Capture-call throughput is reported independently, while content refresh rate remains unknown unless a fresh-frame timestamp is available.

## Acceptance

- `windows:window:0xHWND` can be selected and routed to WinRT window capture.
- Component cases skip clearly when no HWND is configured and pass with a valid HWND.
- Windows integration test targets are discoverable by Cargo.
- A real-window run emits a result JSON and summary instead of silently passing without measurements.
- Window capture failures retain window-specific diagnostics and never select a display fallback.
- Performance reports distinguish frame dequeue throughput from content refresh rate.

