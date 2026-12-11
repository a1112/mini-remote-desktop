[CmdletBinding()]
param(
  [string]$RepoRoot = '.',
  [string]$TestBinary,
  [string]$OutputDir,
  [string]$WindowHwnd,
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
  [int]$Mtu = 0,
  [ValidateRange(1, 1000000)][int]$QualityEvery = 30,
  [ValidateRange(0, 1000000)][int]$MinUpdateUs = 0,
  [ValidateRange(0, 1000000)][int]$RequestLeadUs = 0,
  [int]$Warmup = 20,
  [int]$Frames = 300,
  [switch]$Release,
  [switch]$DirectSharedEncode,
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
. (Join-Path $repo 'tests/scripts/matrix_process_common.ps1')
$effectiveWindowHwnd = if ($WindowHwnd.Trim()) {
  $WindowHwnd.Trim()
} else {
  [Environment]::GetEnvironmentVariable('MRD_CAPTURE_WINDOW_HWND', 'Process')
}
if ($Source -eq 'window' -and [string]::IsNullOrWhiteSpace($effectiveWindowHwnd)) {
  throw 'Set -WindowHwnd or MRD_CAPTURE_WINDOW_HWND to a visible Windows window handle'
}
if ($MonitorIndex -lt 0) { throw 'MonitorIndex must be non-negative' }
if ($Capture -eq 'dxgi') {
  throw 'Single-window capture requires WGC/WinRT. DXGI capture is display-only.'
}
if (-not $OutputDir) {
  $now = Get-Date
  $suffix = [guid]::NewGuid().ToString('N').Substring(0, 8)
  $OutputDir = "artifacts/benchmarks/$($now.ToString('yyyy-MM-dd'))/windows-capture-quic-$($now.ToString('HHmmss'))-$suffix"
}
if (-not [IO.Path]::IsPathRooted($OutputDir)) { $OutputDir = Join-Path $repo $OutputDir }
New-Item -ItemType Directory -Path $OutputDir -Force | Out-Null
$OutputDir = (Resolve-Path -LiteralPath $OutputDir).Path
$reportPath = Join-Path $OutputDir 'result.json'
if (Test-Path -LiteralPath $reportPath) { throw "Use a new output directory: $OutputDir" }

if (-not $TestBinary) {
  $cargoArgs = @('test', '--locked', '-p', 'integration-tests', '--test',
    'windows_capture_quic_present', '--no-run', '--message-format=json-render-diagnostics')
  if ($Release) { $cargoArgs += '--release' }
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
$environment = @{
  MRD_CAPTURE_WINDOW_HWND = $effectiveWindowHwnd
  MRD_WINDOWS_LOOPBACK_SOURCE = $Source
  MRD_WINDOWS_LOOPBACK_MONITOR_INDEX = $MonitorIndex
  MRD_WINDOWS_LOOPBACK_REPORT = $reportPath
  MRD_WINDOWS_LOOPBACK_CODEC = $Codec
  MRD_WINDOWS_LOOPBACK_MEMORY = $Memory
  MRD_WINDOWS_LOOPBACK_CAPTURE = $Capture
  MRD_WINDOWS_LOOPBACK_WIDTH = $Width
  MRD_WINDOWS_LOOPBACK_HEIGHT = $Height
  MRD_WINDOWS_LOOPBACK_FPS = $Fps
  MRD_WINDOWS_LOOPBACK_BITRATE = $Bitrate
  MRD_WINDOWS_LOOPBACK_MTU = $Mtu
  MRD_WINDOWS_LOOPBACK_QUALITY_EVERY = $QualityEvery
  MRD_WINDOWS_LOOPBACK_MIN_UPDATE_US = $MinUpdateUs
  MRD_WINDOWS_LOOPBACK_REQUEST_LEAD_US = $RequestLeadUs
  MRD_WINDOWS_LOOPBACK_TRACK_REQUEST_PHASE = [int]$TrackRequestPhase.IsPresent
  MRD_WINDOWS_LOOPBACK_DIRECT_SHARED_ENCODE = [int]$DirectSharedEncode.IsPresent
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
$samples = [Collections.Generic.List[object]]::new()
$counterError = $null
$stdout = Join-Path $OutputDir 'stdout.log'
$stderr = Join-Path $OutputDir 'stderr.log'
try {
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
      ArgumentList = @('--query-gpu=timestamp,index,utilization.gpu,utilization.encoder,utilization.decoder,memory.used,pstate,clocks.video,clocks.gr', '--format=csv', '-lms', '500')
      PassThru = $true
      WindowStyle = 'Hidden'
      RedirectStandardOutput = (Join-Path $OutputDir 'nvidia-device.csv')
      RedirectStandardError = (Join-Path $OutputDir 'nvidia-device.stderr.log')
    }
    $gpuMonitor = Start-Process @gpuLaunch
  }
  $child = Start-Process @launch
  $deadline = [DateTime]::UtcNow.AddSeconds([Math]::Max(30, ($Frames + $Warmup) / [Math]::Max($Fps, 1) + 20))
  while (-not $child.HasExited -and [DateTime]::UtcNow -lt $deadline) {
    if (-not $counterError) {
      try {
        $counter = Get-Counter '\GPU Engine(*)\Utilization Percentage' -ErrorAction Stop
        $active = @($counter.CounterSamples | Where-Object { $_.InstanceName -like "pid_$($child.Id)_*" })
        if ($active.Count -gt 0) {
          $samples.Add([pscustomobject]@{
            timestamp_utc = $counter.Timestamp.ToUniversalTime().ToString('o')
            counters = @($active | Select-Object InstanceName,CookedValue)
          })
        }
      } catch { $counterError = $_.Exception.Message }
    }
    $null = $child.WaitForExit(750)
  }
  if (-not $child.HasExited) { throw "Loopback benchmark timed out. See $stdout and $stderr" }
  $child.Refresh()
  $childExitCode = $child.ExitCode
  if (-not (Test-Path -LiteralPath $reportPath)) {
    throw "Loopback did not write a report. Exit code $childExitCode. See $stdout and $stderr"
  }
  if ($null -ne $childExitCode -and $childExitCode -ne 0) {
    throw "Loopback exited with code $childExitCode. See $stdout and $stderr"
  }
} finally {
  foreach ($name in $saved.Keys) {
    [Environment]::SetEnvironmentVariable($name, $saved[$name], 'Process')
  }
  if ($child -and -not $child.HasExited) { Stop-MatrixProcessTree -Process $child }
  if ($gpuMonitor -and -not $gpuMonitor.HasExited) { Stop-MatrixProcessTree -Process $gpuMonitor }
  [pscustomobject]@{ source = 'Windows GPU Engine counters for the test process'; error = $counterError; samples = @($samples.ToArray()) } |
    ConvertTo-Json -Depth 6 | Set-Content -LiteralPath (Join-Path $OutputDir 'gpu-engines.json') -Encoding UTF8
}

$report = Get-Content -LiteralPath $reportPath -Raw | ConvertFrom-Json
Write-Output "Loopback report: $reportPath"
Write-Output "$($report.frames_within_budget)/$($report.sample_frames) frames within 3 ms"
if ($report.capture_policy) {
  Write-Output "$($report.capture_policy.waited_for_fresh_frame_and_presented_within_budget)/$($report.sample_frames) waited for a new frame and presented within 3 ms"
}
if ($report.quality) {
  Write-Output ("Quality samples: {0}, Y-PSNR p50: {1:F2} dB, Y-SSIM p50: {2:F5}" -f `
    $report.quality.sample_count, $report.quality.psnr_db_p50, $report.quality.ssim_p50)
}
if ($report.timing_ms.capture_request_to_decode.max -ne $null) {
  Write-Output ("Max request-to-decode: {0:F4} ms" -f $report.timing_ms.capture_request_to_decode.max)
}
if ($report.skipped_present_frames -gt 0) {
  Write-Output "$($report.skipped_present_frames) frames did not present"
}
if (-not $report.passed -and -not $ReportOnly) { exit 2 }
