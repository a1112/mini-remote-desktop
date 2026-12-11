# Shared Texture Loopback Quality Implementation Plan

> **For Claude:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Connect the Windows shared-texture loopback through NVDEC shared output and D3D11 Present, reduce avoidable synchronization in the shared handoff, and produce window and primary-display quality and latency reports at 20, 30, and 40 Mbps.

**Architecture:** The integration harness will create a separate D3D11 Present target and pass its device pointer to NVDEC. `shared_both` will carry shared BGRA into NVENC, QUIC media v3 across the local datagram pair, shared NV12 out of NVDEC, and a leased shared frame into the D3D11 renderer. Capture source selection, latency boundaries, and quality sampling will remain harness concerns so CPU and existing shared-capture paths keep their contracts.

**Tech Stack:** Rust 2021, Windows Graphics Capture, D3D11, NVENC, NVDEC, Quinn datagram loopback, `serde_json`, PowerShell benchmark runners, and ignored NVIDIA hardware tests.

---

### Task 1: Add pure source, timing, and report contracts

**Files:**
- Modify: `tests/integration/windows_capture_quic_present.rs`
- Test: `tests/integration/windows_capture_quic_present.rs` unit-test modules

**Step 1: Write the failing tests**

Add tests for source parsing, bitrate labels, percentile summaries, and a report contract that requires a Present boundary, a memory path, and separate quality sampling time.

**Step 2: Run the focused tests to verify they fail**

Run `cargo +1.98.0 test --locked -p integration-tests --test windows_capture_quic_present report_contract -- --nocapture`.

Expected result is a compile failure for the missing helpers or a failed assertion for the missing report fields.

**Step 3: Implement the minimal helpers**

Add small enums and pure functions for window or monitor source selection, bitrate parsing, percentile description, and report field construction. Keep environment access in the test entrypoint.

**Step 4: Run the focused tests to verify they pass**

Run the same focused cargo test command and expect all report-contract tests to pass.

**Step 5: Commit**

Run `git add tests/integration/windows_capture_quic_present.rs` and commit with `test: define shared loopback report contracts`.

### Task 2: Add shared NVDEC-to-render conversion and Present target setup

**Files:**
- Modify: `tests/integration/windows_capture_quic_present.rs`
- Modify: `tests/integration/Cargo.toml`
- Test: `tests/integration/windows_capture_quic_present.rs`

**Step 1: Write the failing tests**

Add a unit test for converting a shared `NvdecDecodedFrame` with a GPU lease into a shared `RenderFrame`. Add a contract test for an independent Present target requirement in the shared path.

**Step 2: Run the focused tests to verify they fail**

Run `cargo +1.98.0 test --locked -p integration-tests --test windows_capture_quic_present shared_render -- --nocapture`.

Expected result is a compile failure because the conversion and target helpers do not exist.

**Step 3: Implement the minimal shared render setup**

Add the Windows-only D3D11/Win32 dependency features needed by the integration target. Create a small benchmark sink window that can be hidden after creation, instantiate `D3d11Renderer`, attach it to that sink, and pass `renderer.device_ptr()` to the codec-specific NVDEC constructor. Convert `D3D11SharedNv12` and `D3D11SharedP010` frames with their leases and call `upload_frame` followed by `drain_present_events`.

**Step 4: Run the focused tests to verify they pass**

Run the focused cargo test command and then `cargo +1.98.0 check --locked -p integration-tests --test windows_capture_quic_present` on the Windows host.

**Step 5: Commit**

Run `git add tests/integration/Cargo.toml tests/integration/windows_capture_quic_present.rs` and commit with `feat: connect shared decode output to d3d11 present`.

### Task 3: Add quality sampling statistics before GPU readback

**Files:**
- Modify: `tests/integration/windows_capture_quic_present.rs`
- Test: `tests/integration/windows_capture_quic_present.rs` unit-test modules

**Step 1: Write the failing tests**

Add deterministic tests for downsampled luma MSE, PSNR, SSIM, zero-error identical images, and a report that keeps quality readback duration separate from E2E duration.

**Step 2: Run the focused tests to verify they fail**

Run `cargo +1.98.0 test --locked -p integration-tests --test windows_capture_quic_present quality_stats -- --nocapture`.

Expected result is a compile failure for the missing quality-stat functions.

**Step 3: Implement the minimal CPU statistics**

Add a small luma sample buffer and numerically stable MSE, PSNR, and SSIM calculations. Clamp zero-error PSNR to a documented finite sentinel. Keep this code independent from Windows resource ownership.

**Step 4: Run the focused tests to verify they pass**

Run the same focused cargo test command and expect all quality-stat tests to pass.

**Step 5: Commit**

Run `git add tests/integration/windows_capture_quic_present.rs` and commit with `test: add desktop quality statistics`.

### Task 4: Add source and decoded shared-texture readback for sampled frames

**Files:**
- Modify: `tests/integration/windows_capture_quic_present.rs`
- Modify: `tests/integration/Cargo.toml`
- Test: `tests/integration/windows_capture_quic_present.rs` unit-test modules

**Step 1: Write the failing tests**

Add a report contract test requiring source and decoded sample counts to match, and a resource-layout test covering even NV12 dimensions and staging row pitch.

**Step 2: Run the focused tests to verify they fail**

Run `cargo +1.98.0 test --locked -p integration-tests --test windows_capture_quic_present quality_readback -- --nocapture`.

Expected result is a compile failure for the missing readback contract or a failed layout assertion.

**Step 3: Implement the minimal GPU readback**

Open source BGRA shared handles and decoder Y-plane handles on the renderer device. Cache staging textures by dimensions and format. Read back only every configurable sample interval after Present, crop to valid frame dimensions, downsample, and feed the luma statistics. Record readback duration outside the request-to-Present timer.

**Step 4: Run the focused tests to verify they pass**

Run the focused cargo test command and then a Windows release compile of the integration target.

**Step 5: Commit**

Run `git add tests/integration/Cargo.toml tests/integration/windows_capture_quic_present.rs` and commit with `feat: sample shared desktop quality`.

### Task 5: Reduce shared capture and NVENC handoff synchronization

**Files:**
- Modify: `crates/mrd-capture-winrt/src/windows_impl.rs`
- Modify: `crates/mrd-encode-nvenc/src/lib.rs`
- Test: `crates/mrd-capture-winrt` unit tests and `crates/mrd-encode-nvenc` unit tests

**Step 1: Write the failing tests**

Add pure lifecycle tests for a three-slot shared capture handoff and for recycling a registered NVENC shared input only after its GPU completion marker. Add a report flag test that identifies direct shared input versus the existing intermediate-slot path.

**Step 2: Run the focused tests to verify they fail**

Run `cargo +1.98.0 test --locked -p mrd-capture-winrt shared_slot --lib` and `cargo +1.98.0 test --locked -p mrd-encode-nvenc shared_input --lib`.

Expected result is a compile failure for the missing slot state or a failed lifecycle assertion.

**Step 3: Implement the minimal lifecycle changes**

Replace the single reusable shared capture target with a bounded three-slot pool whose slots carry the shared handle and completion state. Cache opened shared inputs and registration state in NVENC. Recycle a slot after its completion query is ready. Enable direct shared input only when the source handle, adapter, and lifetime checks pass. Keep the current copy-to-registered-slot path as an explicit fallback with a diagnostic reason.

**Step 4: Run the focused tests to verify they pass**

Run both focused cargo test commands, then run the existing ignored shared NVENC component test in release mode on the NVIDIA host.

**Step 5: Commit**

Run `git add crates/mrd-capture-winrt/src/windows_impl.rs crates/mrd-encode-nvenc/src/lib.rs` and commit with `perf: recycle shared capture and nvenc slots`.

### Task 6: Complete the dual-source loopback runner

**Files:**
- Modify: `tests/integration/windows_capture_quic_present.rs`
- Modify: `tests/benchmarks/scripts/run_windows_capture_quic_present.ps1`
- Modify: `tests/benchmarks/scripts/test_windows_capture_quic_present.ps1`
- Test: `tests/benchmarks/scripts/test_windows_capture_quic_present.ps1`

**Step 1: Write the failing script contract checks**

Require source selection, monitor index, quality interval, Present target handling, and 20/30/40 Mbps matrix forwarding.

**Step 2: Run the script contract to verify it fails**

Run `powershell -ExecutionPolicy Bypass -File tests/benchmarks/scripts/test_windows_capture_quic_present.ps1`.

Expected result is a failed assertion for the new parameters.

**Step 3: Implement the runner changes**

Add `-Source`, `-MonitorIndex`, `-QualityEvery`, and `-PresentMode` forwarding. Add a matrix mode that runs both sources at 20, 30, and 40 Mbps into fresh report directories. Preserve explicit window HWND validation and report-only mode.

**Step 4: Run the script contract to verify it passes**

Run the same PowerShell command and expect the contract to pass.

**Step 5: Commit**

Run `git add tests/benchmarks/scripts/run_windows_capture_quic_present.ps1 tests/benchmarks/scripts/test_windows_capture_quic_present.ps1 tests/integration/windows_capture_quic_present.rs` and commit with `test: add desktop bitrate matrix runner`.

### Task 7: Run hardware matrix and verify deliverables

**Files:**
- Create: `artifacts/benchmarks/<date>/windows-capture-quic-quality/...` reports generated by the runner
- Verify: all modified Rust and PowerShell paths

**Step 1: Build the release integration target**

Run `cargo +1.98.0 test --release --locked -p integration-tests --test windows_capture_quic_present --no-run`.

Expected result is a successful Windows release build.

**Step 2: Run the six real-desktop cases**

Run the matrix runner for the selected visible window and primary display at 20, 30, and 40 Mbps with 300 measured frames and a 30-frame quality interval. Capture `nvidia-smi` and GPU engine samples with each run.

**Step 3: Verify report consistency**

Check that source and decoded sample counts match, all successful frames have a Present event or an explicit skip reason, QUIC reassembly errors are zero, actual bitrate is reported, and the E2E distributions include p50 and p95.

**Step 4: Run repository verification**

Run `cargo +1.98.0 test --locked -p mrd-capture-winrt --lib`, `cargo +1.98.0 test --locked -p mrd-encode-nvenc --lib`, `cargo +1.98.0 test --locked -p mrd-render-d3d11 --lib`, the integration report-contract tests, the PowerShell script contract, `cargo +1.98.0 build --locked -p mrd-service`, and `git diff --check`.

**Step 5: Commit implementation and reports**

Stage only the requested source, test, script, plan, and generated quality-report files. Commit with `perf: measure shared desktop loopback quality and latency`.
