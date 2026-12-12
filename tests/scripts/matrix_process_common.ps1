. (Join-Path $PSScriptRoot "process_tree_common.ps1")

function Get-CurrentPowerShellExecutable {
  $path = (Get-Process -Id $PID -ErrorAction Stop).Path
  if ([string]::IsNullOrWhiteSpace($path)) {
    throw "Unable to resolve the current PowerShell executable"
  }
  return $path
}

function Stop-MatrixProcessTree {
  param([Parameter(Mandatory = $true)][Diagnostics.Process]$Process)

  if ($Process.HasExited) { return }
  if ([Diagnostics.Process].GetMethod("Kill", [type[]]@([bool]))) {
    try {
      $Process.Kill($true)
      return
    } catch {
      if ($Process.HasExited) { return }
    }
  }
  Stop-ProcessTreeCrossPlatform -ProcessId $Process.Id
}

function ConvertTo-MatrixProcessArgument {
  param([AllowEmptyString()][string]$Value)

  if ($Value.Length -gt 0 -and $Value -notmatch '[\s"]') {
    return $Value
  }
  # Windows PowerShell runs on .NET Framework, which exposes only a command-line string.
  $quoted = $Value -replace '(\\*)"', '$1$1\"' -replace '(\\+)$', '$1$1'
  return '"' + $quoted + '"'
}

function Invoke-MatrixProcess {
  param(
    [Parameter(Mandatory = $true)]
    [string]$FilePath,
    [string[]]$ArgumentList = @(),
    [Parameter(Mandatory = $true)]
    [string]$WorkingDirectory,
    [Parameter(Mandatory = $true)]
    [string]$StdoutPath,
    [Parameter(Mandatory = $true)]
    [string]$StderrPath,
    [int]$TimeoutSeconds = 300,
    [hashtable]$Environment = @{},
    [switch]$AboveNormalPriority
  )

  $startInfo = [Diagnostics.ProcessStartInfo]::new()
  $startInfo.FileName = $FilePath
  if ($startInfo.PSObject.Properties["ArgumentList"]) {
    foreach ($argument in $ArgumentList) {
      $startInfo.ArgumentList.Add($argument)
    }
  } else {
    $startInfo.Arguments = ($ArgumentList | ForEach-Object {
      ConvertTo-MatrixProcessArgument -Value $_
    }) -join ' '
  }
  $startInfo.WorkingDirectory = $WorkingDirectory
  $startInfo.UseShellExecute = $false
  $startInfo.CreateNoWindow = $true
  $startInfo.RedirectStandardOutput = $true
  $startInfo.RedirectStandardError = $true
  foreach ($entry in $Environment.GetEnumerator()) {
    if ($null -eq $entry.Value) {
      $startInfo.EnvironmentVariables.Remove($entry.Key)
    } else {
      $startInfo.EnvironmentVariables[$entry.Key] = [string]$entry.Value
    }
  }

  $process = [Diagnostics.Process]::new()
  $process.StartInfo = $startInfo
  $stdoutFile = $null
  $stderrFile = $null
  $started = $false
  try {
    # CopyToAsync batches reads. Write each chunk through so short log messages are visible.
    $stdoutFile = [IO.FileStream]::new($StdoutPath, 'Create', 'Write', 'Read', 1, $true)
    $stderrFile = [IO.FileStream]::new($StderrPath, 'Create', 'Write', 'Read', 1, $true)
    $started = $process.Start()
    if (-not $started) { throw "Unable to start $FilePath" }
    if ($AboveNormalPriority -and [System.Environment]::OSVersion.Platform -eq [System.PlatformID]::Win32NT) {
      try {
        $process.PriorityClass = [Diagnostics.ProcessPriorityClass]::AboveNormal
      } catch {
        # A short-lived command may exit before we can change its priority.
      }
    }

    $stdoutTask = $process.StandardOutput.BaseStream.CopyToAsync($stdoutFile)
    $stderrTask = $process.StandardError.BaseStream.CopyToAsync($stderrFile)
    $timeoutMs = [int][Math]::Min([int]::MaxValue, 1000L * [Math]::Max(1, $TimeoutSeconds))
    $timedOut = -not $process.WaitForExit($timeoutMs)
    if ($timedOut) {
      Stop-MatrixProcessTree -Process $process
    }

    $logsClosed = [Threading.Tasks.Task]::WaitAll(@($stdoutTask, $stderrTask), 5000)
    if (-not $logsClosed -and -not $timedOut) {
      throw "Log streams for $FilePath did not close after the process exited"
    }

    return [pscustomobject]@{
      ExitCode = if ($timedOut) { 124 } else { $process.ExitCode }
      TimedOut = $timedOut
    }
  } finally {
    if ($started -and -not $process.HasExited) {
      Stop-MatrixProcessTree -Process $process
    }
    $process.Dispose()
    if ($null -ne $stdoutFile) { $stdoutFile.Dispose() }
    if ($null -ne $stderrFile) { $stderrFile.Dispose() }
  }
}
