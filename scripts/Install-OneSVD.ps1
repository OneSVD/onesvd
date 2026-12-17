# Register named, limited-privilege OneSVD tasks for the current Windows user.
[CmdletBinding(SupportsShouldProcess)]
param(
    [Parameter(Mandatory)][ValidateSet('Boot','Logon')][string]$Mode,
    [Parameter(Mandatory)][string]$Vault,
    [string]$Binary = (Join-Path $PSScriptRoot '..\target\release\onesvd-rust.exe'),
    [string]$BindAddress = '127.0.0.1',
    [string]$Allow,
    [ValidateRange(1,65535)][int]$Port = 7777,
    [ValidateRange(1,64)][int]$Jobs = 4,
    [switch]$PromptToken,
    [switch]$ReuseConfig,
    [switch]$StartNow
)
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version Latest
$identity = [Security.Principal.WindowsIdentity]::GetCurrent()
$principal = [Security.Principal.WindowsPrincipal]::new($identity)
if ($Mode -eq 'Boot' -and -not $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
    throw 'Boot registration needs elevated PowerShell under the same user. Use Logon for an interactive task.'
}
$prefix = "OneSVD-$($identity.User.Value)"
$base = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'OneSVD'
$install = Join-Path $base 'service'
$config = Join-Path $install 'service.env'
$exe = Join-Path $install 'onesvd-rust.exe'
$source = Get-Item -LiteralPath $Binary
$folder = Get-Item -LiteralPath $Vault
if ($source.PSIsContainer -or $source.Extension -ne '.exe' -or -not $folder.PSIsContainer) {
    throw 'Supply a Rust executable and an existing vault folder.'
}
$path = $folder.FullName.TrimEnd('\')
if ($folder.PSProvider.Name -ne 'FileSystem' -or $path -notmatch '^[a-zA-Z]:\\.' -or
    $base.StartsWith("$path\", [StringComparison]::OrdinalIgnoreCase) -or
    $path.StartsWith("$base\", [StringComparison]::OrdinalIgnoreCase) -or $path -eq $base) {
    throw 'Use a dedicated local vault separate from the application and cache.'
}
# Reject redirected application paths and vault junctions. Scheduled tasks
# must resolve the same stable, local paths even before interactive logon.
function Test-OneSVDLocalPath([string]$Location) {
    while ($Location) {
        if (Test-Path -LiteralPath $Location) {
            $item = Get-Item -LiteralPath $Location -Force
            if ($item.Attributes -band [IO.FileAttributes]::ReparsePoint) {
                throw "A service path traverses a reparse point: $Location"
            }
        }
        $Location = [IO.Path]::GetDirectoryName($Location)
    }
}
Test-OneSVDLocalPath $path
Test-OneSVDLocalPath $exe
Test-OneSVDLocalPath $config
if ($ReuseConfig -and ($PromptToken -or -not (Test-Path -LiteralPath $config -PathType Leaf))) {
    throw 'ReuseConfig needs an existing service.env and cannot be combined with PromptToken.'
}
if (-not $ReuseConfig -and (Test-Path -LiteralPath $config)) {
    throw 'A service config already exists. Use -ReuseConfig or move the old configuration aside first.'
}
$ip = [ipaddress]::Parse($BindAddress)
if ($ip.AddressFamily -ne 'InterNetwork' -or $ip.GetAddressBytes()[0] -eq 0 -or $ip.GetAddressBytes()[0] -ge 224) {
    throw 'Provide one specific IPv4 address.'
}
$BindAddress = $ip.ToString()
$local = [ipaddress]::IsLoopback($ip)
if (-not $Allow -and $local) { $Allow = '127.0.0.0/8' }
if ($Allow -notmatch '^(\d{1,3}(?:\.\d{1,3}){3})/([1-9]|[12]\d|3[0-2])$') {
    throw 'Specify -Allow with a single IPv4 subnet and prefix length 1 through 32.'
}
$subnet = [ipaddress]::Parse($Matches[1])
$bits = [int]$Matches[2]
$Allow = "$($subnet.ToString())/$bits"
function Get-OneSVDPrefix([ipaddress]$Address) {
    $octets = foreach ($octet in $Address.GetAddressBytes()) { [Convert]::ToString($octet,2).PadLeft(8,'0') }
    return ($octets -join '').Substring(0,$bits)
}
if ((Get-OneSVDPrefix $ip) -ne (Get-OneSVDPrefix $subnet)) {
    throw 'The allowlist must include the local address for the tray and local browser.'
}
foreach ($role in 'Server','Tray') {
    if (Get-ScheduledTask -TaskPath '\' -TaskName "$prefix-$role" -ErrorAction SilentlyContinue) {
        throw "Task $prefix-$role already exists. Remove the prior OneSVD registration before reinstalling."
    }
}
if (-not $PSCmdlet.ShouldProcess("$($identity.Name) on $BindAddress port $Port", "Install OneSVD $Mode tasks")) { return }

# Keep only a password verifier. No secret or verifier is placed in task arguments.
$lines = @()
if (-not $ReuseConfig) {
    $token = $env:ONESVD_TOKEN
    $digest = $env:ONESVD_TOKEN_SHA256
    if ($PromptToken) {
        $secret = Read-Host 'OneSVD access token' -AsSecureString
        try { $token = [Net.NetworkCredential]::new('', $secret).Password }
        finally { $secret.Dispose() }
        if ([string]::IsNullOrWhiteSpace($token)) { throw 'Empty access token.' }
        $digest = $null
    }
    if ($token -and $digest) { throw 'Choose ONESVD_TOKEN or ONESVD_TOKEN_SHA256, not both.' }
    if ($token) {
        if ([string]::IsNullOrWhiteSpace($token)) { throw 'Empty access token.' }
        $sha = [Security.Cryptography.SHA256]::Create()
        $bytes = [Text.Encoding]::UTF8.GetBytes($token)
        try { $digest = [BitConverter]::ToString($sha.ComputeHash($bytes)).Replace('-','').ToLowerInvariant() }
        finally { $sha.Dispose(); [Array]::Clear($bytes,0,$bytes.Length); $token = $null }
    }
    if (-not $local -and -not $digest) { throw 'LAN mode needs an existing access token. Supply -PromptToken or set ONESVD_TOKEN.' }
    if ($digest) {
        if ($digest -notmatch '\A[0-9a-f]{64}\z') { throw 'Invalid token digest.' }
        $lines += "ONESVD_TOKEN_SHA256=$digest"
    }
    if ($env:ONESVD_UPLOAD_LOCK) {
        if ($env:ONESVD_UPLOAD_LOCK -notmatch '\A[0-9a-f]{64}\z') { throw 'Invalid upload lock digest.' }
        $lines += "ONESVD_UPLOAD_LOCK=$env:ONESVD_UPLOAD_LOCK"
    }
    $cache = $env:ONESVD_CACHE_DIR
    if (-not $cache) { $cache = Join-Path $base 'cache' }
    if ($cache -notmatch '^[A-Za-z]:\\.' -or $cache -match '[\r\n]') { throw 'Use an absolute, local ONESVD_CACHE_DIR.' }
    $cache = [IO.Path]::GetFullPath($cache)
    if ($cache -eq $path -or $cache.StartsWith("$path\", [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Cache directory must be outside the vault.'
    }
    $lines += "ONESVD_CACHE_DIR=$cache"
    foreach ($key in 'ONESVD_VERIFY_INTERVAL_SECS','ONESVD_UPLOAD_TTL_SECS','ONESVD_MIN_FREE_BYTES','ONESVD_QUOTA_BYTES') {
        $value = [Environment]::GetEnvironmentVariable($key)
        if ($value) {
            if ($value -notmatch '\A[0-9]+\z') { throw "Expected an integer for $key." }
            $lines += "$key=$value"
        }
    }
} elseif (-not $local -and -not (Select-String -LiteralPath $config -Pattern '^ONESVD_TOKEN_SHA256=[0-9a-f]{64}$' -Quiet)) {
    throw 'Existing config is missing the LAN verifier.'
}

[IO.Directory]::CreateDirectory($install) | Out-Null
$acl = [Security.AccessControl.DirectorySecurity]::new()
$acl.SetAccessRuleProtection($true,$false)
foreach ($sid in @($identity.User, [Security.Principal.SecurityIdentifier]::new('S-1-5-18'))) {
    $acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
        $sid, 'FullControl', 'ContainerInherit,ObjectInherit', 'None', 'Allow'))
}
Set-Acl -LiteralPath $install -AclObject $acl
if ($source.FullName -ne $exe) { Copy-Item -LiteralPath $source.FullName -Destination $exe -Force }
if (-not $ReuseConfig) { [IO.File]::WriteAllLines($config, [string[]]$lines, [Text.UTF8Encoding]::new($false)) }

$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
    -StartWhenAvailable -MultipleInstances IgnoreNew -ExecutionTimeLimit ([TimeSpan]::Zero) `
    -RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1)
$login = New-ScheduledTaskTrigger -AtLogOn -User $identity.Name
$interactive = New-ScheduledTaskPrincipal -UserId $identity.Name -LogonType Interactive -RunLevel Limited
$roles = @('Server')
if ($Mode -eq 'Boot') { $roles += 'Tray' }
$registered = @()
try {
    foreach ($role in $roles) {
        $taskName = "$prefix-$role"
        $trigger = $login
        $account = $interactive
        $arguments = 'tray --host {0} --port {1} -- "{2}"' -f $BindAddress,$Port,$path
        if ($role -eq 'Server') {
            $trayFlag = '--tray'
            if ($Mode -eq 'Boot') {
                $trayFlag = ''
                $trigger = New-ScheduledTaskTrigger -AtStartup
                $account = New-ScheduledTaskPrincipal -UserId $identity.Name -LogonType S4U -RunLevel Limited
            }
            $arguments = 'serve {0} --host {1} --allow {2} --port {3} --jobs {4} --service-config "{5}" -- "{6}"' -f `
                $trayFlag,$BindAddress,$Allow,$Port,$Jobs,$config,$path
        }
        $action = New-ScheduledTaskAction -Execute $exe -WorkingDirectory $install -Argument $arguments
        Register-ScheduledTask -TaskPath '\' -TaskName $taskName -Description "OneSVD $role for $($identity.Name)" `
            -Action $action -Principal $account -Trigger $trigger -Settings $settings | Out-Null
        $registered += $taskName
    }
} catch {
    foreach ($name in $registered) {
        Unregister-ScheduledTask -TaskPath '\' -TaskName $name -Confirm:$false
    }
    throw
}
foreach ($name in $registered) {
    if ($StartNow) { Start-ScheduledTask -TaskPath '\' -TaskName $name }
    Get-ScheduledTask -TaskPath '\' -TaskName $name | Select-Object TaskName,State
}
