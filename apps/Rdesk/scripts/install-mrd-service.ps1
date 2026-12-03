[CmdletBinding(SupportsShouldProcess = $true, ConfirmImpact = 'High')]
param(
    [string]$SourceDirectory,
    [string]$InstallDirectory,
    [string]$DataDirectory,
    [switch]$InstallClient,
    [switch]$SkipStart
)

$ErrorActionPreference = 'Stop'
. (Join-Path $PSScriptRoot 'mrd-service-management.ps1')
if (-not $SourceDirectory) { $SourceDirectory = Join-Path $PSScriptRoot '..\..\..\target\release' }
if (-not $InstallDirectory) { $InstallDirectory = Join-Path $env:ProgramFiles 'MiniRemoteDesktop' }
if (-not $DataDirectory) { $DataDirectory = Join-Path $env:ProgramData 'MiniRemoteDesktop' }
$serviceName = 'MiniRemoteDesktop'
$serviceSid = 'S-1-5-80-1879472017-33930626-126605267-2295067401-1052995421'
$serviceExe = Join-Path $InstallDirectory 'mrd-service.exe'
$agentExe = Join-Path $InstallDirectory 'mrd-session-agent.exe'
$sourceService = Join-Path $SourceDirectory 'mrd-service.exe'
$sourceAgent = Join-Path $SourceDirectory 'mrd-session-agent.exe'
$clientExe = Join-Path $InstallDirectory 'app.exe'
$sourceClient = Join-Path $SourceDirectory 'app.exe'
$publisherName = 'mrd-official.pub'
$catalogName = 'mrd-plugins\active.json'
$sourceKey = Join-Path $SourceDirectory $publisherName
$installedKey = Join-Path $InstallDirectory $publisherName
$sourceCatalog = Join-Path $SourceDirectory $catalogName
$installedCatalog = Join-Path $InstallDirectory $catalogName
$releaseBinaries = @($sourceService, $sourceAgent, $sourceKey, $sourceCatalog)
$installedBinaries = @($serviceExe, $agentExe, $installedKey, $installedCatalog)
if ($InstallClient) {
    $sourceWorkbench = Join-Path $SourceDirectory 'mrd-workbench.exe'
    $installedWorkbench = Join-Path $InstallDirectory 'mrd-workbench.exe'
    $releaseBinaries += $sourceWorkbench
    $installedBinaries += $installedWorkbench
    $releaseBinaries += $sourceClient
    $installedBinaries += $clientExe
}

function Assert-Administrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if (-not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Installing MiniRemoteDesktop requires an elevated PowerShell session.'
    }
}

function Invoke-Sc {
    param([Parameter(Mandatory)][string[]]$Arguments)
    $result = Invoke-MrdNativeCommand -FilePath "$env:SystemRoot\System32\sc.exe" -Arguments $Arguments
    if ($result.Stdout) { $result.Stdout -split '\r?\n' | Where-Object { $_ } | Write-Output }
    if ($result.ExitCode -ne 0) {
        throw "sc.exe failed ($($result.ExitCode)): $($Arguments -join ' ')"
    }
}

function Set-ProtectedDataAcl {
    param([Parameter(Mandatory)][string]$Path)
    $acl = [Security.AccessControl.DirectorySecurity]::new()
    $acl.SetAccessRuleProtection($true, $false)
    $acl.SetOwner([Security.Principal.SecurityIdentifier]::new('S-1-5-32-544'))
    $inheritance = [Security.AccessControl.InheritanceFlags]'ContainerInherit, ObjectInherit'
    $propagation = [Security.AccessControl.PropagationFlags]::None
    $allow = [Security.AccessControl.AccessControlType]::Allow
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        [Security.Principal.SecurityIdentifier]::new('S-1-5-18'),
        [Security.AccessControl.FileSystemRights]::FullControl,
        $inheritance, $propagation, $allow))
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        [Security.Principal.SecurityIdentifier]::new('S-1-5-32-544'),
        [Security.AccessControl.FileSystemRights]::FullControl,
        $inheritance, $propagation, $allow))
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        [Security.Principal.SecurityIdentifier]::new($serviceSid),
        [Security.AccessControl.FileSystemRights]0x1301bf,
        $inheritance, $propagation, $allow))
    Set-Acl -LiteralPath $Path -AclObject $acl
}

function Get-ServiceSddl {
    $lines = @(Invoke-Sc @('sdshow', $serviceName))
    $descriptors = @($lines | ForEach-Object { $_.ToString().Trim() } | Where-Object { $_ -match '^(O:|G:|D:|S:)' })
    if ($descriptors.Count -ne 1) { throw "Could not read the security descriptor of $serviceName." }
    return $descriptors[0]
}

if (-not $WhatIfPreference) {
    Assert-Administrator
    foreach ($source in $releaseBinaries) {
        if (-not (Test-Path -LiteralPath $source -PathType Leaf)) {
            throw "Required release binary was not found: $source"
        }
    }
}

if ($PSCmdlet.ShouldProcess($serviceName, "Install or update background service in $InstallDirectory; back up existing binaries, preserve startup configuration, and grant interactive start access")) {
    if ((Test-Path -LiteralPath $installedKey) -and
        ((Get-Content -LiteralPath $installedKey -Raw).Trim() -cne (Get-Content -LiteralPath $sourceKey -Raw).Trim())) {
        throw 'Backend publisher key differs from the installed trust anchor.'
    }
    $sourceImages = Join-Path $SourceDirectory 'mrd-plugins'
    $installedImages = Join-Path $InstallDirectory 'mrd-plugins'
    $manifest = (Get-Content -LiteralPath $sourceCatalog -Raw | ConvertFrom-Json).manifest | ConvertFrom-Json
    if ($manifest.os -cne 'windows' -or $manifest.abi_major -ne 1) { throw 'Incompatible backend catalogue.' }
    foreach ($backend in $manifest.backends) {
        if ($backend.file -cnotmatch '^[0-9a-f]{64}-[A-Za-z0-9_.-]+\.dll$' -or
            $backend.sha256 -cne $backend.file.Substring(0, 64)) { throw 'Invalid backend image name.' }
        $digest = (Get-FileHash -LiteralPath (Join-Path $sourceImages $backend.file) -Algorithm SHA256).Hash
        if ($digest -ine $backend.sha256) { throw 'Backend image digest mismatch.' }
    }
    $existing = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
    $wasRunning = $existing -and $existing.Status -eq 'Running'
    $existingConfig = if ($existing) {
        Get-CimInstance -ClassName Win32_Service -Filter "Name='$serviceName'"
    } else { $null }
    if ($existing -and -not $existingConfig) { throw 'Cannot snapshot the installed service configuration; upgrade has not started.' }
    $upgradeState = @{
        CreatedService = $false
        OldSddl = $null
        Backups = @()
        NewFiles = @()
    }
    $binaryPath = '"{0}" --service' -f $serviceExe
    $backupDirectory = Join-Path $InstallDirectory ('service-backup-{0}-{1}' -f [DateTime]::UtcNow.ToString('yyyyMMddTHHmmssZ'), [Guid]::NewGuid().ToString('N').Substring(0, 8))

    Invoke-MrdServiceUpgrade -Stop {
        New-Item -ItemType Directory -Path $InstallDirectory -Force | Out-Null
        if ($existing) {
            $upgradeState.OldSddl = Get-ServiceSddl
            New-Item -ItemType Directory -Path $backupDirectory -Force | Out-Null
            $existingConfig | Select-Object Name, PathName, StartMode | ConvertTo-Json |
                Set-Content -LiteralPath (Join-Path $backupDirectory 'service-config.json') -Encoding UTF8
            $upgradeState.OldSddl | Set-Content -LiteralPath (Join-Path $backupDirectory 'service-sddl.txt') -Encoding ASCII
        }
        if ($InstallClient) {
            # The service authenticates UI peers by this protected installation path.
            # Release running UI file handles before replacing its executable.
            $installedUi = @(Get-CimInstance Win32_Process -Filter "Name='app.exe'" |
                Where-Object { $_.ExecutablePath -and [string]::Equals($_.ExecutablePath, $clientExe, [StringComparison]::OrdinalIgnoreCase) })
            foreach ($ui in $installedUi) { Stop-Process -Id $ui.ProcessId -Force }
        }
        foreach ($installedBinary in $installedBinaries) {
            if (Test-Path -LiteralPath $installedBinary -PathType Leaf) {
                New-Item -ItemType Directory -Path $backupDirectory -Force | Out-Null
                $backupBinary = Join-Path $backupDirectory (Split-Path -Leaf $installedBinary)
                Copy-Item -LiteralPath $installedBinary -Destination $backupBinary -Force
                $upgradeState.Backups += @{ Installed = $installedBinary; Backup = $backupBinary }
            } else { $upgradeState.NewFiles += $installedBinary }
        }
        if ($existing -and $existing.Status -ne 'Stopped') {
            Stop-Service -Name $serviceName -Force
            $existing.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
        }
    } -Install {
        # Executables are replaced only after the old process releases them.
        Copy-Item -LiteralPath $sourceService -Destination $serviceExe -Force
        Copy-Item -LiteralPath $sourceAgent -Destination $agentExe -Force
        if ($InstallClient) {
            Copy-Item -LiteralPath $sourceClient -Destination $clientExe -Force
            Copy-Item -LiteralPath $sourceWorkbench -Destination $installedWorkbench -Force
        }
        New-Item -ItemType Directory -Path $installedImages -Force | Out-Null
        foreach ($backend in $manifest.backends) {
            $targetImage = Join-Path $installedImages $backend.file
            if (-not (Test-Path -LiteralPath $targetImage)) {
                $upgradeState.NewFiles += $targetImage
                Copy-Item -LiteralPath (Join-Path $sourceImages $backend.file) -Destination $targetImage
            }
        }
        Copy-Item -LiteralPath $sourceKey -Destination $installedKey -Force
        Copy-Item -LiteralPath $sourceCatalog -Destination $installedCatalog -Force
        # The installed loader verifies the Ed25519 catalogue and mapped DLL before restart.
        $probe = Invoke-MrdNativeCommand -FilePath $serviceExe -Arguments @('--probe-kernel-backends')
        if ($probe.ExitCode -ne 0) { throw "Installed backend probe failed ($($probe.ExitCode))" }
        New-Item -ItemType Directory -Path $DataDirectory -Force | Out-Null
        Set-ProtectedDataAcl -Path $DataDirectory
    } -Configure {
        if ($existing) {
            # Updating must preserve the user's autostart setting and service account.
            Invoke-Sc @('config', $serviceName, 'binPath=', $binaryPath, 'DisplayName=', 'Mini Remote Desktop Service')
        } else {
            Invoke-Sc @('create', $serviceName, 'binPath=', $binaryPath, 'type=', 'own', 'start=', 'auto', 'obj=', 'LocalSystem', 'DisplayName=', 'Mini Remote Desktop Service')
            $upgradeState.CreatedService = $true
        }
        Invoke-Sc @('sidtype', $serviceName, 'unrestricted')
        Invoke-Sc @('failure', $serviceName, 'reset=', '86400', 'actions=', 'restart/5000/restart/15000/none/0')
        Invoke-Sc @('failureflag', $serviceName, '1')
        Set-MrdServicePreshutdownTimeout -ServiceName $serviceName -Milliseconds 30000
        Invoke-Sc @('description', $serviceName, 'Mini Remote Desktop machine service and interactive Session Agent supervisor')
        $oldSddl = Get-ServiceSddl
        $newSddl = Add-MrdInteractiveServiceStartPermission -Sddl $oldSddl
        if ($newSddl -ne $oldSddl) { Invoke-Sc @('sdset', $serviceName, $newSddl) }
        if (-not [Diagnostics.EventLog]::SourceExists($serviceName)) {
            New-EventLog -LogName Application -Source $serviceName
        }
    } -Start {
        if (-not $SkipStart) {
            Start-Service -Name $serviceName
            (Get-Service -Name $serviceName).WaitForStatus('Running', [TimeSpan]::FromSeconds(30))
        }
    } -Rollback {
        $current = Get-Service -Name $serviceName -ErrorAction SilentlyContinue
        if ($current -and $current.Status -ne 'Stopped') {
            Stop-Service -Name $serviceName -Force
            $current.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(30))
        }
        foreach ($file in $upgradeState.NewFiles) {
            if (Test-Path -LiteralPath $file -PathType Leaf) { Remove-Item -LiteralPath $file -Force }
        }
        foreach ($backup in $upgradeState.Backups) {
            Copy-Item -LiteralPath $backup.Backup -Destination $backup.Installed -Force
        }
        if ($existing -and $existingConfig) {
            $oldStartType = switch ($existingConfig.StartMode) { 'Auto' { 'auto' }; 'Manual' { 'demand' }; 'Disabled' { 'disabled' }; default { throw "Unknown original startup mode: $($existingConfig.StartMode)" } }
            Invoke-Sc @('config', $serviceName, 'binPath=', $existingConfig.PathName, 'start=', $oldStartType)
            if ($upgradeState.OldSddl) { Invoke-Sc @('sdset', $serviceName, $upgradeState.OldSddl) }
            if ($wasRunning) {
                Start-Service -Name $serviceName
                (Get-Service -Name $serviceName).WaitForStatus('Running', [TimeSpan]::FromSeconds(30))
            }
        } elseif ($upgradeState.CreatedService) {
            Invoke-Sc @('delete', $serviceName)
        }
        Write-Warning "Service upgrade failed; previous binaries and startup configuration restored. Backup: $backupDirectory"
    }
    Write-Host "MiniRemoteDesktop service installation configured at $InstallDirectory"
    if (Test-Path -LiteralPath $backupDirectory) { Write-Host "Previous installation backup: $backupDirectory" }
}
