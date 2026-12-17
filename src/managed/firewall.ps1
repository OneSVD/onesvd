# Embedded by the service manager. The Rust caller validates the private CIDR.
function Get-OneSvdLanRule([int]$Port, [string]$Image) {
    if ($Port -lt 1 -or $Port -gt 65535 -or $Image -notmatch '^[A-Za-z]:\\[^*?"<>|%:]+\.exe\z' -or
        [IO.Path]::GetFullPath($Image) -ne $Image) {
        throw 'Expected a valid OneSVD service port and absolute executable path.'
    }
    $name = "OneSVD-LAN-$Port"
    try {
        $rules = @(Get-NetFirewallRule -PolicyStore PersistentStore -Name $name -ErrorAction Stop)
    } catch {
        # An exact-name query reports a missing rule as an error. Never treat
        # access denied or a provider failure as an empty result.
        if ($_.FullyQualifiedErrorId -like 'CmdletizationQuery_NotFound*') { return }
        throw
    }
    if (!$rules.Count) { return }
    $rule = $rules[0]
    if ($rules.Count -ne 1 -or $rule.Name -ne $name -or $rule.Group -ne 'OneSVD' -or
        $rule.DisplayName -ne "OneSVD LAN (TCP $Port)" -or
        (Get-NetFirewallApplicationFilter -AssociatedNetFirewallRule $rule -ErrorAction Stop).Program -ne $Image) {
        throw "A different rule uses $name. Inspect it in Windows Defender Firewall before retrying."
    }
    return $rule
}

function Set-OneSvdLanFirewall([int]$Port, [string]$Subnet, [string]$Image) {
    if ($Subnet -notmatch '^[0-9]{1,3}(?:\.[0-9]{1,3}){3}/(?:[89]|[12][0-9]|30)\z') {
        throw 'Expected the selected private IPv4 LAN network and prefix.'
    }
    try {
        $rule = Get-OneSvdLanRule $Port $Image
        # Home Wi-Fi can have the Public profile. Limit both endpoints to
        # this single network and only allow the dedicated service image.
        $scope = @{
            Direction = 'Inbound'; Action = 'Allow'; Enabled = 'True'; Profile = 'Any'
            Program = $Image; Protocol = 'TCP'; LocalPort = "$Port"; EdgeTraversalPolicy = 'Block'
            LocalAddress = $Subnet; RemoteAddress = $Subnet; ErrorAction = 'Stop'
        }
        if ($rule) {
            Set-NetFirewallRule -InputObject $rule @scope | Out-Null
        } else {
            New-NetFirewallRule -PolicyStore PersistentStore -Name "OneSVD-LAN-$Port" -Group 'OneSVD' -DisplayName "OneSVD LAN (TCP $Port)" @scope | Out-Null
        }
        Write-Host "Windows Firewall allows OneSVD TCP port $Port on $Subnet only."
    } catch {
        throw "Could not configure OneSVD-LAN-$Port. Check administrator access and Windows Firewall policy. $($_.Exception.Message)"
    }
}

function Remove-OneSvdLanFirewall([int]$Port, [string]$Image) {
    try {
        $rule = Get-OneSvdLanRule $Port $Image
        if ($rule) {
            Remove-NetFirewallRule -InputObject $rule -Confirm:$false -ErrorAction Stop
            Write-Host "Removed the OneSVD LAN firewall rule for TCP port $Port."
        }
    } catch {
        throw "Could not remove OneSVD-LAN-$Port. Check administrator access and Windows Firewall policy. $($_.Exception.Message)"
    }
}
