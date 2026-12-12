$ErrorActionPreference = "Stop"

function Assert-True([bool]$Condition, [string]$Message) {
  if (-not $Condition) {
    throw $Message
  }
}

$scriptPath = Join-Path $PSScriptRoot "run_windows_capture_quic_present.ps1"
$script = Get-Content -Raw $scriptPath
Assert-True ($script -match '\[string\]\$WindowHwnd') `
  "Windows capture benchmark should expose an explicit WindowHwnd parameter"
Assert-True ($script -match 'MRD_CAPTURE_WINDOW_HWND') `
  "Windows capture benchmark should forward the selected HWND to the test process"
Assert-True ($script -match 'WindowHwnd\.Trim\(\)') `
  "Windows capture benchmark should reject blank explicit HWND values"
Assert-True ($script -match '\$child\.Refresh\(\)') `
  "Windows capture benchmark should refresh the child process before reading ExitCode"
Assert-True ($script -match '\$null -ne \$childExitCode') `
  "Windows capture benchmark should tolerate an unavailable process ExitCode when a report exists"
Assert-True ($script -match 'ReportOnly\.IsPresent') `
  "Windows capture benchmark should forward the report-only switch explicitly"
Assert-True ($script -match 'Single-window capture requires WGC/WinRT') `
  "Windows capture benchmark should reject the display-only DXGI path early"
Assert-True ($script -match "ValidateSet\('window', 'monitor'\)") `
  "Windows capture benchmark should expose window and monitor sources"
Assert-True ($script -match '\[int\]\$MonitorIndex') `
  "Windows capture benchmark should expose a monitor index"
Assert-True ($script -match '\[int\]\$QualityEvery') `
  "Windows capture benchmark should expose a quality sampling interval"
Assert-True ($script -match 'MRD_WINDOWS_LOOPBACK_SOURCE') `
  "Windows capture benchmark should forward the selected source"
Assert-True ($script -match 'MRD_WINDOWS_LOOPBACK_QUALITY_EVERY') `
  "Windows capture benchmark should forward the quality interval"
Assert-True ($script -match '20.*30.*40') `
  "Windows capture benchmark should contain the 20/30/40 Mbps matrix"
Assert-True ($script -match 'MRD_WINDOWS_LOOPBACK_MONITOR_DEVICE') `
  "The primary display must be selected by device name"
Assert-True ($script -match 'DisableDirectSharedEncode') `
  "The runner must expose the retained copy path for baseline runs"
Assert-True ($script -notmatch 'matrix_process_common\.ps1') `
  "The runner must work from a clean checkout"

if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) {
  # Exercise the actual matrix and report validation, with a completed process in
  # place of the GPU binary. No desktop capture or encoder is started by this test.
  $caseInvocations = [Collections.Generic.List[object]]::new()
  $motionWindow = [pscustomobject]@{ HasExited = $false; MainWindowHandle = [IntPtr]42 }
  $motionWindow | Add-Member ScriptMethod Refresh { }
  $motionWindow | Add-Member ScriptMethod Kill { $this.HasExited = $true }
  $motionWindow | Add-Member ScriptMethod WaitForExit { $true }
  $motionWindow | Add-Member ScriptMethod Dispose { }
  function Start-Process {
    param($FilePath, $ArgumentList, $WorkingDirectory, $WindowStyle, [switch]$PassThru,
      $RedirectStandardOutput, $RedirectStandardError)
    if ($ArgumentList -contains '-EncodedCommand') { return $motionWindow }
    $process = [pscustomobject]@{ HasExited = $true; ExitCode = 0 }
    $process | Add-Member ScriptMethod Refresh { }
    $process | Add-Member ScriptMethod Dispose { }
    if ([IO.Path]::GetFileName($FilePath) -eq 'nvidia-smi.exe') { return $process }
    $n = [int]$env:MRD_WINDOWS_LOOPBACK_FRAMES
    $q = [int][Math]::Ceiling($n / [double]$env:MRD_WINDOWS_LOOPBACK_QUALITY_EVERY)
    if ($fixtureFault -eq 'quality') { $q-- }
    $p = if ($fixtureFault -eq 'present') { $n - 1 } else { $n }
    $expired = [int]($fixtureFault -eq 'quic')
    $received = if ($fixtureFault -eq 'datagram') { $n - 1 } else { $n }
    $caseInvocations.Add([pscustomobject]@{
      source = $env:MRD_WINDOWS_LOOPBACK_SOURCE
      bitrate = [int]$env:MRD_WINDOWS_LOOPBACK_BITRATE
      width = [int]$env:MRD_WINDOWS_LOOPBACK_WIDTH
      height = [int]$env:MRD_WINDOWS_LOOPBACK_HEIGHT
      warmup = [int]$env:MRD_WINDOWS_LOOPBACK_WARMUP
      direct = [int]$env:MRD_WINDOWS_LOOPBACK_DIRECT_SHARED_ENCODE
      hwnd = $env:MRD_CAPTURE_WINDOW_HWND
      blocking = $env:MRD_D3D11_RENDER_PRESENT_BLOCKING -eq 'true'
      latency_budget = $env:MRD_WINDOWS_LOOPBACK_LATENCY_BUDGET_MS
      monitor = $env:MRD_WINDOWS_LOOPBACK_MONITOR_DEVICE
    })
    $budget = 1.5
    if ($env:MRD_WINDOWS_LOOPBACK_LATENCY_BUDGET_MS -and $fixtureFault -ne 'wrong-budget') {
      $budget = [double]::Parse($env:MRD_WINDOWS_LOOPBACK_LATENCY_BUDGET_MS, [cultureinfo]::InvariantCulture)
    }
    @{
      passed = $true
      budget_met = $false
      budget_ms = $budget
      source = $env:MRD_WINDOWS_LOOPBACK_SOURCE
      capture_source_id = $env:MRD_CAPTURE_WINDOW_HWND
      memory_path = $env:MRD_WINDOWS_LOOPBACK_MEMORY
      codec = $env:MRD_WINDOWS_LOOPBACK_CODEC
      bitrate_bps = [int]$env:MRD_WINDOWS_LOOPBACK_BITRATE
      actual_bitrate_mbps = 12
      width = 1920
      height = 1080
      sample_frames = $n
      decoded_frames = $n
      presented_frames = $p
      skipped_present_frames = $n - $p
      frames_within_budget = 0
      capture_policy = @{ first_frame_ms = 10; fresh_wgc_frames = $n }
      quality = @{
        sample_count = $q; source_sample_count = $q; decoded_sample_count = $q
        psnr_db_p50 = 35; pooled_psnr_db = 34.7; ssim_p50 = 0.98
        keyframe_samples = 1; distinct_sampled_source_luma_images = 5
      }
      quality_pass = @{ frames = $n; presented_frames = $n }
      timing_ms = @{ capture_request_to_present = @{ count = $p; p50 = 2; p95 = 3; p99 = 4 } }
      quic = @{
        measured_completed_frames = $n
        sent_datagrams = $n
        received_datagrams = $received
        reassembler = @{ completed_frames = $n; expired_frames = $expired; evicted_frames = 0; duplicate_fragments = 0; rejected_fragments = 0 }
      }
    } | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath $env:MRD_WINDOWS_LOOPBACK_REPORT -Encoding UTF8
    return $process
  }
  $tempParent = (Resolve-Path -LiteralPath ([IO.Path]::GetTempPath())).Path.TrimEnd('\')
  $testRoot = Join-Path $tempParent ("mrd-loopback-test-" + [guid]::NewGuid().ToString('N'))
  New-Item -ItemType Directory -Path $testRoot | Out-Null
  try {
    $common = @{
      RepoRoot = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot '../../..')).Path
      TestBinary = [Diagnostics.Process]::GetCurrentProcess().MainModule.FileName
      WindowHwnd = '41'
    }
    $fixtureFault = 'none'
    $matrixDir = Join-Path $testRoot 'matrix'
    & $scriptPath @common -OutputDir $matrixDir -Matrix -ReportOnly | Out-Null
    $matrix = Get-Content -Raw -LiteralPath (Join-Path $matrixDir 'matrix.json') | ConvertFrom-Json
    Assert-True ($caseInvocations.Count -eq 6 -and $matrix.cases.Count -eq 6) "Matrix must run six cases"
    Assert-True ($matrix.passed -and -not $matrix.budget_met) "Complete data must retain its measured budget status"
    $qualityCase = $matrix.cases[0]
    Assert-True ($qualityCase.y_psnr_db_pooled -eq 34.7 -and $qualityCase.y_psnr_db_p50 -eq 35 -and
      $qualityCase.quality_keyframe_samples -eq 1 -and $qualityCase.distinct_sampled_source_luma_images -eq 5) "Matrix must retain pooled quality and sample coverage"
    foreach ($item in $caseInvocations) {
      Assert-True ($item.warmup -ge 30 -and $item.width -eq 0 -and $item.height -eq 0 -and $item.direct -eq 1) "Unexpected matrix defaults"
      if ($item.source -eq 'window') { Assert-True ($item.hwnd -eq '41') "Window handle changed during the matrix" }
      if ($item.source -eq 'monitor') { Assert-True ([bool]$item.monitor) "Missing primary monitor device" }
    }
    foreach ($source in @('monitor', 'window')) {
      $rates = @($caseInvocations | Where-Object { $_.source -eq $source } | ForEach-Object { $_.bitrate })
      Assert-True (($rates -join ',') -eq '20000000,30000000,40000000') "Expected three bitrates for $source"
    }
    foreach ($case in $matrix.cases) {
      Assert-True (Test-Path -LiteralPath (Join-Path $matrixDir $case.report)) "Missing per-case report"
    }
    $animated = @{
      RepoRoot = $common.RepoRoot
      TestBinary = $common.TestBinary
      OutputDir = Join-Path $testRoot 'animated'
      AnimatedWindow = $true
      Memory = 'shared_both'
      LatencyBudgetMs = 3
      ReportOnly = $true
    }
    & $scriptPath @animated | Out-Null
    $animatedCase = $caseInvocations[$caseInvocations.Count - 1]
    Assert-True ($animatedCase.hwnd -eq 'windows:window:0x2A') "Animated capture must use its own HWND"
    Assert-True ($animatedCase.blocking) "Shared texture loopback should wait for Present by default"
    Assert-True ($animatedCase.latency_budget -eq '3') "The requested latency budget must reach the binary"
    Assert-True ($motionWindow.HasExited) "The animated source must be stopped when the test finishes"
    foreach ($fixtureFault in @('quality', 'present', 'quic', 'datagram', 'wrong-budget', 'budget')) {
      $failedAsExpected = $false
      try {
        & $scriptPath @common -OutputDir (Join-Path $testRoot $fixtureFault) -Memory shared_both -DisableDirectSharedEncode -LatencyBudgetMs 3 -ReportOnly:($fixtureFault -ne 'budget') | Out-Null
      } catch {
        $failedAsExpected = $_.Exception.Message -match 'incomplete|latency budget'
      }
      Assert-True $failedAsExpected "Runner accepted invalid $fixtureFault result"
      Assert-True ($caseInvocations[$caseInvocations.Count - 1].direct -eq 0) "Baseline still requested direct encoding"
    }
  } finally {
    $resolved = (Resolve-Path -LiteralPath $testRoot).Path
    if ((Split-Path -Parent $resolved) -ne $tempParent -or $resolved -ne $testRoot) { throw "Unexpected temporary test path: $resolved" }
    Remove-Item -LiteralPath $resolved -Recurse -Force
  }
}
Write-Output "Windows capture benchmark script contract passed."
