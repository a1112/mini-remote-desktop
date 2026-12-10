$ErrorActionPreference = "Stop"

$scriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
. (Join-Path $scriptDir "component_matrix_common.ps1")

function Assert-Equal($Actual, $Expected, [string]$Message) {
  if ($Actual -ne $Expected) {
    throw "$Message. Expected '$Expected', got '$Actual'"
  }
}

function Assert-True($Condition, [string]$Message) {
  if (-not $Condition) {
    throw $Message
  }
}

$dxgiCase = [pscustomobject]@{ requires_dxgi_output = $true }
Assert-Equal (Get-ComponentMatrixUnsupportedReason -Case $dxgiCase -DxgiOutputAvailable $false) `
  "dxgi_output_unavailable" "DXGI component case is skipped without an attached output"
Assert-Equal (Get-ComponentMatrixUnsupportedReason -Case $dxgiCase -DxgiOutputAvailable $true) `
  $null "DXGI component case remains runnable with an attached output"

$windowCase = [pscustomobject]@{ requires_window_handle = $true }
Assert-Equal (Get-ComponentMatrixUnsupportedReason -Case $windowCase -DxgiOutputAvailable $true -WindowHandleAvailable $false) `
  "window_handle_unavailable" "Window component case is skipped without an HWND"
Assert-Equal (Get-ComponentMatrixUnsupportedReason -Case $windowCase -DxgiOutputAvailable $true -WindowHandleAvailable $true) `
  $null "Window component case remains runnable with an HWND"

$matrixRunner = Get-Content -Raw (Join-Path $scriptDir "run_component_matrix.ps1")
Assert-True ($matrixRunner -match "capture\.winrt_window\.json") `
  "Full component matrix should include the WinRT window capture case"
Assert-True ($matrixRunner -match "capture\.winrt_window_shared\.json") `
  "Full component matrix should include the WinRT shared window capture case"

$windowCase = [pscustomobject]@{ requires_window_handle = $true }
$savedWindowHandle = [Environment]::GetEnvironmentVariable("MRD_CAPTURE_WINDOW_HWND", "Process")
$hadWindowHandle = $null -ne $savedWindowHandle
try {
  Remove-Item Env:MRD_CAPTURE_WINDOW_HWND -ErrorAction SilentlyContinue
  Assert-Equal (Get-ComponentMatrixUnsupportedReason -Case $windowCase -DxgiOutputAvailable $true) `
    "window_handle_unavailable" "Window component case is skipped without a window handle"

  $env:MRD_CAPTURE_WINDOW_HWND = "0x1234"
  Assert-Equal (Get-ComponentMatrixUnsupportedReason -Case $windowCase -DxgiOutputAvailable $true) `
    $null "Window component case remains runnable with a window handle"

  Assert-Equal (Get-ComponentMatrixUnsupportedReason -Case $windowCase -DxgiOutputAvailable $true -WindowHandleAvailable $false) `
    "window_handle_unavailable" "Explicit window availability overrides the environment"
} finally {
  if ($hadWindowHandle) {
    $env:MRD_CAPTURE_WINDOW_HWND = $savedWindowHandle
  } else {
    Remove-Item Env:MRD_CAPTURE_WINDOW_HWND -ErrorAction SilentlyContinue
  }
}

$powerShellHost = Get-CurrentPowerShellExecutable
Assert-True (Test-Path $powerShellHost) "Current PowerShell executable should resolve to an existing file"

$tmp = Join-Path ([System.IO.Path]::GetTempPath()) ("mrd-component-common-{0}" -f ([guid]::NewGuid()))
New-Item -ItemType Directory -Force -Path $tmp | Out-Null
$runnerCasePath = $null
$savedPath = $env:PATH
try {
  $repo = (Resolve-Path (Join-Path $scriptDir "../../..")).Path
  $runner = Join-Path $scriptDir "run_component_case.ps1"
  $token = [guid]::NewGuid().ToString("N")
  $runnerCaseName = "capture.window-prereq-$token"
  $runnerComponent = "window-prereq-$token"
  $runnerCaseRelativePath = "tests/component-matrix/scripts/.tmp-$token.json"
  $runnerCasePath = Join-Path $repo $runnerCaseRelativePath
  [ordered]@{
    component = $runnerComponent
    crate = "mrd-missing-prereq-crate"
    backend = "window_prereq"
    test_name = "missing_test"
    case_name = $runnerCaseName
    requires_window_handle = $true
    sample_count = 1
    threshold_file = "capture.json"
  } | ConvertTo-Json -Depth 8 | Set-Content -Path $runnerCasePath -Encoding Ascii

  $fakeCargoDir = Join-Path $tmp "fake-cargo"
  New-Item -ItemType Directory -Force -Path $fakeCargoDir | Out-Null
  $fakeCargoMarker = Join-Path $tmp "cargo-invoked.marker"
  @"
@echo off
echo invoked > "$fakeCargoMarker"
exit /b 99
"@ | Set-Content -Path (Join-Path $fakeCargoDir "cargo.cmd") -Encoding Ascii
  $env:PATH = "$fakeCargoDir$([IO.Path]::PathSeparator)$savedPath"

  Remove-Item Env:MRD_CAPTURE_WINDOW_HWND -ErrorAction SilentlyContinue
  $runnerOutput = & $powerShellHost -NoProfile -ExecutionPolicy Bypass -File $runner `
    -CasePath $runnerCaseRelativePath -RepoRoot $repo -TimeoutSeconds 5 2>&1 | Out-String
  $runnerExitCode = $LASTEXITCODE
  Assert-Equal $runnerExitCode 0 "Runner should exit successfully when a required window handle is unavailable"
  Assert-True ($runnerOutput -match "Component case skipped: $([regex]::Escape($runnerCaseName)) \(window_handle_unavailable\)") `
    "Runner should print the deterministic window-handle skip message"
  Assert-True (-not (Test-Path $fakeCargoMarker)) "Runner should skip before invoking cargo"
  $date = Get-Date -Format 'yyyy-MM-dd'
  $runnerArtifactRoot = Join-Path $repo ("artifacts/component-matrix/{0}/{1}" -f $date, $runnerComponent)
  Assert-True (-not (Test-Path $runnerArtifactRoot)) "Runner should skip before creating a run directory"

  $stdout = Join-Path $tmp "stdout.log"
  $stderr = Join-Path $tmp "stderr.log"
  $result = Invoke-ComponentMatrixCommand `
    -FilePath $powerShellHost `
    -ArgumentList @("-NoProfile", "-Command", "Write-Output 'stdout-ok'; [Console]::Error.WriteLine('stderr-ok'); exit 7") `
    -WorkingDirectory $tmp `
    -StdoutPath $stdout `
    -StderrPath $stderr `
    -TimeoutSeconds 30

  Assert-Equal $result.ExitCode 7 "Invoke-ComponentMatrixCommand returns native exit code"
  Assert-True (-not $result.TimedOut) "Non-timeout command should not be marked timed out"
  Assert-True ((Get-Content $stdout -Raw) -match "stdout-ok") "stdout should be captured"
  Assert-True ((Get-Content $stderr -Raw) -match "stderr-ok") "stderr should be captured"

  $timeoutStdout = Join-Path $tmp "timeout.stdout.log"
  $timeoutStderr = Join-Path $tmp "timeout.stderr.log"
  $timeout = Invoke-ComponentMatrixCommand `
    -FilePath $powerShellHost `
    -ArgumentList @("-NoProfile", "-Command", "Start-Sleep -Seconds 10") `
    -WorkingDirectory $tmp `
    -StdoutPath $timeoutStdout `
    -StderrPath $timeoutStderr `
    -TimeoutSeconds 1

  Assert-Equal $timeout.ExitCode 124 "Timed out command should return 124"
  Assert-True $timeout.TimedOut "Timed out command should report TimedOut"

  $runDir = Join-Path $tmp "run"
  New-Item -ItemType Directory -Force -Path (Join-Path $runDir "logs") | Out-Null
  New-Item -ItemType Directory -Force -Path (Join-Path $runDir "reports") | Out-Null
  [ordered]@{
    run_id = "decode.ffmpeg_h264-test"
    component = "decode"
    crate = "mrd-decode"
    backend = "ffmpeg_h264"
    case_name = "decode.ffmpeg_h264"
    sample_count = 60
    git_commit = "abc123"
    timestamp = "20260529-000000"
  } | ConvertTo-Json -Depth 8 | Set-Content -Path (Join-Path $runDir "manifest.json") -Encoding Ascii
  [ordered]@{
    component = "Decode"
    backend = "ffmpeg_h264"
    case_name = "decode.ffmpeg_h264"
    sample_count = 60
    duration_sec = 1.0
    success_count = 60
    failure_count = 0
    throughput_fps = 60.0
    latency_ms = [ordered]@{
      count = 60
      p50_ms = 0.2
      p95_ms = 0.4
      p99_ms = 0.8
      max_ms = 1.0
    }
    success_ratio = 1.0
    frame_bytes = $null
  } | ConvertTo-Json -Depth 8 | Set-Content -Path (Join-Path $runDir "result.json") -Encoding Ascii
  New-Item -ItemType File -Force -Path (Join-Path $runDir "logs/component.stdout.log") | Out-Null
  New-Item -ItemType File -Force -Path (Join-Path $runDir "logs/component.stderr.log") | Out-Null

  $null = Invoke-ComponentMatrixSummaryIfAvailable `
    -RunDir $runDir `
    -ThresholdPath (Join-Path $scriptDir "../thresholds/decode.json") `
    -SummarizerPath (Join-Path $scriptDir "summarize_component_results.ps1")

  Assert-True (Test-Path (Join-Path $runDir "summary.csv")) "summary.csv should be written when result.json exists"
  $summary = Import-Csv (Join-Path $runDir "summary.csv")
  Assert-Equal $summary.passed "True" "summary should evaluate thresholds"

  foreach ($fixtureName in @('threshold-failure-result.json', 'null-latency-result.json')) {
    $fixtureRun = Join-Path $tmp ([IO.Path]::GetFileNameWithoutExtension($fixtureName))
    New-Item -ItemType Directory -Force -Path (Join-Path $fixtureRun 'logs'), (Join-Path $fixtureRun 'reports') | Out-Null
    Copy-Item (Join-Path $scriptDir "../fixtures/$fixtureName") (Join-Path $fixtureRun 'result.json')
    Copy-Item (Join-Path $runDir 'manifest.json') (Join-Path $fixtureRun 'manifest.json')
    New-Item -ItemType File -Force -Path (Join-Path $fixtureRun 'logs/component.stdout.log'), (Join-Path $fixtureRun 'logs/component.stderr.log') | Out-Null
    & $powerShellHost -ExecutionPolicy Bypass -File (Join-Path $scriptDir 'summarize_component_results.ps1') -RunDir $fixtureRun -ThresholdPath (Join-Path $scriptDir '../thresholds/decode.json')
    $fixtureSummary = Import-Csv (Join-Path $fixtureRun 'summary.csv')
    Assert-Equal $fixtureSummary.passed "False" "$fixtureName should fail closed"
  }
} finally {
  $env:PATH = $savedPath
  if ($hadWindowHandle) {
    $env:MRD_CAPTURE_WINDOW_HWND = $savedWindowHandle
  } else {
    Remove-Item Env:MRD_CAPTURE_WINDOW_HWND -ErrorAction SilentlyContinue
  }
  if ($runnerCasePath) {
    Remove-Item $runnerCasePath -Force -ErrorAction SilentlyContinue
  }
  Remove-Item $tmp -Recurse -Force -ErrorAction SilentlyContinue
}
