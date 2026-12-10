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

Write-Output "Windows capture benchmark script contract passed."
