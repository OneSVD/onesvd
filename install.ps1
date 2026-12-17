# OneSVD for Windows x64. Run without arguments for guided setup.
[CmdletBinding(PositionalBinding = $false)]
param(
    [Alias('Vault')][ValidateNotNullOrEmpty()][string]$Dir = '.',
    [ValidateRange(1,65535)][int]$Port = 7777,
    [switch]$LAN,
    [ValidateNotNullOrEmpty()][string]$Subnet,
    [switch]$PromptToken,
    [switch]$ClearToken,
    [switch]$SessionOnly,
    [switch]$NoPathUpdate,
    [switch]$Interactive,
    [switch]$NonInteractive,
    [switch]$Source,
    [switch]$Release,
    [switch]$Rebuild,
    [ValidateNotNullOrEmpty()][string]$Binary
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$version = '0.1.6'
$sourceCommit = '22dd73e43fc38907792067a4047b96410fbf0a90'
$releaseHash = '1d95676e8947f9b3c16ff257266eb111126860a9f0340430a1f167e222e3f50a'
$sourceHash = 'c57de942e95b3f98b66199fda2b32ff42a8355ef4100c1e81d4b0c6102d917fe'

function Get-OneSvdHash($InputData) {
    $sha = [Security.Cryptography.SHA256]::Create()
    try { return [BitConverter]::ToString($sha.ComputeHash($InputData)).Replace('-', '').ToLowerInvariant() }
    finally { $sha.Dispose() }
}
function Get-OneSvdFileHash([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try { return Get-OneSvdHash $stream }
    finally { $stream.Dispose() }
}
function Get-OneSvdDownload([string]$Url, [string]$File, [string]$Digest) {
    Invoke-WebRequest -UseBasicParsing -Uri $Url -OutFile $File
    if ((Get-OneSvdFileHash $File) -ne $Digest) { throw "SHA-256 checksum failed for $Url" }
}
function Get-OneSvdSource([string]$Work) {
    $zip = Join-Path $Work 'source.zip'
    $src = Join-Path $Work 'source'
    Write-Host "Fetching OneSVD v$version source from github.com/OneSVD/onesvd..."
    Invoke-WebRequest -UseBasicParsing -Uri "https://codeload.github.com/OneSVD/onesvd/zip/$sourceCommit" -OutFile $zip
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    $entries = [Collections.Generic.SortedDictionary[string,string]]::new([StringComparer]::Ordinal)
    try {
        # Only extract the manifest, lockfile, build script and Rust tree. Verify their contents
        # independently of GitHub's ZIP compression and archive timestamps.
        foreach ($item in $archive.Entries) {
            $name = $item.FullName -replace '^[^/]+/', ''
            if ($name -cnotmatch '^(Cargo\.(lock|toml)|build\.rs|src/[\w./-]+)$' -or !$item.Name) { continue }
            if ($name.Split('/') -contains '..') { throw 'Invalid archive path' }
            $file = Join-Path $src $name
            [IO.Directory]::CreateDirectory([IO.Path]::GetDirectoryName($file)) | Out-Null
            [IO.Compression.ZipFileExtensions]::ExtractToFile($item, $file)
            $entries.Add($name, (Get-OneSvdFileHash $file))
        }
    } finally { $archive.Dispose() }
    $manifest = foreach ($pair in $entries.GetEnumerator()) { $pair.Value + '  ' + $pair.Key }
    $bytes = [Text.Encoding]::UTF8.GetBytes(($manifest -join [char]10) + [char]10)
    if ((Get-OneSvdHash $bytes) -ne $sourceHash) { throw 'OneSVD source checksum failed.' }
    return $src
}

function Build-OneSvd([string]$Work, [string]$Source) {
    # Keep toolchains and the build environment out of the vault and user profile settings.
    $old = @{}
    foreach ($name in 'PATH','CARGO_HOME','RUSTUP_HOME','CARGO_TARGET_DIR','CC','AR','RUSTFLAGS','RUSTC','RUSTC_WRAPPER','CARGO_ENCODED_RUSTFLAGS','CARGO_BUILD_TARGET','ONESVD_BUILD_COMMIT') {
        $old[$name] = [Environment]::GetEnvironmentVariable($name)
    }
    Push-Location -LiteralPath $Source
    try {
        $env:CARGO_HOME = Join-Path $Work 'cargo'
        $env:RUSTUP_HOME = Join-Path $Work 'rustup'
        $env:CARGO_TARGET_DIR = Join-Path $Work 'target'
        $env:ONESVD_BUILD_COMMIT = $sourceCommit
        $env:RUSTC = $env:RUSTC_WRAPPER = $env:CARGO_ENCODED_RUSTFLAGS = $env:CARGO_BUILD_TARGET = $null
        # Use the Rust distribution's matching Windows runtime and linker libraries.
        $env:RUSTFLAGS = '-C link-self-contained=yes'
        $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
        $rustup = Join-Path $Work 'rustup.exe'
        $toolchain = '1.100.1-x86_64-pc-windows-gnu'
        Write-Host 'Preparing a temporary Rust toolchain and SQLite compiler...'
        Get-OneSvdDownload 'https://static.rust-lang.org/rustup/archive/1.29.4/x86_64-pc-windows-msvc/rustup-init.exe' $rustup '0dc87b5146cae6cc2f7dd73ba0c44d5937cdbb50b3937d6a5bb3b9a8f303876b'
        & $rustup toolchain install $toolchain --profile minimal --no-self-update
        if ($LASTEXITCODE) { throw 'Could not install the temporary Rust toolchain.' }
        $kit = Join-Path $Work 'w64devkit.zip'
        Get-OneSvdDownload 'https://github.com/skeeto/w64devkit/releases/download/v1.23.0/w64devkit-1.23.0.zip' $kit '5c7dce6762be3e0dba648a9317790444c0e2f1ef3e677315c115727d7a549539'
        [IO.Compression.ZipFile]::ExtractToDirectory($kit, $Work)
        if (!(Test-Path -LiteralPath "$Work\w64devkit\bin\gcc.exe")) {
            throw 'Could not unpack the SQLite compiler.'
        }
        $env:CC = 'gcc.exe'
        $env:AR = 'ar.exe'
        $rust = Join-Path $env:RUSTUP_HOME "toolchains\$toolchain\bin"
        $env:PATH = "$rust;$Work\w64devkit\bin;$env:PATH"
        Write-Host 'Building OneSVD from source. The first build can take a few minutes.'
        & "$rust\cargo.exe" build --release --locked
        if ($LASTEXITCODE) { throw 'Cargo build failed.' }
    } finally {
        foreach ($key in $old.Keys) { [Environment]::SetEnvironmentVariable($key, $old[$key], 'Process') }
        Pop-Location
    }
}

function Get-OneSvdLanSubnet([string]$Subnet) {
    $requested = ConvertTo-OneSvdPrivateNetwork $Subnet
    if ($Subnet -and !$requested) {
        throw 'Use -Subnet with an RFC 1918 IPv4 network and prefix /8 to /30, for example 192.168.1.0/24.'
    }
    try {
        # IANA interface types 6 and 71 are Ethernet and Wi-Fi. Exclude VPNs
        # and host-only virtual switches even if they have a private address.
        $active = @(Get-NetAdapter -Physical -ErrorAction Stop |
            Where-Object { $_.Status -eq 'Up' -and $_.InterfaceType -in 6,71 } |
            Select-Object -ExpandProperty InterfaceIndex)
        if (!$requested) {
            $routed = @(Get-NetRoute -AddressFamily IPv4 -PolicyStore ActiveStore -ErrorAction Stop |
                Where-Object { $_.DestinationPrefix -eq '0.0.0.0/0' -and $_.NextHop -ne '0.0.0.0' -and $_.State -ne 'Dead' } |
                Select-Object -ExpandProperty InterfaceIndex)
        }
        $addresses = Get-NetIPAddress -AddressFamily IPv4 -PolicyStore ActiveStore -ErrorAction Stop
        $candidates = @(foreach ($address in $addresses) {
            if ($address.InterfaceIndex -notin $active -or $address.AddressState -ne 'Preferred' -or $address.SkipAsSource) { continue }
            $network = ConvertTo-OneSvdPrivateNetwork "$($address.IPAddress)/$($address.PrefixLength)" -InterfaceAddress
            if ($network) { [pscustomobject]@{ Network = $network; Index = $address.InterfaceIndex } }
        })
    } catch {
        throw "Cannot inspect active Windows LAN adapters. Check the NetAdapter and NetTCPIP modules. $($_.Exception.Message)"
    }
    if (!$requested) {
        $networks = @($candidates | Where-Object { $_.Index -in $routed } | Select-Object -ExpandProperty Network | Sort-Object -Unique)
        if (!$networks.Count) {
            throw 'No routed private IPv4 LAN found. Connect Ethernet or Wi-Fi, or specify an active local network with -Subnet.'
        }
        if ($networks.Count -gt 1) {
            throw "Multiple active LANs found. Choose one with -Subnet ($($networks -join ', '))."
        }
        $requested = $networks[0]
    }
    # The service binds one address. A second matching address can be on an
    # adapter without a default route and still make the selection ambiguous.
    $selected = @($candidates | Where-Object { $_.Network -eq $requested })
    if (!$selected.Count) {
        throw "No active physical Ethernet or Wi-Fi adapter matches $requested. Check the address and exact prefix length."
    }
    if ($selected.Count -gt 1) {
        throw "Multiple active addresses match $requested. Leave only one active address on that network."
    }
    return $requested
}

# Return only networks wholly within 10/8, 172.16/12 or 192.168/16. Accept
# host/prefix input but never let a wider prefix include public addresses.
function ConvertTo-OneSvdPrivateNetwork([string]$Subnet, [switch]$InterfaceAddress) {
    if ($Subnet -notmatch '^([0-9]+(?:\.[0-9]+){3})/([89]|[12][0-9]|30)\z') { return }
    $ip = $null
    if (![Net.IPAddress]::TryParse($Matches[1], [ref]$ip) -or $ip.ToString() -ne $Matches[1]) { return }
    $bytes = $ip.GetAddressBytes()
    $prefix = [int]$Matches[2]
    if (!($bytes[0] -eq 10 -or
        ($bytes[0] -eq 172 -and $bytes[1] -in 16..31 -and $prefix -ge 12) -or
        ($bytes[0] -eq 192 -and $bytes[1] -eq 168 -and $prefix -ge 16))) { return }
    $isNetwork = $isBroadcast = $true
    for ($i = 0; $i -lt 4; $i++) {
        $bits = [Math]::Min(8, [Math]::Max(0, $prefix - 8 * $i))
        $hostMask = 255 -shr $bits
        $hostBits = $bytes[$i] -band $hostMask
        if ($hostBits -ne 0) { $isNetwork = $false }
        if ($hostBits -ne $hostMask) { $isBroadcast = $false }
        $bytes[$i] -= $hostBits
    }
    if ($InterfaceAddress -and ($isNetwork -or $isBroadcast)) { return }
    return "$($bytes -join '.')/$prefix"
}

function Test-OneSvdPath([string]$Location) {
    for ($path = $Location; $path; $path = [IO.Path]::GetDirectoryName($path)) {
        if ((Test-Path -LiteralPath $path) -and
            (Get-Item -LiteralPath $path -Force).LinkType -in 'Junction','SymbolicLink') {
            throw "Choose a direct path without junctions or symlinks: $path"
        }
    }
}

function Test-OneSvdAdministrator {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    return $principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
}

function Get-OneSvdVault([string]$Path, [string]$Base, [bool]$SessionOnly) {
    $folder = Get-Item -LiteralPath $Path -Force
    if ($folder -isnot [IO.DirectoryInfo]) { throw 'Use an existing filesystem folder.' }
    $vault = $folder.FullName
    $vaultPrefix = $vault.TrimEnd('\') + '\'
    if (!$SessionOnly) {
        if ($vault -notmatch '^[A-Za-z]:\\.' -or $folder.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
            throw 'Choose a local folder available at boot, outside drive roots, links and cloud placeholders.'
        }
        foreach ($systemDir in @([Environment]::GetFolderPath('Windows'), [Environment]::GetFolderPath('ProgramFiles'), [Environment]::GetFolderPath('ProgramFilesX86'))) {
            if ($systemDir -and $vaultPrefix.StartsWith($systemDir + '\', [StringComparison]::OrdinalIgnoreCase)) {
                throw "Choose a data folder outside Windows and Program Files. Current folder is $vault."
            }
        }
    }
    if (($Base + '\').StartsWith($vaultPrefix, [StringComparison]::OrdinalIgnoreCase) -or
        $vaultPrefix.StartsWith($Base + '\', [StringComparison]::OrdinalIgnoreCase)) {
        throw 'Use -Dir to choose a watched folder separate from the OneSVD install directory.'
    }
    Test-OneSvdPath $vault
    return $vault
}

function Read-OneSvdInput([string]$Question) {
    $answer = Read-Host $Question
    if ($null -eq $answer) { throw 'Setup needs a console. Pass installer flags for unattended setup.' }
    return $answer.Trim()
}

function Read-OneSvdChoice([string]$Question, [string[]]$Choices) {
    Write-Host $Question
    for ($i = 0; $i -lt $Choices.Count; $i++) {
        Write-Host "  $($i + 1) $($Choices[$i])"
    }
    while ($true) {
        $answer = Read-OneSvdInput 'Choose [1]'
        if (!$answer) { return 1 }
        if ($answer -in (1..$Choices.Count)) { return [int]$answer }
        Write-Host "Enter a number from 1 to $($Choices.Count)."
    }
}

function Read-OneSvdYesNo([string]$Question, [bool]$Default) {
    $hint = if ($Default) { 'Y/n' } else { 'y/N' }
    while ($true) {
        $answer = Read-OneSvdInput "$Question [$hint]"
        if (!$answer) { return $Default }
        if ($answer -in 'y','yes') { return $true }
        if ($answer -in 'n','no') { return $false }
        Write-Host 'Enter Y or N.'
    }
}

function Read-OneSvdTokenHash {
    $secret = Read-Host 'OneSVD access token' -AsSecureString
    $bytes = $null
    try {
        $bytes = [Text.Encoding]::UTF8.GetBytes([Net.NetworkCredential]::new('', $secret).Password)
        if (!$bytes.Length) { throw 'The token cannot be empty.' }
        return Get-OneSvdHash $bytes
    } finally {
        if ($bytes) { [Array]::Clear($bytes, 0, $bytes.Length) }
        $secret.Dispose()
    }
}

# Preserve existing unattended commands. -Interactive fills in missing choices.
$guided = $Interactive -or (!$NonInteractive -and $PSBoundParameters.Count -eq 0)
if ($NonInteractive -and ($Interactive -or $PromptToken)) {
    throw 'Use -NonInteractive without -Interactive or -PromptToken.'
}
if ($Source -and ($Release -or $Binary)) { throw 'Use -Source without -Release or -Binary.' }
if ($Release -and ($Binary -or $Rebuild)) { throw 'Use -Release on its own without -Binary or -Rebuild.' }
if ($Binary -and $Rebuild) { throw 'Choose -Binary or -Rebuild.' }
if ($ClearToken -and ($PromptToken -or $env:ONESVD_TOKEN -or $env:ONESVD_TOKEN_SHA256)) {
    throw 'Use -ClearToken without -PromptToken, ONESVD_TOKEN or ONESVD_TOKEN_SHA256.'
}
if ($PromptToken -and $env:ONESVD_TOKEN) { throw 'Choose -PromptToken or ONESVD_TOKEN.' }
if ($ClearToken -and $SessionOnly) { throw 'Use -ClearToken with a Windows service. Remove -SessionOnly.' }
if ($SessionOnly -and $LAN) { throw 'Use -LAN with a Windows service. Remove -SessionOnly.' }
if ($Subnet -and !$LAN) { throw 'Use -Subnet together with -LAN.' }

if ($guided) {
    Write-Host "OneSVD v$version for Windows x64"
    Write-Host 'Press Enter for the defaults in brackets or Ctrl+C to cancel.'
    if (!$PSBoundParameters.ContainsKey('SessionOnly') -and !$LAN -and !$ClearToken) {
        $SessionOnly = (Read-OneSvdChoice 'When should OneSVD run?' @(
            'Windows service - starts at boot before sign-in (requires Administrator)'
            'Current session - local only, stops at sign-out'
        )) -eq 2
    }
}
if (!$SessionOnly) {
    if (!(Test-OneSvdAdministrator)) {
        throw 'Run PowerShell as Administrator to install the automatic OneSVD Windows service. For a per-user process only, use -SessionOnly.'
    }
    if (![Environment]::Is64BitProcess) { throw 'Run the installer in 64-bit PowerShell.' }
}
if ($guided -and !$Release -and !$Source -and !$Binary -and !$Rebuild) {
    $Release = (Read-OneSvdChoice 'How should OneSVD be installed?' @(
        'Release - download the verified EXE from GitHub'
        'Source - build the tagged Rust source locally (takes a few minutes)'
    )) -eq 1
}
if ($env:LOCALAPPDATA -notmatch '^[a-zA-Z]:[\\/]') { throw 'Expected a local Windows profile.' }
$parent = if ($SessionOnly) { $env:LOCALAPPDATA } else { [Environment]::GetFolderPath('ProgramFiles') }
$base = [IO.Path]::GetFullPath((Join-Path $parent 'OneSVD'))
$askDir = $guided -and !$PSBoundParameters.ContainsKey('Dir')
while ($true) {
    if ($askDir) {
        $path = Read-OneSvdInput "Existing folder to watch [$(Get-Location)]"
        $Dir = if ($path) { $path -replace '^(["''])(.+)\1$', '$2' } else { '.' }
    }
    try {
        $vault = Get-OneSvdVault $Dir $base $SessionOnly
        break
    } catch {
        if (!$askDir) { throw }
        Write-Host $_.Exception.Message
    }
}

$askPort = $guided -and !$PSBoundParameters.ContainsKey('Port')
while ($true) {
    if ($askPort) {
        $number = Read-OneSvdInput 'HTTP port [7777]'
        if (!$number) { $number = '7777' }
        if ($number -notmatch '^[0-9]{1,5}$' -or [int]$number -lt 1 -or [int]$number -gt 65535) {
            Write-Host 'Enter a port from 1 to 65535.'
            continue
        }
        $Port = [int]$number
    }
    if (!$SessionOnly -or !(Test-Path -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\OneSVD-$Port")) { break }
    if (!$askPort) { throw "OneSVD-$Port is already registered as a service. Choose a different -Port for -SessionOnly." }
    Write-Host "OneSVD-$Port is already a service. Choose another port."
}

$bin = Join-Path $base 'bin'
$exe = Join-Path $bin 'onesvd.exe'
$receipt = Join-Path $base 'install.txt'
Test-OneSvdPath $exe
Test-OneSvdPath $receipt
if ($guided -and !$SessionOnly -and !$PSBoundParameters.ContainsKey('LAN')) {
    $LAN = Read-OneSvdYesNo 'Share on a trusted LAN? Choosing No turns off existing LAN access' $false
}
if ($LAN) {
    if ($guided -and !$Subnet) {
        while ($true) {
            $network = Read-OneSvdInput 'Private subnet, e.g. 192.168.1.0/24 [auto-detect]'
            if ($network -eq 'local') {
                $LAN = $false
                break
            }
            try {
                $lanNetwork = Get-OneSvdLanSubnet -Subnet $network
                break
            } catch {
                Write-Host $_.Exception.Message
                Write-Host 'Try again or enter local to use only this PC.'
            }
        }
    } else {
        $lanNetwork = Get-OneSvdLanSubnet -Subnet $Subnet
    }
    if ($LAN) { Write-Host "Selected $lanNetwork for LAN access. Use only on a trusted network. OneSVD uses plain HTTP." }
}
if ($guided) {
    if (!$PromptToken -and !$ClearToken -and !$env:ONESVD_TOKEN -and !$env:ONESVD_TOKEN_SHA256) {
        $choices = @('Keep current setting (no sign-in on a new install)', 'Set or replace the access token at a hidden prompt')
        if (!$SessionOnly) { $choices += 'Remove the saved token and allow access without sign-in' }
        $signIn = Read-OneSvdChoice 'Access token for browsing and downloads' $choices
        $PromptToken = $signIn -eq 2
        $ClearToken = $signIn -eq 3
    }
    if (!$PSBoundParameters.ContainsKey('NoPathUpdate')) {
        $NoPathUpdate = !(Read-OneSvdYesNo 'Add the onesvd command to your user PATH for future terminals?' $true)
    }
}
if ($LAN -and !$PromptToken -and !$env:ONESVD_TOKEN -and !$env:ONESVD_TOKEN_SHA256) {
    Write-Host 'Without a token, anyone on this subnet can read files. Until you lock web changes, they can also change files or set the first password.'
}
if ($Release) {
    $id = "release-$version"
} elseif ($Binary) {
    $local = Get-Item -LiteralPath $Binary -Force
    if ($local -isnot [IO.FileInfo] -or $local.Extension -ne '.exe') { throw 'Expected an executable for -Binary.' }
    $id = 'local-' + (Get-OneSvdFileHash $local.FullName)
} else {
    $id = "$version-$sourceCommit-$sourceHash"
}
if ($guided) {
    $mode = if ($SessionOnly) { 'Current session' } else { 'Automatic Windows service' }
    $package = if ($Release) { 'GitHub release' } elseif ($Binary) { $local.FullName } else { 'Build from source' }
    $access = if ($LAN) { "This PC and $lanNetwork" } else { 'This PC only' }
    $auth = if ($PromptToken) { 'Set a token after confirmation' } elseif ($ClearToken) { 'Remove saved token' }
            elseif ($env:ONESVD_TOKEN -or $env:ONESVD_TOKEN_SHA256) { 'Use environment token' }
            else { 'Keep existing setting (off for new installations)' }
    $cli = if ($NoPathUpdate) { 'Leave user PATH unchanged' } else { 'Add to user PATH' }
    Write-Host ""
    Write-Host "  $mode | $package"
    Write-Host "  Watch folder  $vault"
    Write-Host "  HTTP access   $access on port $Port"
    Write-Host "  Sign-in       $auth"
    Write-Host "  CLI           $cli"
    if (!(Read-OneSvdYesNo 'Install or update OneSVD with these settings?' $true)) {
        Write-Host 'Setup cancelled. No changes made.'
        return
    }
}
if ($PromptToken) { $tokenHash = Read-OneSvdTokenHash }

[IO.Directory]::CreateDirectory($bin) | Out-Null
try {
    $lock = [IO.File]::Open((Join-Path $base 'install.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
} catch [IO.IOException] {
    throw 'Another installation is in progress or the install folder is unavailable.'
}
try {
    $reuse = $false
    if (!$Rebuild -and [IO.File]::Exists($exe) -and [IO.File]::Exists($receipt)) {
        $installedHash = Get-OneSvdFileHash $exe
        $reuse = [IO.File]::ReadAllText($receipt) -eq "$id $installedHash" -and
            (!$Release -or $installedHash -eq $releaseHash)
    }
    if (!$reuse) {
        $work = Join-Path $base ('build-' + [guid]::NewGuid().ToString('N'))
        [IO.Directory]::CreateDirectory($work) | Out-Null
        try {
            $stage = Join-Path $work 'onesvd.exe'
            if ($Release) {
                Write-Host "Downloading OneSVD v$version for Windows x64 from GitHub Releases..."
                $url = "https://github.com/OneSVD/onesvd/releases/download/v$version/onesvd-rust-windows-x64.exe"
                Get-OneSvdDownload $url $stage $releaseHash
            } elseif ($Binary) {
                [IO.File]::Copy($local.FullName, $stage)
                if (('local-' + (Get-OneSvdFileHash $stage)) -ne $id) { throw 'Local binary changed.' }
            } else {
                $sourceDir = Get-OneSvdSource $work
                Build-OneSvd $work $sourceDir
                [IO.File]::Copy((Join-Path $work 'target\release\onesvd-rust.exe'), $stage)
            }
            & $stage --help | Out-Null
            if ($LASTEXITCODE) { throw "Built executable failed the startup check ($LASTEXITCODE)." }
            $digest = Get-OneSvdFileHash $stage
            if ([IO.File]::Exists($exe)) { [IO.File]::Replace($stage, $exe, (Join-Path $work 'previous.exe')) }
            else { [IO.File]::Move($stage, $exe) }
            [IO.File]::WriteAllText($receipt, "$id $digest")
        } finally {
            # Only remove this invocation's unique workspace, never the vault.
            $created = Get-Item -LiteralPath $work -Force
            if ($created.Parent.FullName -eq $base -and $created.Name -match '^build-[a-f0-9]{32}$' -and
                !$created.Attributes.HasFlag([IO.FileAttributes]::ReparsePoint)) {
                Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction Continue
            }
        }
    } else {
        Write-Host 'Reusing the verified OneSVD executable.'
    }

    if (!$NoPathUpdate) {
        # Notify Explorer and preserve expandable entries such as %USERPROFILE%.
        $key = [Microsoft.Win32.Registry]::CurrentUser.CreateSubKey('Environment')
        try {
            $raw = $key.GetValue('Path', $null, 'DoNotExpandEnvironmentNames')
            $userPath = [string]$key.GetValue('Path', '')
            if (($userPath -split ';') -notcontains $bin) {
                $expand = $null -ne $raw -and $key.GetValueKind('Path') -eq 'ExpandString'
                $prefix = if ($userPath) { "$bin;" } else { $bin }
                [Environment]::SetEnvironmentVariable('Path', $prefix + $userPath, 'User')
                if ($expand) { $key.SetValue('Path', $prefix + $raw, 'ExpandString') }
            }
        } finally { $key.Dispose() }
    }
    if (($env:Path -split ';') -notcontains $bin) { $env:Path = "$bin;$env:Path" }
    $prior = $env:ONESVD_TOKEN_SHA256
    try {
        if ($PromptToken) { $env:ONESVD_TOKEN_SHA256 = $tokenHash }
        if ($SessionOnly) {
            & $exe start --port $Port -- $vault
        } else {
            $serviceOptions = @()
            if ($LAN) { $serviceOptions += @('--lan-subnet', $lanNetwork) }
            if ($ClearToken) { $serviceOptions += '--clear-token' }
            & $exe install-service --port $Port @serviceOptions -- $vault
        }
        if ($LASTEXITCODE) { throw "OneSVD could not start on port $Port. Run onesvd list or choose -Port." }
    } finally {
        if ($PromptToken) { $env:ONESVD_TOKEN_SHA256 = $prior }
    }
    if (!$SessionOnly) {
        Write-Host "OneSVD-$Port is installed as an automatic Windows service. It starts at boot before sign-in."
    }
    Write-Host 'To protect uploads and deletions, open the site and choose + > Lock web changes.'
    Write-Host 'You can close this terminal. Manage OneSVD with onesvd status, logs, stop, start or restart.'
} finally { $lock.Dispose() }
