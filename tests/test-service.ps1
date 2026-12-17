#Requires -Version 5.1
#Requires -RunAsAdministrator
# Opt in only on a disposable Windows VM. This registers an automatic service,
# installs machine-wide files and grants access to the supplied empty folder.
# The test removes only its own service. Revert the VM for complete disk cleanup.
[CmdletBinding()]
param(
    [switch]$RunServiceTest,
    [Parameter(Mandatory)][string]$Binary,
    [Parameter(Mandatory)][string]$Dir,
    [Parameter(Mandatory)][ValidateRange(1024,65535)][int]$Port
)
$ErrorActionPreference = 'Stop'
if (!$RunServiceTest) { throw 'Explicit -RunServiceTest required on a disposable Windows VM.' }
if (![Environment]::Is64BitProcess) { throw 'Use a 64-bit PowerShell process.' }

$folder = Get-Item -LiteralPath $Dir -Force
if ($folder -isnot [IO.DirectoryInfo] -or !$folder.Parent -or $folder.FullName -notmatch '^[A-Za-z]:\\' -or
    (Get-ChildItem -LiteralPath $folder.FullName -Force | Select-Object -First 1)) {
    throw 'Supply a dedicated, empty, local test folder.'
}
for ($item = $folder; $item; $item = $item.Parent) {
    if ($item.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) { throw 'Test path must not contain links.' }
}
$vault = $folder.FullName
$owner = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$source = (Get-Item -LiteralPath $Binary).FullName
$digest = (Get-FileHash -LiteralPath $source -Algorithm SHA256).Hash
$installer = Join-Path (Split-Path -Parent $PSScriptRoot) 'install.ps1'
$shell = if ($PSVersionTable.PSEdition -eq 'Core') { Join-Path $PSHOME 'pwsh.exe' } else { Join-Path $PSHOME 'powershell.exe' }
$name = "OneSVD-$Port"
$base = Join-Path $env:ProgramFiles 'OneSVD'
$cli = Join-Path $base 'bin\onesvd.exe'
$image = Join-Path $base "services\$Port\onesvd.exe"
$config = Join-Path $base "services\$Port\service.json"
$url = "http://127.0.0.1:$Port"

# The CLI is shared across ports. Refuse pre-existing installations, including
# stopped services and saved sessions, before invoking the installer at all.
if ((Test-Path -LiteralPath $base) -or (Test-Path -LiteralPath "$env:LOCALAPPDATA\OneSVD") -or
    (Test-Path -LiteralPath "$env:ProgramData\OneSVD") -or
    (Get-CimInstance -ClassName Win32_Service -Filter "Name LIKE 'OneSVD-%'") -or
    (Get-ChildItem -Path Env: | Where-Object { $_.Name -like 'ONESVD_*' })) {
    throw 'Use an isolated VM without OneSVD installations, services, settings or environment variables.'
}
$probe = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Loopback, $Port)
try {
    $probe.ExclusiveAddressUse = $true
    $probe.Start()
} finally { $probe.Stop() }

function Invoke-SmokeInstall {
    # The installer runs in a child shell. All observations happen after it exits.
    & $shell -NoProfile -NonInteractive -File $installer -Binary $source -NoPathUpdate -Dir $vault -Port $Port
    if ($LASTEXITCODE) { throw "Installer failed with exit code $LASTEXITCODE" }
}

function Get-SmokeService {
    $service = Get-CimInstance -ClassName Win32_Service -Filter "Name = '$name'"
    if (!$service) { return }
    $saved = Get-Content -LiteralPath $config -Encoding UTF8 -Raw | ConvertFrom-Json
    if ($service.StartMode -ne 'Auto' -or $service.StartName -ne "NT SERVICE\$name" -or
        $service.PathName -ne ('"' + $image + '" __service ' + $Port) -or
        $saved.owner -ne $owner -or $saved.root -ne "\\?\$vault" -or
        (Get-FileHash -LiteralPath $cli -Algorithm SHA256).Hash -ne $digest -or
        (Get-FileHash -LiteralPath $image -Algorithm SHA256).Hash -ne $digest) {
        throw "Unexpected service identity or configuration. Refusing to manage $name."
    }
    return $service
}

function Invoke-SmokeCli([string]$Action) {
    if (!(Get-SmokeService)) { throw "Missing test service $name" }
    $result = & $cli $Action --port $Port
    if ($LASTEXITCODE) { throw "onesvd $Action failed with exit code $LASTEXITCODE" }
    return $result -join [Environment]::NewLine
}

function Get-SmokeRunningPid {
    $service = Get-SmokeService
    if ($service.State -ne 'Running' -or !$service.ProcessId -or (Invoke-SmokeCli status) -notmatch 'running') {
        throw 'Service is not running after the installer or CLI exited.'
    }
    $health = Invoke-RestMethod -Uri "$url/health" -TimeoutSec 10
    $report = Invoke-RestMethod -Uri "$url/api/integrity" -TimeoutSec 10
    if (!$health.ok -or $report.watched_path -ne $vault) { throw 'Unexpected server health or watched path.' }
    return $service.ProcessId
}

try {
    Invoke-SmokeInstall
    $first = Get-SmokeRunningPid
    Invoke-SmokeInstall
    if ((Get-SmokeRunningPid) -ne $first) { throw 'Reinstall replaced the running process.' }
    Invoke-SmokeCli restart
    if ((Get-SmokeRunningPid) -eq $first) { throw 'Restart kept the same process.' }
    Invoke-SmokeCli stop
    if ((Get-SmokeService).State -ne 'Stopped' -or (Invoke-SmokeCli status) -notmatch 'stopped') {
        throw 'The service did not stop.'
    }
    Invoke-SmokeCli start
    Get-SmokeRunningPid | Out-Null
} finally {
    if (Get-SmokeService) {
        & $cli remove-service --port $Port
        if ($LASTEXITCODE) { throw "Failed to remove test service $name" }
        $deadline = [DateTime]::UtcNow.AddSeconds(10)
        while (Get-CimInstance -ClassName Win32_Service -Filter "Name = '$name'") {
            if ([DateTime]::UtcNow -ge $deadline) { throw "Test service $name is still registered." }
            Start-Sleep -Milliseconds 200
        }
    }
}
Write-Output "Passed automatic startup configuration, account, CLI lifecycle, repeat install, API and cleanup for $name."
