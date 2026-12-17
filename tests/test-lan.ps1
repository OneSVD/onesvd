#Requires -Version 5.1
# Run in an ordinary PowerShell window. Only function definitions are loaded,
# and every network and firewall cmdlet is replaced by a local test double.
$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
foreach ($file in 'install.ps1','src/managed/firewall.ps1') {
    $tokens = $errors = $null
    $ast = [Management.Automation.Language.Parser]::ParseFile((Join-Path $repo $file), [ref]$tokens, [ref]$errors)
    if ($errors) { throw $errors }
    foreach ($statement in $ast.EndBlock.Statements) {
        if ($statement -is [Management.Automation.Language.FunctionDefinitionAst] -and
            $statement.Name -match '^(Get-OneSvdLan(Subnet|Rule)|ConvertTo-OneSvdPrivateNetwork|(Set|Remove)-OneSvdLanFirewall)$') {
            . ([scriptblock]::Create($statement.Extent.Text))
        }
    }
}

function Assert-OneSvdError([scriptblock]$Action, [string]$Message) {
    try { & $Action }
    catch {
        if ($_.Exception.Message -notlike "*$Message*") { throw }
        return
    }
    throw "Expected error containing '$Message'."
}

function Get-NetAdapter {
    [CmdletBinding()] param([switch]$Physical)
    if (!$Physical) { throw 'Expected physical adapters only' }
    $script:adapters
}
function Get-NetRoute {
    [CmdletBinding()] param($AddressFamily, $PolicyStore)
    if ($AddressFamily -ne 'IPv4' -or $PolicyStore -ne 'ActiveStore') { throw 'Expected active IPv4 routes' }
    $script:routes
}
function Get-NetIPAddress {
    [CmdletBinding()] param($AddressFamily, $PolicyStore)
    if ($AddressFamily -ne 'IPv4' -or $PolicyStore -ne 'ActiveStore') { throw 'Expected active IPv4 addresses' }
    $script:addresses
}
$adapters = @(
    [pscustomobject]@{ InterfaceIndex=1; InterfaceType=71; Status='Up' }
    [pscustomobject]@{ InterfaceIndex=2; InterfaceType=6; Status='Up' }
    [pscustomobject]@{ InterfaceIndex=3; InterfaceType=6; Status='Disconnected' }
    [pscustomobject]@{ InterfaceIndex=4; InterfaceType=131; Status='Up' }
)
$routes = foreach ($index in 1,3,4) {
    [pscustomobject]@{ InterfaceIndex=$index; DestinationPrefix='0.0.0.0/0'; NextHop='192.168.1.1'; State='Alive' }
}
$addresses = @(
    [pscustomobject]@{ InterfaceIndex=1; IPAddress='192.168.1.45'; PrefixLength=24; AddressState='Preferred' }
    [pscustomobject]@{ InterfaceIndex=2; IPAddress='172.20.3.44'; PrefixLength=23; AddressState='Preferred' }
    [pscustomobject]@{ InterfaceIndex=3; IPAddress='10.8.2.4'; PrefixLength=24; AddressState='Preferred' }
    [pscustomobject]@{ InterfaceIndex=4; IPAddress='10.9.2.4'; PrefixLength=24; AddressState='Preferred' }
    [pscustomobject]@{ InterfaceIndex=1; IPAddress='203.0.113.12'; PrefixLength=24; AddressState='Preferred' }
    [pscustomobject]@{ InterfaceIndex=1; IPAddress='10.4.2.4'; PrefixLength=24; AddressState='Deprecated' }
    [pscustomobject]@{ InterfaceIndex=1; IPAddress='10.2.2.4'; PrefixLength=24; AddressState='Preferred'; SkipAsSource=$true }
    [pscustomobject]@{ InterfaceIndex=1; IPAddress='10.4.0.0'; PrefixLength=24; AddressState='Preferred' }
    [pscustomobject]@{ InterfaceIndex=1; IPAddress='10.5.0.255'; PrefixLength=24; AddressState='Preferred' }
)
if ((Get-OneSvdLanSubnet) -ne '192.168.1.0/24') { throw 'Incorrect routed subnet' }
if ((Get-OneSvdLanSubnet -Subnet '172.20.3.44/23') -ne '172.20.2.0/23') { throw 'Incorrect explicit subnet' }
if ((ConvertTo-OneSvdPrivateNetwork '10.255.0.21/8') -ne '10.0.0.0/8' -or
    (ConvertTo-OneSvdPrivateNetwork '172.31.1.21/12') -ne '172.16.0.0/12' -or
    (ConvertTo-OneSvdPrivateNetwork '192.168.1.21/30') -ne '192.168.1.20/30') { throw 'Incorrect prefix conversion' }
foreach ($bad in '192.168.0.0/15','172.16.0.0/11','10.0.0.0/7','10.0.0.0/31','10.999.0.0/24','192.168.001.0/24','0.0.0.0/0','::1/24','Any') {
    Assert-OneSvdError { Get-OneSvdLanSubnet -Subnet $bad } 'RFC 1918'
}
foreach ($mismatch in '192.168.1.128/25','192.168.0.0/23','10.8.2.0/24','10.9.2.0/24') {
    Assert-OneSvdError { Get-OneSvdLanSubnet -Subnet $mismatch } 'No active physical'
}
$addresses += [pscustomobject]@{ InterfaceIndex=2; IPAddress='192.168.1.2'; PrefixLength=24; AddressState='Preferred' }
Assert-OneSvdError { Get-OneSvdLanSubnet } 'Multiple active addresses'
Assert-OneSvdError { Get-OneSvdLanSubnet -Subnet '192.168.1.0/24' } 'Multiple active addresses'
$routes += [pscustomobject]@{ InterfaceIndex=2; DestinationPrefix='0.0.0.0/0'; NextHop='172.20.2.1'; State='Alive' }
Assert-OneSvdError { Get-OneSvdLanSubnet } 'Multiple active LANs'
$routes = @()
Assert-OneSvdError { Get-OneSvdLanSubnet } 'No routed private'

$image = 'C:\Program Files\OneSVD\services\7777\onesvd.exe'
$ruleState = $null
$operations = @()
function Get-NetFirewallRule {
    [CmdletBinding()] param($PolicyStore, $Name)
    if ($PolicyStore -ne 'PersistentStore' -or $Name -ne 'OneSVD-LAN-7777') { throw 'Unexpected rule query' }
    if (!$script:ruleState) {
        $PSCmdlet.ThrowTerminatingError([Management.Automation.ErrorRecord]::new(
            [Exception]::new('Missing rule'), 'CmdletizationQuery_NotFound_InstanceID', 'ObjectNotFound', $Name))
    }
    $script:ruleState
}
function Get-NetFirewallApplicationFilter {
    [CmdletBinding()] param($AssociatedNetFirewallRule)
    if ($AssociatedNetFirewallRule -ne $script:ruleState) { throw 'Wrong application filter' }
    [pscustomobject]@{ Program=$script:ruleState.Program }
}
function New-NetFirewallRule {
    [CmdletBinding()] param($Name,$Group,$DisplayName,$PolicyStore,$Program,$Protocol,$LocalPort,
        $Direction,$Action,$LocalAddress,$RemoteAddress,$Enabled,$Profile,$EdgeTraversalPolicy)
    if ($script:ruleState -or $PolicyStore -ne 'PersistentStore' -or $Name -ne 'OneSVD-LAN-7777' -or
        $Group -ne 'OneSVD' -or $DisplayName -ne 'OneSVD LAN (TCP 7777)') { throw 'Incorrect rule identity' }
    $script:ruleState = [pscustomobject]@{ Name=$Name; Group=$Group; DisplayName=$DisplayName; Program=$Program }
    $script:operations += 'new'
    $script:scope = $PSBoundParameters
}
function Set-NetFirewallRule {
    [CmdletBinding()] param($InputObject,$Program,$Protocol,$LocalPort,$Direction,$Action,
        $LocalAddress,$RemoteAddress,$Enabled,$Profile,$EdgeTraversalPolicy)
    if ($InputObject -ne $script:ruleState) { throw 'Wrong rule update' }
    $script:operations += 'set'
    $script:scope = $PSBoundParameters
}
function Remove-NetFirewallRule {
    [CmdletBinding(SupportsShouldProcess)] param($InputObject)
    if ($InputObject -ne $script:ruleState) { throw 'Wrong rule removal' }
    $script:operations += 'remove'
    $script:ruleState = $null
}
foreach ($network in '192.168.1.0/24','192.168.1.0/24','172.20.2.0/23') {
    Set-OneSvdLanFirewall -Port 7777 -Subnet $network -Image $image
    if ($scope.Program -ne $image -or $scope.Protocol -ne 'TCP' -or $scope.LocalPort -ne 7777 -or
        $scope.LocalAddress -ne $network -or $scope.RemoteAddress -ne $network -or
        $scope.Profile -ne 'Any' -or $scope.Direction -ne 'Inbound' -or $scope.Enabled -ne 'True' -or
        $scope.EdgeTraversalPolicy -ne 'Block' -or $scope.Action -ne 'Allow') { throw 'Incorrect firewall scope' }
}
Assert-OneSvdError { Set-OneSvdLanFirewall 7777 'Any' $image } 'IPv4'
Assert-OneSvdError { Remove-OneSvdLanFirewall 7777 'Any' } 'absolute executable'
foreach ($property in 'Group','DisplayName','Name','Program') {
    $previous = $ruleState.$property
    $ruleState.$property = 'Different rule'
    Assert-OneSvdError { Set-OneSvdLanFirewall 7777 '192.168.1.0/24' $image } 'different rule'
    Assert-OneSvdError { Remove-OneSvdLanFirewall 7777 $image } 'different rule'
    $ruleState.$property = $previous
}
Remove-OneSvdLanFirewall 7777 $image
Remove-OneSvdLanFirewall 7777 $image
if ($ruleState -or ($operations -join ',') -ne 'new,set,set,remove') { throw 'Unexpected rule operations' }
Write-Host 'Passed LAN subnet and firewall tests with simulated Windows network and firewall providers.'
