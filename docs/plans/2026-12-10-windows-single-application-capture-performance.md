# Windows Single-Application Capture Performance Implementation Plan

> **For Claude:** REQUIRED SUB-SKILL: Use superpowers:executing-plans to implement this plan task-by-task.

**Goal:** Close the Windows single-window capture validation gaps and provide reproducible performance reports for a concrete `windows:window:0xHWND` source.

**Architecture:** Keep WinRT/Windows Graphics Capture and the existing mrd-service source-routing path. Add explicit prerequisite handling to the component runner, register the ignored Windows integration targets in the integration-test crate, and make the perf harness distinguish a measured run from an unavailable interactive-window environment.

**Tech Stack:** Rust workspace, Windows.Graphics.Capture, PowerShell component-matrix scripts, serde JSON reports, Cargo integration-test targets.

---

### Task 1: Make component prerequisite decisions testable

**Files:**
- Modify: `tests/component-matrix/scripts/component_matrix_common.ps1`
- Create: `tests/component-matrix/scripts/test_component_matrix_common.ps1`

**Step 1: Write the failing test**

Add a PowerShell test for `Get-ComponentMatrixUnsupportedReason` covering a case with `requires_window_handle = true` and no `MRD_CAPTURE_WINDOW_HWND`. Expect `window_handle_unavailable`. Add a second case with a valid `MRD_CAPTURE_WINDOW_HWND` and expect no unsupported reason.

**Step 2: Run the test to verify it fails**

Run `powershell -ExecutionPolicy Bypass -File tests/component-matrix/scripts/test_component_matrix_common.ps1`.

Expected result is failure because the helper currently checks only DXGI prerequisites.

**Step 3: Implement the smallest change**

Extend `Get-ComponentMatrixUnsupportedReason` with an optional window-handle check. Treat a non-empty `MRD_CAPTURE_WINDOW_HWND` as available. Do not parse or launch a window from the generic helper.

**Step 4: Run the test to verify it passes**

Run the same PowerShell command and confirm all assertions pass.

**Step 5: Commit**

```powershell
git add tests/component-matrix/scripts/component_matrix_common.ps1 tests/component-matrix/scripts/test_component_matrix_common.ps1
git commit -m "test: gate window capture cases on HWND availability"
```

### Task 2: Apply the window prerequisite in the component runner

**Files:**
- Modify: `tests/component-matrix/scripts/run_component_case.ps1`
- Modify: `tests/component-matrix/scripts/component_matrix_common.ps1`

**Step 1: Write the failing test**

Extend the script test to invoke the runner with a temporary case requiring a window handle and no environment variable. Expect exit code 0 with a skip message containing `window_handle_unavailable`. Add a valid-handle path that confirms `MRD_CAPTURE_WINDOW_HWND` is passed through to the child command.

**Step 2: Run the test to verify it fails**

Run the script test. It will currently execute the test without a prerequisite decision and fail because no result JSON is produced.

**Step 3: Implement the smallest change**

Pass the current process value of `MRD_CAPTURE_WINDOW_HWND` into the prerequisite helper. When the helper returns a reason, print a deterministic skip message and exit 0 before creating a run directory. Keep the existing result requirement for measured runs.

**Step 4: Run the test to verify it passes**

Run the script test and verify both skip and configured paths.

**Step 5: Commit**

```powershell
git add tests/component-matrix/scripts/run_component_case.ps1 tests/component-matrix/scripts/component_matrix_common.ps1
git commit -m "fix: skip window component cases without an HWND"
```

### Task 3: Register Windows integration tests with Cargo

**Files:**
- Modify: `tests/integration/Cargo.toml`

**Step 1: Write the failing verification**

Run `cargo test -p integration-tests --test windows_capture_quic_present --no-run` and `cargo test -p integration-tests --test windows_capture_fresh_wait --no-run`.

Expected result is failure with `no test target named`.

**Step 2: Implement the smallest change**

Add explicit `[[test]]` entries for both files with names matching the requested Cargo targets. Preserve the existing package-level Windows dependencies and do not add a second crate.

**Step 3: Run the verification**

Run both no-run commands again. On Windows they should compile the targets. On unsupported hosts Cargo should accept the target and compile the `cfg(windows)` crate as an empty test binary.

**Step 4: Commit**

```powershell
git add tests/integration/Cargo.toml
git commit -m "build: register Windows capture integration tests"
```

### Task 4: Make window perf tests fail clearly when requested without a handle

**Files:**
- Modify: `crates/mrd-capture-winrt/tests/perf_capture.rs`
- Modify: `tests/component-matrix/cases/capture.winrt_window.json`
- Modify: `tests/component-matrix/cases/capture.winrt_window_shared.json`

**Step 1: Write the failing test**

Add a pure helper test for parsing the environment contract. An absent value should return `WindowPerfInput::Unavailable`. A malformed value should return an error that includes `MRD_CAPTURE_WINDOW_HWND`. A valid decimal, hexadecimal, or canonical source id should return the parsed handle.

**Step 2: Run the test to verify it fails**

Run `cargo test -p mrd-capture-winrt --test perf_capture parse_window_perf_input -- --nocapture`.

Expected result is failure because the helper does not exist.

**Step 3: Implement the smallest change**

Extract environment parsing into a helper. Keep interactive component-matrix behavior as an explicit unavailable result, while direct ignored test invocation should fail with a clear assertion when the case was requested through `MRD_COMPONENT_CASE_NAME`. Include input mode in the JSON result so reports state whether the handle came from environment or canonical source id.

**Step 4: Run the test to verify it passes**

Run the focused test and then `cargo test -p mrd-capture-winrt --tests`.

**Step 5: Commit**

```powershell
git add crates/mrd-capture-winrt/tests/perf_capture.rs tests/component-matrix/cases/capture.winrt_window.json tests/component-matrix/cases/capture.winrt_window_shared.json
git commit -m "test: make window capture perf input explicit"
```

### Task 5: Add a reproducible Windows performance command and report fields

**Files:**
- Modify: `tests/benchmarks/scripts/run_windows_capture_quic_present.ps1`
- Modify: `tests/integration/windows_capture_quic_present.rs`
- Modify: `tests/integration/windows_loopback_fixture.rs` only if needed

**Step 1: Write the failing test**

Add a Rust unit test for the loopback report contract that verifies the JSON distinguishes `source_fps`, `measured_fps`, and `capture_throughput_fps`. Add a PowerShell smoke test that checks the runner exposes the window-capture selection and report-only options without starting a benchmark.

**Step 2: Run the tests to verify they fail**

Run the focused Rust test and PowerShell smoke test. The new field and smoke-test contract should fail before implementation.

**Step 3: Implement the smallest change**

Add a report field for capture-call throughput where it is available. Keep capture-to-NVDEC timing and measured FPS explicit. The current integration target does not include a D3D11 Present boundary. Add runner parameters for an explicit window HWND and pass it as `MRD_CAPTURE_WINDOW_HWND` only for the component perf path, without changing the existing dedicated animated-window loopback fixture.

**Step 4: Run the tests to verify they pass**

Run the focused Rust test, the PowerShell smoke test, and the existing script unit tests.

**Step 5: Commit**

```powershell
git add tests/benchmarks/scripts/run_windows_capture_quic_present.ps1 tests/integration/windows_capture_quic_present.rs tests/integration/windows_loopback_fixture.rs
git commit -m "perf: report Windows window capture throughput separately"
```

### Task 6: Verify the implementation and collect Windows measurements

**Files:**
- No source changes expected.

**Step 1: Run fast checks**

```powershell
cargo fmt --all -- --check
cargo test -p mrd-capture-winrt --tests
cargo test -p mrd-service windows_capture_source_refs_parse_display_and_window_ids --lib
cargo test -p integration-tests --test windows_capture_quic_present --no-run
cargo test -p integration-tests --test windows_capture_fresh_wait --no-run
powershell -ExecutionPolicy Bypass -File tests/component-matrix/scripts/test_component_matrix_common.ps1
```

**Step 2: Run the real HWND component cases**

Set `MRD_CAPTURE_WINDOW_HWND` to a visible, continuously updating window. Run the CPU and shared cases through `run_component_case.ps1`. Preserve each result directory and record p50, p95, p99, throughput, success ratio, and zero-copy ratio.

**Step 3: Run the end-to-end canary**

Use `run_windows_capture_quic_present.ps1` with report-only enabled. Record capture-to-NVDEC p50/p95/p99, capture-call throughput, measured FPS, CPU percentage, working set, and GPU counters. Treat content refresh rate as unknown unless a fresh-frame timestamp is measured.

**Step 4: Review the acceptance checklist**

Confirm source selection, no display fallback on window loss, explicit skip behavior without HWND, Cargo target discovery, JSON report creation for measured runs, and the distinction between dequeue throughput and content refresh rate.

**Step 5: Commit final fixes only if needed**

Use a focused commit for any verification-driven correction.

---

