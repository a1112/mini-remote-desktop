[CmdletBinding()]
param(
  [string]$RepoRoot = '.',
  [string]$TestBinary,
  [string]$Toolchain,
  [string]$OutputDir,
  [string]$WindowHwnd,
  [switch]$AnimatedWindow,
  [ValidateSet('window', 'monitor')][string]$Source = 'window',
  [int]$MonitorIndex = 0,
  [ValidateSet('h264', 'hevc_main', 'hevc_main10', 'av1_main')][string]$Codec = 'h264',
  [ValidateSet('cpu', 'shared_capture', 'shared_both')][string]$Memory = 'cpu',
  [ValidateSet('wgc', 'dxgi')][string]$Capture = 'wgc',
  [ValidateSet('blocking', 'nonblocking', 'waitable')][string]$PresentMode = 'nonblocking',
  [int]$Width = 640,
  [int]$Height = 360,
  [int]$Fps = 60,
  [int]$Bitrate = 4000000,
  [ValidateScript({ $_ -gt 0 -and -not [double]::IsInfinity($_) })][double]$LatencyBudgetMs = 1.5,
  [int]$Mtu = 0,
  [ValidateRange(1, 1000000)][int]$QualityEvery = 30,
  [ValidateRange(0, 1000000)][int]$MinUpdateUs = 0,
  [ValidateRange(0, 1000000)][int]$RequestLeadUs = 0,
  [int]$Warmup = 20,
  [int]$Frames = 300,
  [switch]$Release,
  [switch]$DirectSharedEncode,
  [switch]$DisableDirectSharedEncode,
  [switch]$NvencTimings,
  [switch]$AboveNormalPriority,
  [switch]$CompactSource,
  [switch]$TrackRequestPhase,
  [switch]$Matrix,
  [switch]$ReportOnly
)

$ErrorActionPreference = 'Stop'
$matrixBitrates = @(20000000, 30000000, 40000000)
$repo = (Resolve-Path -LiteralPath $RepoRoot).Path
if ($AnimatedWindow -and (-not [string]::IsNullOrWhiteSpace($WindowHwnd) -or (-not $Matrix -and $Source -ne 'window'))) {
  throw '-AnimatedWindow selects its own window source. Use -WindowHwnd to measure an existing window.'
}
$effectiveWindowHwnd = if ($AnimatedWindow) {
  $null
} elseif (-not [string]::IsNullOrWhiteSpace($WindowHwnd)) {
  $WindowHwnd.Trim()
} else {
  [Environment]::GetEnvironmentVariable('MRD_CAPTURE_WINDOW_HWND', 'Process')
}
if ($Matrix) {
  if (-not $PSBoundParameters.ContainsKey('Memory')) { $Memory = 'shared_both' }
  if ($Memory -ne 'shared_both') { throw 'The bitrate quality matrix requires -Memory shared_both' }
  if ($PSBoundParameters.ContainsKey('MonitorIndex')) { throw 'The bitrate matrix uses the primary monitor. Select -MonitorIndex with a single monitor case.' }
  if (-not $PSBoundParameters.ContainsKey('Width')) { $Width = 0 }
  if (-not $PSBoundParameters.ContainsKey('Height')) { $Height = 0 }
  if (-not $PSBoundParameters.ContainsKey('Warmup')) { $Warmup = 30 }
  if (-not $AnimatedWindow -and [string]::IsNullOrWhiteSpace($effectiveWindowHwnd)) {
    if (-not ('MrdLoopback.Foreground' -as [type])) {
      Add-Type -Namespace MrdLoopback -Name Foreground -MemberDefinition '[System.Runtime.InteropServices.DllImport("user32.dll")] public static extern System.IntPtr GetForegroundWindow();'
    }
    $effectiveWindowHwnd = [MrdLoopback.Foreground]::GetForegroundWindow().ToInt64().ToString()
    if ($effectiveWindowHwnd -eq '0') { throw 'No foreground window. Set -WindowHwnd to the visible window to measure.' }
  }
}
if (-not $AnimatedWindow -and ($Matrix -or $Source -eq 'window') -and [string]::IsNullOrWhiteSpace($effectiveWindowHwnd)) {
  throw 'Set -WindowHwnd or MRD_CAPTURE_WINDOW_HWND to a visible Windows window handle, or use -AnimatedWindow'
}
if ($Memory -eq 'shared_both' -and -not $PSBoundParameters.ContainsKey('PresentMode')) { $PresentMode = 'blocking' }
if ($MonitorIndex -lt 0) { throw 'MonitorIndex must be non-negative' }
$monitorDevice = $null
if ($Matrix -or ($Source -eq 'monitor' -and -not $PSBoundParameters.ContainsKey('MonitorIndex'))) {
  Add-Type -AssemblyName System.Windows.Forms
  $monitorDevice = [System.Windows.Forms.Screen]::PrimaryScreen.DeviceName
  if ([string]::IsNullOrWhiteSpace($monitorDevice)) { throw 'Cannot identify the primary display in this desktop session' }
}
if ($DirectSharedEncode -and $DisableDirectSharedEncode) { throw 'Conflicting direct shared encoder options' }
$useDirect = if ($PSBoundParameters.ContainsKey('DirectSharedEncode')) { $DirectSharedEncode.IsPresent } else { -not $DisableDirectSharedEncode }
if ($Width -lt 0 -or $Height -lt 0 -or (($Width -eq 0) -ne ($Height -eq 0))) { throw 'Set positive width and height, or 0 for both to use the native source size' }
if ($Fps -lt 1 -or $Bitrate -lt 1 -or $Frames -lt 1 -or $Warmup -lt 0) { throw 'FPS, bitrate and frames must be positive and warmup must be non-negative' }
if ($Capture -eq 'dxgi') {
  throw 'Single-window capture requires WGC/WinRT. DXGI capture is display-only.'
}
if (-not $OutputDir) {
  $now = Get-Date
  $suffix = [guid]::NewGuid().ToString('N').Substring(0, 8)
  $OutputDir = "artifacts/benchmarks/$($now.ToString('yyyy-MM-dd'))/windows-capture-quic-$($now.ToString('HHmmss'))-$suffix"
}
if (-not [IO.Path]::IsPathRooted($OutputDir)) { $OutputDir = Join-Path $repo $OutputDir }
if ((Test-Path -LiteralPath $OutputDir) -and (Get-ChildItem -LiteralPath $OutputDir -Force | Select-Object -First 1)) {
  throw "Use a new or empty output directory: $OutputDir"
}
New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
$OutputDir = (Resolve-Path -LiteralPath $OutputDir).Path

if (-not $TestBinary) {
  $cargoArgs = @('test', '--locked', '-p', 'integration-tests', '--test',
    'windows_capture_quic_present', '--no-run', '--message-format=json-render-diagnostics')
  if ($Release -or $Matrix) { $cargoArgs += '--release' }
  if ($Toolchain) { $cargoArgs = @("+$Toolchain") + $cargoArgs }
  Push-Location -LiteralPath $repo
  try {
    $artifacts = @(& cargo @cargoArgs | ForEach-Object {
      $message = $_ | ConvertFrom-Json
      if ($message.reason -eq 'compiler-artifact' -and
          $message.target.name -eq 'windows_capture_quic_present' -and $message.executable) {
        $message.executable
      }
    })
    if ($LASTEXITCODE -ne 0 -or $artifacts.Count -ne 1) { throw 'Could not build the loopback test binary' }
    $TestBinary = $artifacts[0]
  } finally { Pop-Location }
}
if (-not [IO.Path]::IsPathRooted($TestBinary)) { $TestBinary = Join-Path $repo $TestBinary }
$TestBinary = (Resolve-Path -LiteralPath $TestBinary).Path
function Invoke-LoopbackCase([string]$CaseSource, [int]$CaseBitrate, [string]$CaseDir) {
  $reportPath = Join-Path $CaseDir 'result.json'
  $environment = @{
    MRD_CAPTURE_WINDOW_HWND = if ($CaseSource -eq 'window') { $effectiveWindowHwnd } else { $null }
    MRD_WINDOWS_LOOPBACK_SOURCE = $CaseSource
    MRD_WINDOWS_LOOPBACK_MONITOR_INDEX = $MonitorIndex
    MRD_WINDOWS_LOOPBACK_MONITOR_DEVICE = if ($CaseSource -eq 'monitor') { $monitorDevice } else { $null }
    MRD_WINDOWS_LOOPBACK_REPORT = $reportPath
    MRD_WINDOWS_LOOPBACK_CODEC = $Codec
    MRD_WINDOWS_LOOPBACK_MEMORY = $Memory
    MRD_WINDOWS_LOOPBACK_CAPTURE = $Capture
    MRD_WINDOWS_LOOPBACK_WIDTH = $Width
    MRD_WINDOWS_LOOPBACK_HEIGHT = $Height
    MRD_WINDOWS_LOOPBACK_FPS = $Fps
    MRD_WINDOWS_LOOPBACK_BITRATE = $CaseBitrate
    MRD_WINDOWS_LOOPBACK_LATENCY_BUDGET_MS = $LatencyBudgetMs.ToString('R', [cultureinfo]::InvariantCulture)
    MRD_WINDOWS_LOOPBACK_MTU = $Mtu
    MRD_WINDOWS_LOOPBACK_QUALITY_EVERY = $QualityEvery
    MRD_WINDOWS_LOOPBACK_MIN_UPDATE_US = $MinUpdateUs
    MRD_WINDOWS_LOOPBACK_REQUEST_LEAD_US = $RequestLeadUs
    MRD_WINDOWS_LOOPBACK_TRACK_REQUEST_PHASE = [int]$TrackRequestPhase.IsPresent
    MRD_WINDOWS_LOOPBACK_DIRECT_SHARED_ENCODE = [int]$useDirect
    MRD_WINDOWS_LOOPBACK_NVENC_TIMINGS = [int]$NvencTimings.IsPresent
    MRD_WINDOWS_LOOPBACK_ABOVE_NORMAL = [int]$AboveNormalPriority.IsPresent
    MRD_WINDOWS_LOOPBACK_COMPACT_SOURCE = [int]$CompactSource.IsPresent
    MRD_WINDOWS_LOOPBACK_WARMUP = $Warmup
    MRD_WINDOWS_LOOPBACK_FRAMES = $Frames
    MRD_WINDOWS_LOOPBACK_REPORT_ONLY = [string]([int]$ReportOnly.IsPresent)
    MRD_D3D11_RENDER_PRESENT_BLOCKING = [string]($PresentMode -eq 'blocking')
    MRD_D3D11_RENDER_WAITABLE_OBJECT = [string]($PresentMode -eq 'waitable')
  }
  $saved = @{}
  $child = $null
  $gpuMonitor = $null
  $stimulus = $null
  $animatedSourceId = $null
  $samples = [Collections.Generic.List[object]]::new()
  $counterError = $null
  $stdout = Join-Path $CaseDir 'stdout.log'
  $stderr = Join-Path $CaseDir 'stderr.log'
  try {
    if ($AnimatedWindow -and $CaseSource -eq 'window') {
      . (Join-Path $PSScriptRoot 'windows_motion_stimulus.ps1')
      $stimulusWidth = if ($Width -eq 0) { 640 } else { $Width }
      $stimulusHeight = if ($Height -eq 0) { 360 } else { $Height }
      $stimulus = Start-MotionStimulusWindow -Title 'MRD animated capture test' -Width $stimulusWidth -Height $stimulusHeight -HideConsole
      $animatedSourceId = Resolve-ProcessWindowCaptureSourceId -Process $stimulus -TimeoutSecs 10
      if (-not $animatedSourceId) { throw 'The animated capture window did not become visible' }
      $environment.MRD_CAPTURE_WINDOW_HWND = $animatedSourceId
    }
    foreach ($name in $environment.Keys) {
      $saved[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
      [Environment]::SetEnvironmentVariable($name, [string]$environment[$name], 'Process')
    }
    $launch = @{
      FilePath = $TestBinary
      WorkingDirectory = $repo
      ArgumentList = @('windows_capture_quic_v3_window_capture','--ignored','--exact','--nocapture')
      PassThru = $true
      WindowStyle = 'Hidden'
      RedirectStandardOutput = $stdout
      RedirectStandardError = $stderr
    }
    $nvidiaSmi = Get-Command nvidia-smi.exe -ErrorAction SilentlyContinue
    if ($nvidiaSmi) {
      $gpuLaunch = @{
        FilePath = $nvidiaSmi.Source
        ArgumentList = @('--query-gpu=timestamp,index,name,driver_version,utilization.gpu,utilization.encoder,utilization.decoder,memory.used,pstate,clocks.video,clocks.gr', '--format=csv', '-lms', '500')
        PassThru = $true
        WindowStyle = 'Hidden'
        RedirectStandardOutput = (Join-Path $CaseDir 'nvidia-device.csv')
        RedirectStandardError = (Join-Path $CaseDir 'nvidia-device.stderr.log')
      }
      $gpuMonitor = Start-Process @gpuLaunch
    }
    $child = Start-Process @launch
    $allFrames = $Warmup + $Frames + $(if ($Memory -eq 'shared_both') { $Frames } else { 0 })
    $deadline = [DateTime]::UtcNow.AddSeconds([Math]::Max(30, $allFrames / $Fps * 2 + 25))
    $counterPath = "\GPU Engine(pid_$($child.Id)_*)\Utilization Percentage"
    while (-not $child.HasExited -and [DateTime]::UtcNow -lt $deadline) {
      # GPU engine instances appear after device creation and can disappear
      # between PDH reads. Keep valid samples from this process and retry.
      $counterMessages = @()
      $counter = Get-Counter $counterPath -ErrorAction SilentlyContinue -ErrorVariable counterMessages
      $active = @($counter.CounterSamples | Where-Object { $null -ne $_ -and $_.Status -in 0, 1 })
      if ($active.Count -gt 0) {
        $counterError = $null
        $samples.Add([pscustomobject]@{
          timestamp_utc = $counter.Timestamp.ToUniversalTime().ToString('o')
          counters = @($active | Select-Object InstanceName,CookedValue)
        })
      } elseif ($samples.Count -eq 0 -and $counterMessages.Count -gt 0) {
        $counterError = $counterMessages[-1].Exception.Message
      }
      $null = $child.WaitForExit(750)
    }
    if (-not $child.HasExited) { throw "Loopback benchmark timed out. See $stdout and $stderr" }
    $child.Refresh()
    $childExitCode = $child.ExitCode
    if (-not (Test-Path -LiteralPath $reportPath)) {
      throw "Loopback did not write a report. Exit code $childExitCode. See $stdout and $stderr"
    }
  } finally {
    foreach ($name in $saved.Keys) {
      [Environment]::SetEnvironmentVariable($name, $saved[$name], 'Process')
    }
    foreach ($process in @($stimulus, $child, $gpuMonitor)) {
      if ($null -eq $process) { continue }
      if (-not $process.HasExited) {
        try { $process.Kill() } catch { if (-not $process.HasExited) { throw } }
        $null = $process.WaitForExit(5000)
      }
      $process.Dispose()
    }
    $gpuStats = [ordered]@{ source = 'Windows GPU Engine counters for the test process'; error = $counterError; samples = $samples.ToArray() }
    [IO.File]::WriteAllText((Join-Path $CaseDir 'gpu-engines.json'), ($gpuStats | ConvertTo-Json -Depth 6))
  }
  return [pscustomobject]@{ exit_code = $childExitCode; animated_source_id = $animatedSourceId }
}

function Assert-LoopbackReport($Report, [string]$CaseSource, [int]$CaseBitrate, [string]$AnimatedSourceId) {
  if ($Report.passed -ne $true -or $Report.sample_frames -ne $Frames -or $Report.decoded_frames -ne $Frames) {
    throw "Incomplete run: decoded $($Report.decoded_frames) of $Frames measured frames"
  }
  if ($Report.bitrate_bps -ne $CaseBitrate -or $Report.memory_path -ne $Memory -or $Report.codec -ne $Codec -or $Report.source -ne $CaseSource) {
    throw 'Report does not match the requested bitrate, memory path, codec and source'
  }
  if ($AnimatedSourceId -and ($Report.capture_source_id -ne $AnimatedSourceId -or
      $Report.capture_policy.first_frame_ms -le 0 -or $Report.capture_policy.fresh_wgc_frames -lt 1)) {
    throw 'The report did not capture the first frame and fresh frames from the animated HWND'
  }
  if ($Report.actual_bitrate_mbps -le 0 -or $Report.width -le 0 -or $Report.height -le 0) {
    throw 'Missing measured bitrate or captured dimensions'
  }
  if ($Report.budget_ms -ne $LatencyBudgetMs) { throw 'The reported latency budget does not match -LatencyBudgetMs' }
  if ($null -eq $Report.budget_met -or $null -eq $Report.frames_within_budget -or
      $Report.frames_within_budget -lt 0 -or $Report.frames_within_budget -gt $Frames -or
      $Report.budget_met -ne ($Report.frames_within_budget -eq $Frames)) { throw 'Missing or inconsistent timing budget result' }
  $latency = if ($Memory -eq 'shared_both') { $Report.timing_ms.capture_request_to_present } else { $Report.timing_ms.capture_request_to_decode }
  if ($latency.count -ne $Frames -or $null -eq $latency.p50 -or $null -eq $latency.p95 -or $null -eq $latency.p99) {
    throw 'Incomplete E2E latency distribution'
  }
  $reassembly = $Report.quic.reassembler
  if ($reassembly.completed_frames -lt $Frames) { throw 'Fewer completed QUIC access units than measured frames' }
  foreach ($field in @('expired_frames', 'evicted_frames', 'duplicate_fragments', 'rejected_fragments')) {
    if ($reassembly.$field -ne 0) { throw "Invalid QUIC reassembly counter $field = $($reassembly.$field)" }
  }
  if ($Report.quic.measured_completed_frames -ne $Frames -or $Report.quic.sent_datagrams -lt 1 -or
      $Report.quic.sent_datagrams -ne $Report.quic.received_datagrams) {
    throw "Incomplete measured QUIC delivery: $($Report.quic.measured_completed_frames) frames, $($Report.quic.sent_datagrams) datagrams sent and $($Report.quic.received_datagrams) received"
  }
  if ($Memory -eq 'shared_both') {
    if ($Report.presented_frames -ne $Frames -or $Report.skipped_present_frames -ne 0) {
      throw "Incomplete presentation: $($Report.presented_frames) of $Frames measured frames presented"
    }
    $q = $Report.quality
    $expected = [int][Math]::Ceiling($Frames / [double]$QualityEvery)
    if ($Report.quality_pass.frames -ne $Frames -or $Report.quality_pass.presented_frames -ne $Frames -or
        $q.sample_count -ne $expected -or $q.source_sample_count -ne $q.sample_count -or
        $q.decoded_sample_count -ne $q.sample_count -or $null -eq $q.psnr_db_p50 -or $null -eq $q.ssim_p50) {
      throw "Incomplete quality pass: $($q.sample_count) of $expected paired samples"
    }
  }
}

$caseSources = if ($Matrix) { @('window', 'monitor') } else { @($Source) }
$caseBitrates = if ($Matrix) { $matrixBitrates } else { @($Bitrate) }
$startedUtc = [DateTime]::UtcNow.ToString('o')
$binaryHash = if ($Matrix) { (Get-FileHash -LiteralPath $TestBinary -Algorithm SHA256).Hash }
$rows = [Collections.Generic.List[object]]::new()
foreach ($caseSource in $caseSources) {
  foreach ($caseBitrate in $caseBitrates) {
    $caseDir = $OutputDir
    $relativeReport = 'result.json'
    if ($Matrix) {
      $caseName = "$caseSource-$([int]($caseBitrate / 1000000))mbps"
      $caseDir = (New-Item -ItemType Directory -Path (Join-Path $OutputDir $caseName)).FullName
      $relativeReport = "$caseName/result.json"
    }
    $report = $null
    $failure = $null
    try {
      if ($Matrix -and $binaryHash -ne (Get-FileHash -LiteralPath $TestBinary -Algorithm SHA256).Hash) {
        throw 'Test binary changed during the matrix'
      }
      $run = Invoke-LoopbackCase $caseSource $caseBitrate $caseDir
      $childExitCode = $run.exit_code
      $report = Get-Content -LiteralPath (Join-Path $caseDir 'result.json') -Encoding UTF8 -Raw | ConvertFrom-Json
      Assert-LoopbackReport $report $caseSource $caseBitrate $run.animated_source_id
      if ($null -ne $childExitCode -and $childExitCode -ne 0 -and ($ReportOnly -or $report.budget_met)) {
        throw "Loopback process exited with code $childExitCode. See $caseDir/stderr.log"
      }
    } catch {
      $failure = $_.Exception.Message
      Write-Warning "$caseSource $caseBitrate bps failed: $failure"
    }
    $timing = if ($Memory -eq 'shared_both') { $report.timing_ms.capture_request_to_present } else { $report.timing_ms.capture_request_to_decode }
    $rows.Add([pscustomobject][ordered]@{
      source = $caseSource
      capture_source_id = $report.capture_source_id
      bitrate_bps = $caseBitrate
      passed = ($null -eq $failure)
      error = $failure
      budget_ms = $report.budget_ms
      budget_met = $report.budget_met
      frames_within_budget = $report.frames_within_budget
      sample_frames = $report.sample_frames
      presented_frames = $report.presented_frames
      measured_fps = $report.measured_fps
      fresh_capture_frames = $report.capture_policy.fresh_wgc_frames
      direct_encode_frames = $report.shared_encoder_input.direct_frames
      copied_encode_frames = $report.shared_encoder_input.copied_frames
      width = $report.width
      height = $report.height
      actual_bitrate_mbps = $report.actual_bitrate_mbps
      quality_actual_bitrate_mbps = $report.quality_pass.actual_bitrate_mbps
      quality_fresh_capture_frames = $report.quality_pass.fresh_wgc_frames
      e2e_p50_ms = $timing.p50
      e2e_p95_ms = $timing.p95
      e2e_p99_ms = $timing.p99
      quality_samples = $report.quality.sample_count
      quality_keyframe_samples = $report.quality.keyframe_samples
      distinct_sampled_source_luma_images = $report.quality.distinct_sampled_source_luma_images
      y_psnr_db_pooled = $report.quality.pooled_psnr_db
      y_psnr_db_p50 = $report.quality.psnr_db_p50
      y_ssim_p50 = $report.quality.ssim_p50
      sent_datagrams = $report.quic.sent_datagrams
      received_datagrams = $report.quic.received_datagrams
      report = $relativeReport
    })
    if ($report) {
      Write-Output ("{0} {1} Mbps: {2}/{3} within {4} ms, E2E p50/p95 {5:F3}/{6:F3} ms. {7}" -f `
        $caseSource, ($caseBitrate / 1000000), $report.frames_within_budget, $report.sample_frames,
        $report.budget_ms, $timing.p50, $timing.p95, (Join-Path $caseDir 'result.json'))
    }
  }
}
$failed = @($rows | Where-Object { -not $_.passed })
$overBudget = @($rows | Where-Object { $_.passed -and -not $_.budget_met })
if ($Matrix) {
  $matrixPath = Join-Path $OutputDir 'matrix.json'
  $summary = [ordered]@{
    passed = ($failed.Count -eq 0)
    budget_met = ($failed.Count -eq 0 -and $overBudget.Count -eq 0)
    started_at_utc = $startedUtc
    finished_at_utc = [DateTime]::UtcNow.ToString('o')
    binary_sha256 = $binaryHash
    window_hwnd = $effectiveWindowHwnd
    primary_monitor_device = $monitorDevice
    codec = $Codec
    memory_path = $Memory
    direct_shared_encode_requested = $useDirect
    present_mode = $PresentMode
    latency_budget_ms = $LatencyBudgetMs
    width_limit = $Width
    height_limit = $Height
    fps = $Fps
    warmup = $Warmup
    frames_per_case = $Frames
    quality_every = $QualityEvery
    cases = $rows.ToArray()
  }
  [IO.File]::WriteAllText($matrixPath, ($summary | ConvertTo-Json -Depth 4))
  Write-Output "Matrix report: $matrixPath"
}
if ($failed.Count -gt 0) { throw "$($failed.Count) loopback case(s) incomplete. See $OutputDir" }
if ($overBudget.Count -gt 0 -and -not $ReportOnly) { throw "$($overBudget.Count) loopback case(s) exceeded the latency budget. See $OutputDir" }
