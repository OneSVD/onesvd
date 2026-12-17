# Install the standalone Rust executable for this user and serve in this terminal.
[CmdletBinding(PositionalBinding = $false)]
param(
    [Alias('Vault')][ValidateNotNullOrEmpty()][string]$Dir = '.',
    [ValidateRange(1, 65535)][int]$Port = 7777,
    [ValidateNotNullOrEmpty()][string]$Binary
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$url = 'https://github.com/OneSVD/onesvd/releases/download/v0.1.0/onesvd-rust-windows-x64.exe'
$digest = '8c75c464a1769ecbb9d35250716c8461949587d5375e1cfc8f33683d16cbeee5'

# Windows PowerShell 5.1 can run without the module providing Get-FileHash.
function Get-OneSvdDigest([string]$Path) {
    $stream = [IO.File]::OpenRead($Path)
    try {
        $hash = [Security.Cryptography.SHA256]::Create()
        try { return [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-', '').ToLowerInvariant() }
        finally { $hash.Dispose() }
    } finally { $stream.Dispose() }
}

$folder = Get-Item -LiteralPath $Dir -Force
if ($folder -isnot [IO.DirectoryInfo]) { throw 'Use -Dir with an existing filesystem folder.' }
if ($env:LOCALAPPDATA -notmatch '^[a-zA-Z]:[\\/]') { throw 'Expected a local Windows profile.' }
$vault = $folder.FullName
$base = [IO.Path]::GetFullPath((Join-Path $env:LOCALAPPDATA 'OneSVD\quickstart'))
$vaultPrefix = $vault.TrimEnd('\') + '\'
if (($base + '\').StartsWith($vaultPrefix, [StringComparison]::OrdinalIgnoreCase) -or
    $vaultPrefix.StartsWith($base + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Use -Dir to choose a watched folder separate from the OneSVD install directory.'
}

# Only an explicitly invoked script file can use its own bundled executable.
# Downloaded scriptblocks must never discover executables in the caller's folder.
if (!$Binary -and $MyInvocation.MyCommand -is [Management.Automation.ExternalScriptInfo]) {
    $bundled = Join-Path $PSScriptRoot 'bin\onesvd-rust.exe'
    if (Test-Path -LiteralPath $bundled -PathType Leaf) { $Binary = $bundled }
}
if ($Binary) {
    $source = Get-Item -LiteralPath $Binary -Force
    if ($source -isnot [IO.FileInfo] -or $source.Extension -ne '.exe') { throw 'Expected an executable for -Binary.' }
    $digest = Get-OneSvdDigest $source.FullName
}
$install = Join-Path $base $digest
$exe = Join-Path $install 'onesvd-rust.exe'
foreach ($location in $vault, $install) {
    for ($path = $location; $path; $path = [IO.Path]::GetDirectoryName($path)) {
        # Cloud placeholders can be reparse points without redirecting the folder.
        if ((Test-Path -LiteralPath $path) -and
            (Get-Item -LiteralPath $path -Force).LinkType -in 'Junction','SymbolicLink') {
            throw "Choose a direct path without junctions or symlinks: $path"
        }
    }
}

# A closed terminal releases the OS lock. An old file alone never blocks startup.
[IO.Directory]::CreateDirectory($base) | Out-Null
$sha = [Security.Cryptography.SHA256]::Create()
try {
    $key = [Text.Encoding]::UTF8.GetBytes($vault.TrimEnd('\').ToUpperInvariant())
    $id = [BitConverter]::ToString($sha.ComputeHash($key)).Replace('-', '')
} finally { $sha.Dispose() }
$address = "http://127.0.0.1:$Port/"
try {
    $lock = [IO.File]::Open((Join-Path $base "$id-$Port.lock"), 'OpenOrCreate', 'ReadWrite', 'None')
} catch [IO.IOException] {
    if (($_.Exception.HResult -band 0xffff) -ne 32) { throw }
    for ($attempt = 0; $attempt -lt 20; $attempt++) {
        $request = [Net.HttpWebRequest]::Create($address + 'health')
        $request.Proxy = $null
        $request.AllowAutoRedirect = $false
        $request.Timeout = $request.ReadWriteTimeout = 500
        try {
            $response = $request.GetResponse()
            try {
                $reader = [IO.StreamReader]::new($response.GetResponseStream())
                if (($reader.ReadToEnd() | ConvertFrom-Json).ok -eq $true) {
                    Write-Output "OneSVD already running at $address for $vault"
                    return
                }
            } finally { $response.Dispose() }
        } catch [Net.WebException] { }
        Start-Sleep -Milliseconds 250
    }
    throw "OneSVD is starting or unavailable at $address"
}

try {
    [IO.Directory]::CreateDirectory($install) | Out-Null
    if (![IO.File]::Exists($exe)) {
        $stage = Join-Path $install ([IO.Path]::GetRandomFileName())
        try {
            if ($Binary) { [IO.File]::Copy($source.FullName, $stage) }
            else { Invoke-WebRequest -UseBasicParsing -Uri $url -OutFile $stage }
            if ((Get-OneSvdDigest $stage) -ne $digest) {
                throw 'OneSVD download failed SHA-256 verification.'
            }
            # A simultaneous install for another port can win the rename.
            try { [IO.File]::Move($stage, $exe) }
            catch [IO.IOException] { if (![IO.File]::Exists($exe)) { throw } }
        } finally {
            if ([IO.File]::Exists($stage)) { Remove-Item -LiteralPath $stage -Force }
        }
    }
    $installed = Get-Item -LiteralPath $exe -Force
    if ($installed -isnot [IO.FileInfo] -or $installed.LinkType -eq 'SymbolicLink') {
        throw "Expected a regular executable without symlinks: $exe"
    }
    if ((Get-OneSvdDigest $exe) -ne $digest) {
        throw "The installed executable failed SHA-256 verification: $exe"
    }
    & $exe serve --port $Port -- $vault
    if ($LASTEXITCODE -ne 0) { throw "OneSVD failed to serve $vault at $address. Check the error above or use -Port." }
} finally { $lock.Dispose() }
