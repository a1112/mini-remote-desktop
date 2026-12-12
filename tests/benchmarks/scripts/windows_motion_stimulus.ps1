function Start-MotionStimulusWindow([string]$Title, [int]$Width = 640, [int]$Height = 360, [switch]$HideConsole) {
  $titleLiteral = $Title.Replace("'", "''")
  $script = @'
Add-Type -AssemblyName System.Windows.Forms
Add-Type -AssemblyName System.Drawing

$title = '__MRD_TITLE__'
$width = __MRD_WIDTH__
$height = __MRD_HEIGHT__
$form = New-Object System.Windows.Forms.Form
$form.Text = $title
$form.StartPosition = 'Manual'
$form.Left = 48
$form.Top = 48
$form.FormBorderStyle = [System.Windows.Forms.FormBorderStyle]::None
$form.ClientSize = New-Object System.Drawing.Size($width, $height)
$form.TopMost = $true
$form.BackColor = [System.Drawing.Color]::Black

$label = New-Object System.Windows.Forms.Label
$label.Dock = [System.Windows.Forms.DockStyle]::Fill
$label.TextAlign = [System.Drawing.ContentAlignment]::MiddleCenter
$label.Font = New-Object System.Drawing.Font('Segoe UI', 24, [System.Drawing.FontStyle]::Bold)
$label.ForeColor = [System.Drawing.Color]::White
$label.Text = $title
$form.Controls.Add($label)

$script:frame = 0
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 8
$timer.Add_Tick({
  $script:frame += 1
  $r = ($script:frame * 5) % 256
  $g = ($script:frame * 11) % 256
  $b = ($script:frame * 17) % 256
  $form.BackColor = [System.Drawing.Color]::FromArgb($r, $g, $b)
  $label.Text = '{0}  frame {1}' -f $title, $script:frame
  $form.Invalidate()
})
$timer.Start()
[System.Windows.Forms.Application]::Run($form)
'@.Replace("__MRD_TITLE__", $titleLiteral).Replace("__MRD_WIDTH__", [string]$Width).Replace("__MRD_HEIGHT__", [string]$Height)

  $encoded = [Convert]::ToBase64String([System.Text.Encoding]::Unicode.GetBytes($script))
  $windowStyle = if ($HideConsole) { 'Hidden' } else { 'Normal' }
  Start-Process `
    -FilePath "powershell.exe" `
    -ArgumentList @("-NoProfile", "-STA", "-ExecutionPolicy", "Bypass", "-EncodedCommand", $encoded) `
    -WindowStyle $windowStyle `
    -PassThru
}

function Resolve-ProcessWindowCaptureSourceId($Process, [int]$TimeoutSecs = 5) {
  if (-not $Process) { return "" }
  $watch = [Diagnostics.Stopwatch]::StartNew()
  while ($watch.Elapsed.TotalSeconds -lt $TimeoutSecs) {
    $Process.Refresh()
    if ($Process.HasExited) { return "" }
    $hwnd = $Process.MainWindowHandle.ToInt64()
    if ($hwnd -ne 0) { return ("windows:window:0x{0:X}" -f $hwnd) }
    Start-Sleep -Milliseconds 100
  }
  ""
}
