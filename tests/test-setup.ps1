#Requires -Version 5.1
# Test the actual installer prompts and option parsing in memory. The executable
# script block ends before the first install directory, lock or download.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$installer = [IO.File]::ReadAllText((Join-Path $repo 'install.ps1'))
$boundary = $installer.IndexOf('[IO.Directory]::CreateDirectory($bin)', [StringComparison]::Ordinal)
if ($boundary -lt 1) { throw 'Installer preflight boundary changed. Review the test harness.' }
$preflight = $installer.Substring(0, $boundary)

# Keep real wizard logic and validation. Remove machine-specific helpers and
# build functions, then use the test doubles defined below.
$tokens = $errors = $null
$ast = [Management.Automation.Language.Parser]::ParseInput($preflight, [ref]$tokens, [ref]$errors)
if ($errors) { throw $errors }
foreach ($statement in $ast.EndBlock.Statements) {
    if ($statement -is [Management.Automation.Language.FunctionDefinitionAst] -and
        $statement.Name -in 'Test-OneSvdAdministrator','Test-OneSvdPath','Get-OneSvdLanSubnet',
            'Get-OneSvdDownload','Get-OneSvdSource','Build-OneSvd') {
        $preflight = $preflight.Replace($statement.Extent.Text, '')
    }
}
# Ignore the caller's token settings without modifying the process environment.
$preflight = $preflight.Replace('$env:ONESVD_TOKEN_SHA256', '$setupDigest').Replace('$env:ONESVD_TOKEN', '$setupToken')
$optionsOnly = [scriptblock]::Create($preflight + @'

[pscustomobject]@{
    Mode = if ($SessionOnly) { 'Session' } else { 'Service' }
    Package = if ($id -like 'release-*') { 'Release' } elseif ($id -like 'local-*') { 'Binary' } else { 'Source' }
    Folder = $vault
    Port = $Port
    Network = if ($LAN) { $lanNetwork } else { '' }
    Token = if ($PromptToken) { 'Prompt' } elseif ($ClearToken) { 'Clear' } else { 'Keep' }
    HasDigest = $PromptToken -and $tokenHash -cmatch '^[a-f0-9]{64}$'
    UpdatePath = !$NoPathUpdate
}
'@)

function Test-OneSvdAdministrator { return $true }
function Test-OneSvdPath([string]$Location) {}
function Get-OneSvdLanSubnet([string]$Subnet) {
    if (!$Subnet) { return '192.168.1.0/24' }
    $network = ConvertTo-OneSvdPrivateNetwork $Subnet
    if (!$network) { throw 'Invalid private subnet.' }
    return $network
}
function Test-Path {
    [CmdletBinding()] param([string]$LiteralPath, [string]$Path, [string]$PathType)
    if ($LiteralPath -like 'HKLM:*') { return $false }
    Microsoft.PowerShell.Management\Test-Path @PSBoundParameters
}
function Invoke-WebRequest { throw 'Unexpected download during preflight.' }
function Start-Process { throw 'Unexpected process launch during preflight.' }
function Read-Host([string]$Prompt, [switch]$AsSecureString) {
    if ($AsSecureString) {
        if ($setupAnswers.Count) { throw 'Token requested before confirmation.' }
        $setupPrompts.Secrets++
        $secret = [Security.SecureString]::new()
        foreach ($character in $testSecret.ToCharArray()) { $secret.AppendChar($character) }
        return $secret
    }
    if (!$setupAnswers.Count) { throw "Unexpected prompt in '$caseName': $Prompt" }
    return $setupAnswers.Dequeue()
}

function Assert-OneSvdSetup {
    param(
        [string]$CaseName,
        [hashtable]$Options = @{},
        [string[]]$Answers = @(),
        [hashtable]$Expect = @{},
        [switch]$Cancelled,
        [string]$Failure,
        [string]$SetupToken,
        [string]$SetupDigest,
        [string]$TestSecret = 'mock input only'
    )
    $setupPrompts = @{ Secrets=0 }
    $setupAnswers = [Collections.Generic.Queue[string]]::new()
    foreach ($answer in $Answers) { $setupAnswers.Enqueue($answer) }
    try {
        $result = @(& $optionsOnly @Options 6>$null)
    } catch {
        if (!$Failure -or $_.Exception.Message -like 'Unexpected prompt*' -or $_.Exception.Message -notlike "*$Failure*") {
            throw "Setup case '$CaseName' failed: $($_.Exception.Message)"
        }
        return
    }
    if ($Failure) { throw "Expected '$Failure' in '$CaseName'." }
    if ($setupAnswers.Count) { throw "Unused answers in '$CaseName': $($setupAnswers.Count)" }
    if ($Cancelled) {
        if ($result.Count -or $setupPrompts.Secrets) { throw "Cancellation reached the token or install step in '$CaseName'." }
        return
    }
    if ($result.Count -ne 1) { throw "Expected exactly one option snapshot in '$CaseName'." }
    $expected = @{
        Mode = 'Service'; Package = 'Source'; Folder = $PSScriptRoot; Port = 7777
        Network = ''; Token = 'Keep'; UpdatePath = $true
    }
    foreach ($key in $Expect.Keys) { $expected[$key] = $Expect[$key] }
    $expected.HasDigest = $expected.Token -eq 'Prompt'
    if ($setupPrompts.Secrets -ne [int]$expected.HasDigest) { throw "Unexpected secure prompt count in '$CaseName'." }
    foreach ($key in $expected.Keys) {
        $actual = $result[0].$key
        if ($actual -ne $expected[$key]) {
            throw "Setup case '$CaseName' expected $key '$($expected[$key])', got '$actual'."
        }
    }
}

Push-Location -LiteralPath $PSScriptRoot
try {
    $defaults = @('','','','','','','','')
    $folder = Join-Path $repo 'docs'
    Assert-OneSvdSetup 'bare command defaults' -Answers $defaults -Expect @{ Package='Release' }
    Assert-OneSvdSetup 'session skips LAN and rejects token clearing' -Answers '2','2',$folder,'7888','3','2','n','y' -Expect @{
        Mode='Session'; Folder=$folder; Port=7888; Token='Prompt'; UpdatePath=$false
    }
    Assert-OneSvdSetup 'LAN auto selection' -Answers '1','1','','','y','','1','y','y' -Expect @{
        Package='Release'; Network='192.168.1.0/24'
    }
    Assert-OneSvdSetup 'LAN explicit selection' -Answers '1','2','','7788','y','10.1.2.0/24','3','n','y' -Expect @{
        Network='10.1.2.0/24'; Port=7788; Token='Clear'; UpdatePath=$false
    }
    Assert-OneSvdSetup 'switch to local after invalid subnet' -Answers '1','2','','','y','invalid','local','1','y','y'
    Assert-OneSvdSetup 'retry drive root with quoted folder' -Answers @(
        '1','2',[IO.Path]::GetPathRoot($folder),('"'+$folder+'"'),'','n','1','y','y'
    ) -Expect @{ Folder=$folder }
    Assert-OneSvdSetup 'cancel at confirmation' -Answers '','','','','','','','n' -Cancelled
    Assert-OneSvdSetup 'cancel before token prompt' -Answers '','','','','','2','','no' -Cancelled
    Assert-OneSvdSetup 'retry invalid answers' -Answers @(
        '9','1','9','2','..\install.ps1',$folder,'0','65536','bad','8787','bad','y',
        '203.0.113.0/24','10.4.0.0/16','9','1','bad','n','bad','y'
    ) -Expect @{ Folder=$folder; Port=8787; Network='10.4.0.0/16'; UpdatePath=$false }

    Assert-OneSvdSetup 'interactive session presets' -Options @{
        Interactive=$true; SessionOnly=$true; Release=$true; Dir=$folder; Port=7999; NoPathUpdate=$true
    } -Answers '2','y' -Expect @{
        Mode='Session'; Package='Release'; Folder=$folder; Port=7999; Token='Prompt'; UpdatePath=$false
    }
    Assert-OneSvdSetup 'interactive LAN asks only missing options' -Options @{
        Interactive=$true; Source=$true; LAN=$true; PromptToken=$true
    } -Answers '','','','y','y' -Expect @{ Network='192.168.1.0/24'; Token='Prompt' }
    Assert-OneSvdSetup 'interactive clear implies service' -Options @{
        Interactive=$true; ClearToken=$true; Rebuild=$true; Vault=$folder; Port=8077
    } -Answers 'n','yes','y' -Expect @{ Token='Clear'; Folder=$folder; Port=8077 }
    Assert-OneSvdSetup 'interactive all preset' -Options @{
        Interactive=$true; LAN=$true; Subnet='10.2.3.0/24'; ClearToken=$true
        Dir=$folder; Port=8888; NoPathUpdate=$true; Release=$true
    } -Answers 'y' -Expect @{
        Network='10.2.3.0/24'; Token='Clear'; Folder=$folder; Port=8888; UpdatePath=$false; Package='Release'
    }
    Assert-OneSvdSetup 'environment token skips menu' -SetupToken 'test-only' -Answers '','','','','','','' -Expect @{ Package='Release' }

    # An empty answer queue also asserts that scripted installs never prompt.
    Assert-OneSvdSetup 'noninteractive source default' -Options @{ NonInteractive=$true }
    Assert-OneSvdSetup 'explicit source' -Options @{ Source=$true }
    Assert-OneSvdSetup 'source rebuild' -Options @{ Source=$true; Rebuild=$true }
    Assert-OneSvdSetup 'explicit release' -Options @{ Release=$true } -Expect @{ Package='Release' }
    Assert-OneSvdSetup 'explicit binary' -Options @{ Binary=$env:ComSpec } -Expect @{ Package='Binary' }
    Assert-OneSvdSetup 'only secure prompt' -Options @{ PromptToken=$true } -Expect @{ Token='Prompt' }
    Assert-OneSvdSetup 'empty token' -Options @{ PromptToken=$true } -TestSecret '' -Failure 'empty'
    Assert-OneSvdSetup 'directory flag implies scripted source' -Options @{ Dir=$folder } -Expect @{ Folder=$folder }
    Assert-OneSvdSetup 'session only' -Options @{ SessionOnly=$true } -Expect @{ Mode='Session' }
    Assert-OneSvdSetup 'scripted LAN' -Options @{ LAN=$true; ClearToken=$true } -Expect @{ Network='192.168.1.0/24'; Token='Clear' }
    Assert-OneSvdSetup 'package conflict' -Options @{ Source=$true; Release=$true } -Failure 'Source'
    Assert-OneSvdSetup 'source and binary' -Options @{ Source=$true; Binary=$env:ComSpec } -Failure 'Source'
    Assert-OneSvdSetup 'release and rebuild' -Options @{ Release=$true; Rebuild=$true } -Failure 'Release'
    Assert-OneSvdSetup 'subnet without LAN' -Options @{ Subnet='10.1.2.0/24' } -Failure 'Subnet'
    Assert-OneSvdSetup 'prompt mode conflict' -Options @{ Interactive=$true; NonInteractive=$true } -Failure 'Interactive'
    Assert-OneSvdSetup 'unexpected secret prompt' -Options @{ NonInteractive=$true; PromptToken=$true } -Failure 'PromptToken'
    Assert-OneSvdSetup 'session LAN' -Options @{ SessionOnly=$true; LAN=$true } -Failure 'SessionOnly'
    Assert-OneSvdSetup 'session clear' -Options @{ SessionOnly=$true; ClearToken=$true } -Failure 'ClearToken'
    Assert-OneSvdSetup 'clear and prompt' -Options @{ ClearToken=$true; PromptToken=$true } -Failure 'ClearToken'
    Assert-OneSvdSetup 'clear and environment digest' -Options @{ ClearToken=$true } -SetupDigest ('0' * 64) -Failure 'ClearToken'
} finally {
    Pop-Location
}
Write-Output 'Passed offline Windows installer prompts, retries, cancellation, presets and scripted options.'
