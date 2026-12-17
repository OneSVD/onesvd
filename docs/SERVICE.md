# Running OneSVD in the background

The [Windows setup wizard](../README.md#windows-x64) defaults to an automatic Windows service. On Linux, use the [systemd instructions](#linux-with-systemd) for automatic startup.

## Windows

### Install and verify

Use **Run as administrator** with 64-bit PowerShell under the account that owns the instance. Choose an existing local folder available before sign-in, outside Windows and Program Files. Avoid mapped drives, cloud placeholders, junctions, symbolic links and encrypted files that need your user profile. Check `Get-Location` or specify the folder explicitly with `-Dir 'D:\My files'`.

Run the [Windows setup command](../README.md#windows-x64) without options to open the wizard. Accept the defaults to install the verified release EXE, register and start `OneSVD-7777` for the current folder and add `onesvd` to your user PATH. The service listens only on `127.0.0.1` and uses four file readers. Review the [access settings](#access-tokens-and-web-changes) before enabling [LAN access](#lan-access-and-windows-firewall).

To skip the wizard, append `-Release` or `-Source`. Providing other [setup options](GUIDE.md#setup-options) also skips the wizard and selects source unless you specify `-Release` or `-Binary`. For example, `-Release -Port 7778` installs the EXE on another port. Add `-Interactive` to answer the remaining questions. Use `-SessionOnly` in a regular PowerShell window for a [per-user process](GUIDE.md#run-only-during-your-windows-session) that ends at sign-out.

Close the installer shell. As the same user in an ordinary PowerShell window, check the running instance and Windows startup setting.

```powershell
onesvd list
onesvd status --port 7777
onesvd logs --port 7777
Get-Service -Name OneSVD-7777 | Select-Object Name,Status,StartType
```

Expect `Running` and `Automatic`. Open [the explorer](http://127.0.0.1:7777/) and check **Watched folder** in **Integrity & hash history**. Windows starts the service before sign-in on subsequent boots. The account that installed it can run `onesvd stop --port 7777`, `onesvd start --port 7777` and `onesvd restart --port 7777` without elevation. Stopping the service leaves automatic startup enabled.

### Access tokens and web changes

A fresh Windows service allows browsing and downloads without sign-in unless you supply an access token. Upgrading the same folder and port keeps any saved token. Choose the sign-in setting in the wizard or append these options to `-Release` or `-Source`.

| Goal | Local service | LAN service |
| --- | --- | --- |
| Keep the current sign-in setting | No extra options | `-LAN` |
| Set or replace the token at a hidden prompt | `-PromptToken` | `-LAN -PromptToken` |
| Remove the saved token and allow browsing without sign-in | `-ClearToken` | `-LAN -ClearToken` |

For example, `-Release -LAN -ClearToken` keeps LAN access enabled and removes sign-in on both addresses. `-ClearToken` is service-only and cannot be combined with `-PromptToken`, `-SessionOnly`, `ONESVD_TOKEN` or `ONESVD_TOKEN_SHA256`. Leave both token environment variables unset when relying on the saved setting.

The [web changes password](GUIDE.md#lock-web-changes) is independent of the access token. Clearing the token leaves the password intact. Until you set that password, anyone who can open the explorer can change files or set the first password. For the safest setup, start the service locally, open **+ → Lock web changes** on the host, set the password, then rerun the wizard and enable LAN access.

### LAN access and Windows Firewall

With [LAN access](GUIDE.md#use-a-trusted-lan), the service keeps its loopback listener and adds a second listener on the selected IPv4 address and the same port. Both share the same sign-in setting. `-SessionOnly` does not support `-LAN`. Foreground LAN servers and the legacy Task Scheduler scripts still require a token for LAN access.

The installer looks for one private IPv4 subnet on a connected physical Ethernet or Wi-Fi adapter with a default route. The entire subnet must lie within `10.0.0.0/8`, `172.16.0.0/12` or `192.168.0.0/16`. If there are several networks or the intended adapter has no default route, add `-Subnet '192.168.1.0/24'` to `-LAN`. Use the exact network and prefix of the active adapter. Only one eligible address may match.

The service saves the subnet and checks for a matching address every five seconds. If Windows starts before Wi-Fi connects, the local explorer stays available while LAN access waits. A DHCP address change within the same subnet updates the LAN listener automatically. Run `onesvd status --port 7777` for the current URL. If it reports **LAN waiting**, check the connection and `onesvd logs --port 7777`. To switch to a different subnet, rerun the installer on the new network.

The installer manages an inbound Windows Firewall rule named `OneSVD-LAN-<port>`. It allows TCP only for that port's service executable and limits both local and remote addresses to the chosen subnet. The rule applies to **all Windows profiles, including Public**. Different networks can use the same subnet. Because HTTP carries credentials and files unencrypted, switch to local access before taking the PC onto an untrusted network.

To inspect the rule for port 7777 in PowerShell, run the following commands.

```powershell
$rule = Get-NetFirewallRule -Name 'OneSVD-LAN-7777' -PolicyStore PersistentStore -ErrorAction Stop
$rule | Select-Object Enabled,Direction,Action,Profile
$rule | Get-NetFirewallApplicationFilter | Select-Object Program
$rule | Get-NetFirewallPortFilter | Select-Object Protocol,LocalPort
$rule | Get-NetFirewallAddressFilter | Select-Object LocalAddress,RemoteAddress
```

To switch back to local access, choose local access in the wizard or rerun the installer for the same folder and port without `-LAN` or `-Subnet`. This removes the service's firewall rule and retains any saved access token unless you explicitly clear it.

### Account and files

Each port has its own virtual account, for example `NT SERVICE\OneSVD-7777`. Installation grants it permission to modify the watched folder, the adjacent upload and recycle directories, and its own data folder. The service runs independently of an interactive Windows sign-in. No Windows password is required for the service account.

| Location under `%ProgramFiles%\OneSVD` | Contents |
| --- | --- |
| `bin\onesvd.exe` | Shared management CLI |
| `services\<port>\onesvd.exe` | Server executable for this port |
| `services\<port>\service.json` | Owner, watched folder, optional LAN subnet, token and lock digests, and limits |
| `services\<port>\data` | `service.log`, hash cache and integrity history |

Keep `service.json` private. To adjust [storage and verification defaults](GUIDE.md#storage-and-cleanup), set the environment variables before rerunning the installer. The service keeps its cache in `data\cache`.

### Migrate, upgrade or remove

Wait for transfers to finish before making changes. Use an elevated 64-bit PowerShell window under the original account.

- **Migrate a per-user instance.** Choose an automatic service for the same folder and port in the wizard. Installation stops a matching session process, reuses its configured access digests and copies available hash and history databases when the destination has none. Busy databases may be skipped. Remove any older scheduled task for that vault first so it cannot start a competing server at boot.
- **Upgrade.** Rerun setup for each folder and port. To keep network access, select LAN again or include `-LAN` and any explicit `-Subnet`. An unchanged running service keeps its process. A changed build or configuration restarts the affected service. Updating the shared CLI alone leaves the other services on their existing builds.
- **Remove.** Run `onesvd remove-service --port 7777` to stop and unregister this service, remove its LAN firewall rule and revoke its grants on the vault and adjacent files. This retains the vault, program files, settings, logs, cache and history. You can then install the same port for a different folder. Set its access token separately.

## Optional Windows scheduled tasks

The legacy Task Scheduler scripts below are a separate option for a tray companion or a LAN listener. They use their own executable, settings and management commands. Never run a scheduled task and a service against the same vault or port. Before switching to the service, unregister the tasks with `.\scripts\Manage-OneSVD.ps1 -Action Remove` under their registering account. Before switching to the tasks, remove the service for that port.

For these scripts, build with `cargo build --release --locked` and run the commands from the repository root. Choose an existing local vault. Replace the example LAN address and subnet with your own or omit both for loopback only. Use a trusted network because HTTP is unencrypted. The scripts leave firewall settings unchanged.

Run PowerShell as the vault owner. Choose one mode.

* **Boot** starts a limited server task before sign-in and an interactive tray companion at sign-in. Registration requires an [elevated shell under that same account](https://learn.microsoft.com/en-us/windows/win32/taskschd/boottrigger). The [S4U task](https://learn.microsoft.com/en-us/windows/win32/api/taskschd/ne-taskschd-task_logon_type) stores no Windows password. Avoid EFS files, mapped drives, network shares and cloud placeholders. Local policy must permit batch logon for this account.
* **Logon** starts the server and tray together when the owner signs in. They exit on sign-out. Use this mode from a normal shell where Task Scheduler permits it.

```powershell
.\scripts\Install-OneSVD.ps1 -Mode Boot -Vault "$HOME\OneSVD-Vault" `
    -BindAddress 192.168.1.10 -Allow '192.168.1.0/24' -Port 7777 -PromptToken
.\scripts\Manage-OneSVD.ps1 -Action Start
.\scripts\Manage-OneSVD.ps1 -Action Status
```

Use `-Mode Logon` in the same command for sign-in startup. The installer accepts `-Binary PATH`, `-Jobs N`, `-WhatIf` and `-StartNow`. Registration alone schedules the next trigger. A separate Start or `-StartNow` runs the tasks immediately.

The tasks are named `OneSVD-<SID>-Server` and, in Boot mode, `OneSVD-<SID>-Tray`. Their executable and configuration live under `%LOCALAPPDATA%\OneSVD\service`, restricted to the owner and SYSTEM. Each task allows one instance, has no execution time limit and requests up to 999 restarts at one-minute intervals after failures. This also covers an unavailable LAN address during startup. Check Task Scheduler's last result if the server stays offline.

Left-click the tray icon to open OneSVD. Right-click for the vault folder, a local health check and the integrity report. **Quit tray only** leaves the boot server running. **Stop OneSVD** in Logon mode requests confirmation and exits the combined process. A deliberate exit does not trigger crash recovery. The same executable supports `serve --tray` for interactive use and `tray --host IP --port PORT -- VAULT` for a separate desktop companion.

Use `Manage-OneSVD.ps1 -Action Stop`, `Restart` or `Remove` under the registering account. Wait for transfers to finish first. Removal stops and unregisters the named tasks, retaining the executable, configuration, cache and vault. To switch modes or upgrade, remove the tasks and rerun the installer with the original listener settings and `-ReuseConfig` in place of `-PromptToken`.

## Linux with systemd

Build with `cargo build --release --locked` and run the installer from the repository root as the vault owner in a session with a user service manager. Choose an existing local vault. Replace the example LAN address and subnet with your own or omit both for loopback only. Use a trusted network because HTTP is unencrypted. The installer uses Bash and standard Linux utilities and leaves firewall settings unchanged. The installed user unit starts the Rust executable directly.

```bash
bash scripts/install-linux.sh --vault "$HOME/OneSVD-Vault" \
  --host 192.168.1.10 --allow 192.168.1.0/24 --port 7777 --prompt-token --start
systemctl --user status onesvd.service
journalctl --user -u onesvd.service -n 40
```

Use `--binary PATH` and `--jobs N` to override the executable and parallel file count. Omitting `--start` enables the unit for the next user-manager startup. It retries failures every 15 seconds.

For startup **before login**, check `loginctl show-user "$(id -un)" -p Linger`. If disabled, separately authorize `loginctl enable-linger "$(id -un)"`. [Lingering](https://man7.org/linux/man-pages/man1/loginctl.1.html) keeps this account's user manager running after logout and starts it at boot. It affects every enabled user service. The home directory must be accessible at boot.

The executable lives in `~/.local/lib/onesvd`. Listener settings live in `~/.config/onesvd/listener.env`. Use `systemctl --user restart onesvd.service` after adjusting them. For an upgrade, stop the unit, replace the executable with `install -m 0700 target/release/onesvd-rust "$HOME/.local/lib/onesvd/onesvd-rust"`, then start the unit.

To unregister while retaining configuration and data, run the following after transfers finish.

```bash
systemctl --user disable --now onesvd.service
mv -i "${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user/onesvd.service" "$HOME/.config/onesvd/onesvd.service.disabled"
systemctl --user daemon-reload
```

Reinstall with `--reuse-config` to retain the verifier. Only disable lingering if you enabled it for OneSVD and other services do not need it.

## Access and cache settings

These settings apply to the optional Task Scheduler and systemd scripts. For the Windows service, see [Access tokens and web changes](#access-tokens-and-web-changes) and [Account and files](#account-and-files).

Supply the existing high-entropy access token at the hidden prompt. Alternatively, omit the prompt switch when the setup process already has either `ONESVD_TOKEN` or `ONESVD_TOKEN_SHA256` in its environment. A token is required for LAN binding. Keep it out of command lines, shell history and task arguments. A token set only in a separate running server is unavailable to the installer.

The private `service.env` beside the scheduled task executable on Windows or under `~/.config/onesvd` on Linux stores a SHA-256 verifier. Continue signing in with the original token. Treat the verifier as sensitive because it permits offline guesses. To rotate it, unregister the tasks or systemd unit, move the old private configuration aside securely and reinstall with the new token.

The installer captures these optional environment settings at setup time. The server accepts the same keys in a UTF-8 file passed via `--service-config ABSOLUTE_PATH`, one literal `KEY=value` per line, without quoting or variable expansion.

| Key | Value |
| --- | --- |
| `ONESVD_TOKEN_SHA256` | 64 hexadecimal characters for the access token |
| `ONESVD_UPLOAD_LOCK` | Optional 64-character upload lock digest |
| `ONESVD_CACHE_DIR` | Absolute cache path outside the vault. Defaults to the account's regular OneSVD cache |
| `ONESVD_VERIFY_INTERVAL_SECS`, `ONESVD_UPLOAD_TTL_SECS` | Nonnegative integer seconds |
| `ONESVD_MIN_FREE_BYTES`, `ONESVD_QUOTA_BYTES` | Nonnegative integer bytes |

The Integrity panel's **Schedule** setting is specific to the vault and overrides the configured verification interval across restarts. Select **Server default** and **Apply** to follow the service configuration again.

After starting, verify the tray or service status, open the selected address and sign in. Confirm the expected vault and integrity report. To verify pre-login availability after a planned reboot, check the server from an allowed LAN client before signing in on the host.
