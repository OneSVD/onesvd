# Running OneSVD in the background

The [Windows quickstart](../README.md#windows-x64) already runs in the background when you close PowerShell. Use this guide for automatic startup at sign-in or boot. Scheduled tasks and systemd services have their own management commands. Stop any quickstart instance using the same address and port before switching.

Build the Rust executable with `cargo build --release --locked` first and run these commands from the repository root. Both installers use an existing local vault and copy the executable to a per-user location. The source checkout can live in OneDrive. Keep the vault, cache and installed files on local storage available at startup. Stop any foreground server on the same port before starting the managed one.

The examples use a specific LAN address. Substitute the address assigned to this computer and the permitted client subnet. Reserve that address if your router uses DHCP. Omit the address and subnet together for loopback only. Defaults are port 7777 and four parallel file readers. Neither installer changes the firewall. The built-in HTTP endpoint sends traffic without TLS. Use it only on a trusted network.

## Windows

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

Run the installer as the vault owner in a session with a user service manager. It uses Bash and standard Linux utilities during installation. The installed user unit starts the Rust executable directly.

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

Supply the existing high-entropy access token at the hidden prompt. Alternatively, omit the prompt switch when the setup process already has either `ONESVD_TOKEN` or `ONESVD_TOKEN_SHA256` in its environment. A token is required for LAN binding. Keep it out of command lines, shell history and task arguments. A token set only in a separate running server is unavailable to the installer.

The private `service.env` beside the Windows executable or under `~/.config/onesvd` on Linux stores a SHA-256 verifier. Continue signing in with the original token. Treat the verifier as sensitive because it permits offline guesses. To rotate it, unregister the service, move the old private configuration aside securely and reinstall with the new token.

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
