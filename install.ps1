# OneSVD for Windows x64. The default installation builds the tagged Rust source.
[CmdletBinding(PositionalBinding = $false)]
param(
    [Alias('Vault')][ValidateNotNullOrEmpty()][string]$Dir = '.',
    [ValidateRange(1,65535)][int]$Port = 7777,
    [switch]$PromptToken,
    [switch]$SessionOnly,
    [switch]$NoPathUpdate,
    [switch]$Release,
    [switch]$Rebuild,
    [ValidateNotNullOrEmpty()][string]$Binary
)
$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$version = '0.1.4'
$sourceCommit = 'f8631c238053cab596cec8ecd57c3fb486517e08'
$releaseHash = '92e7a056ed6e098b62849d0b102d9c410cab8dec36038613ffd75001fe580fc8'
$sourceHash = 'ffb63f4a49bcf52b203b059b01fa6e98915a338b756eeeec8a2e0e690e8cf1e5'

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

function Test-OneSvdPath([string]$Location) {
    for ($path = $Location; $path; $path = [IO.Path]::GetDirectoryName($path)) {
        if ((Test-Path -LiteralPath $path) -and
            (Get-Item -LiteralPath $path -Force).LinkType -in 'Junction','SymbolicLink') {
            throw "Choose a direct path without junctions or symlinks: $path"
        }
    }
}

if (!$SessionOnly) {
    $identity = [Security.Principal.WindowsIdentity]::GetCurrent()
    $principal = [Security.Principal.WindowsPrincipal]::new($identity)
    if (!$principal.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) {
        throw 'Run PowerShell as Administrator to install the automatic OneSVD Windows service. For a per-user process only, use -SessionOnly.'
    }
    if (![Environment]::Is64BitProcess) { throw 'Run the installer in 64-bit PowerShell.' }
} elseif (Test-Path -LiteralPath "HKLM:\SYSTEM\CurrentControlSet\Services\OneSVD-$Port") {
    throw "OneSVD-$Port is already registered as a service. Choose a different -Port for -SessionOnly."
}
$folder = Get-Item -LiteralPath $Dir -Force
if ($folder -isnot [IO.DirectoryInfo]) { throw 'Use -Dir with an existing filesystem folder.' }
if ($env:LOCALAPPDATA -notmatch '^[a-zA-Z]:[\\/]') { throw 'Expected a local Windows profile.' }
$vault = $folder.FullName
$parent = if ($SessionOnly) { $env:LOCALAPPDATA } else { [Environment]::GetFolderPath('ProgramFiles') }
$base = [IO.Path]::GetFullPath((Join-Path $parent 'OneSVD'))
$vaultPrefix = $vault.TrimEnd('\') + '\'
if (!$SessionOnly) {
    foreach ($systemDir in @([Environment]::GetFolderPath('Windows'), [Environment]::GetFolderPath('ProgramFiles'), [Environment]::GetFolderPath('ProgramFilesX86'))) {
        if ($systemDir -and $vaultPrefix.StartsWith($systemDir + '\', [StringComparison]::OrdinalIgnoreCase)) {
            throw "Choose a dedicated data folder outside Windows and Program Files with -Dir. Current folder is $vault."
        }
    }
}
if (($base + '\').StartsWith($vaultPrefix, [StringComparison]::OrdinalIgnoreCase) -or
    $vaultPrefix.StartsWith($base + '\', [StringComparison]::OrdinalIgnoreCase)) {
    throw 'Use -Dir to choose a watched folder separate from the OneSVD install directory.'
}
$bin = Join-Path $base 'bin'
$exe = Join-Path $bin 'onesvd.exe'
$receipt = Join-Path $base 'install.txt'
Test-OneSvdPath $vault
Test-OneSvdPath $exe
Test-OneSvdPath $receipt
if ($Release) {
    if ($Binary -or $Rebuild) { throw 'Use -Release on its own without -Binary or -Rebuild.' }
    $id = "release-$version"
} elseif ($Binary) {
    if ($Rebuild) { throw 'Choose -Binary or -Rebuild.' }
    $local = Get-Item -LiteralPath $Binary -Force
    if ($local -isnot [IO.FileInfo] -or $local.Extension -ne '.exe') { throw 'Expected an executable for -Binary.' }
    $id = 'local-' + (Get-OneSvdFileHash $local.FullName)
} else {
    $id = "$version-$sourceCommit-$sourceHash"
}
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
                $source = Get-OneSvdSource $work
                Build-OneSvd $work $source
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
        if ($PromptToken) {
            if ($env:ONESVD_TOKEN) { throw 'Choose -PromptToken or ONESVD_TOKEN.' }
            $secret = Read-Host 'OneSVD access token' -AsSecureString
            try {
                $bytes = [Text.Encoding]::UTF8.GetBytes([Net.NetworkCredential]::new('', $secret).Password)
                if (!$bytes.Length) { throw 'The token cannot be empty.' }
                $env:ONESVD_TOKEN_SHA256 = Get-OneSvdHash $bytes
            } finally {
                if ($bytes) { [Array]::Clear($bytes, 0, $bytes.Length) }
                $secret.Dispose()
            }
        }
        if ($SessionOnly) {
            & $exe start --port $Port -- $vault
        } else {
            & $exe install-service --port $Port -- $vault
        }
        if ($LASTEXITCODE) { throw "OneSVD could not start on port $Port. Run onesvd list or choose -Port." }
    } finally {
        if ($PromptToken) { $env:ONESVD_TOKEN_SHA256 = $prior }
    }
    if (!$SessionOnly) {
        Write-Host "OneSVD-$Port is installed as an automatic Windows service. It starts at boot before sign-in."
    }
    Write-Host 'You can close this terminal. Manage OneSVD with onesvd status, logs, stop, start or restart.'
} finally { $lock.Dispose() }
