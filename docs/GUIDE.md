# OneSVD user guide

## Windows background instances

Open 64-bit PowerShell **as Administrator** under the account that will manage the service. Change to a dedicated local folder available at boot. Check `Get-Location`, then paste the [Windows setup command](../README.md#windows-x64) without options to open the wizard.

Press Enter to accept each default and review the summary before confirming. The wizard installs the verified release EXE as an automatic Windows service, watches the current folder, serves it locally at [http://127.0.0.1:7777/](http://127.0.0.1:7777/) and adds `onesvd` to your user PATH. The default token setting keeps any saved token and allows browsing without sign-in on a new install. To share with other devices, see [Use a trusted LAN](#use-a-trusted-lan).

### Setup options

Adding options skips the wizard unless you include `-Interactive`. Outside the wizard, the installer builds from source unless you specify `-Release` or `-Binary`.

| Append to the setup command | Result |
| --- | --- |
| `-Release` | Install the verified release EXE |
| `-Source` | Build from the verified source |
| `-NonInteractive` | Skip the wizard and build from source with the default settings |
| `-Interactive -Dir 'D:\My files' -Port 7778` | Preset the folder and port, then answer the remaining questions |
| `-Release -PromptToken` | Install the EXE and set or change the access token at a hidden prompt |

`-PromptToken` asks for the token even when you skip the wizard. You cannot combine `-NonInteractive` with `-PromptToken` or `-Interactive`. Use `-Rebuild` to force compilation, `-NoPathUpdate` to skip the permanent PATH change or `-Binary 'C:\Tools\onesvd-rust.exe'` to install a trusted local build offline.

### Manage a service

Use a normal PowerShell window under the installing account. If an older terminal cannot find `onesvd`, open a new one or run `& "$env:ProgramFiles\OneSVD\bin\onesvd.exe" status`. Check `onesvd list` for the port and wait for transfers to finish before stopping or restarting.

```powershell
onesvd list
onesvd status --port 7777
onesvd logs --port 7777
onesvd restart --port 7777
onesvd stop --port 7777
onesvd start --port 7777
```

Closing the terminal or signing out leaves the service running. Even if you stop it manually, Windows starts it at the next boot. To stop it and remove automatic startup, run `onesvd remove-service --port 7777` as Administrator. This retains your files. See [Windows services](SERVICE.md#windows) for the service account, storage paths and upgrade instructions.

### Run only during your Windows session

In a regular PowerShell window, run the [Windows setup command](../README.md#windows-x64) and choose **Current session**. To skip the wizard, append `-Release -SessionOnly` or `-Source -SessionOnly`. Pick a port and folder unused by any Windows service or scheduled task.

The per-user executable in `%LOCALAPPDATA%\OneSVD\bin` keeps running when you close PowerShell and ends at sign-out or shutdown. Run `onesvd start --port 7777` after signing in again.

Session settings live under `%LOCALAPPDATA%\OneSVD\instances`. Reusing the same folder and port keeps its access settings. To change the session folder, stop it and run `onesvd start --port 7777 -- "D:\My files"`. Set a token again when switching folders. You can also run `onesvd serve .` in the foreground until Ctrl+C.

## Using the explorer

- The bottom-right footer shows the first seven characters of the Git commit used to build the running server. Hover over it for the full hash or open **•••** to view that commit on GitHub. On narrow screens, use **•••**. Builds without Git metadata show **local build**.
- Open **Integrity & hash history** with the shield icon to see the **Watched folder** on the server. Choose **Copy** for its full path. It stays the same as you browse subfolders.
- Choose **+** for files, folder uploads or a new folder. You can also drop files or folders into the explorer. Folder selection depends on browser support.
- Choose **+ → Lock web changes** to [set a password](#lock-web-changes) for uploads, deletion and other edits. The padlock opens the unlock prompt.
- **Search vault**, **Duplicates** and **Recycle bin** sit just left of the root hash in the top bar. On phones, look for the magnifying glass, overlapping squares and trash can.
- Choose **Search vault**, press **/** or use **Ctrl/Cmd+K** to find paths and hashes across folders. Click a supported image, video or PDF to preview it. The row menu includes **Rename** and **Move**.
- File name links open in the browser when supported. Saving from these links or previews uses the original filename and extension. The download button always requests a download. Older links in the form `/file?path=…` still work.
- Select up to 1,000 items in a folder, including across pages. Shift-click selects a range on the current page. Choose **Download ZIP** or **Delete**. Confirming **Delete** moves items to the **Recycle bin**, outside the watched tree. Items keep using disk space until you explicitly delete them permanently or restore them to the vault. They never expire.
- **Duplicates** groups files by SHA-256. Identical uploads in different folders are allowed and each copy counts toward storage. Reviewing copies is optional. Only the items you choose and confirm move to the bin.
- Select the root hash at the top right to open the Merkle tree. Search by name or hash, explore duplicates, pan and zoom. Choose a row hash to copy it. The document icon offers CSV and JSON exports.
- Tap the storage figure in the bottom bar for capacity, usage, partial uploads, reservations and space available for new uploads. The adjacent icons show recent server events, watcher activity and integrity checks. Open **•••** for upload speed, startup cache counts, a folder ZIP, the tree JSON or sign-out.
- The browser subscribes to `/api/events` and updates the file list without reloading the page. If the connection drops, it checks `/api/status` every five seconds while reconnecting. WebSocket clients can still use `/ws`.

### Uploads and refreshes

With JavaScript enabled, the queue sends up to two files at once. Chunks adapt to connection speed up to 8 MiB each. The transfer panel shows progress, speed and estimated time remaining for each file and the queue. Keep browsing folders while transfers run. Choose **Speed** to set a shared limit in KiB/s for the current tab. Zero means unlimited. The browser remembers the setting for this vault.

The Rust server updates SHA-256 while receiving each chunk and saves the confirmed offset and prefix digest on disk. After a server restart it rereads the confirmed prefix once to restore the hash state and check its contents. Only completed files enter the vault. The watcher can reuse the upload digest when the published file's identity and metadata still match. A change or an unreliable identity can require another read. If the destination name exists, choose another name or explicitly confirm replacement.

A browser reload stops the current request. On return to the same address and browser profile, the queue asks the server how much arrived. It retries from the last confirmed offset. A partially sent chunk may be sent again. Per-vault transfer metadata lives in local storage. When available, IndexedDB keeps a temporary copy of selected files up to a combined 64 MiB budget for the queue. This allows automatic recovery after a reload. For larger files or unavailable browser storage, **Choose file** lets you reselect the original when the metadata is still available. Keep the original unchanged. The browser checks file metadata and a sample of its contents when reselecting.

Keep the tab open for continuous sending. Phones can suspend background tabs. If browser storage is fully blocked or cleared, the queue cannot recover after a reload. Sign-out clears this browser's saved queue. Use **Cancel** before signing out to discard a partial transfer on the server. Completed receipts are kept for seven days to handle a lost confirmation. With JavaScript disabled, the upload form uses one multipart request, replaces matching files and cannot resume.

### Storage and cleanup

OneSVD reserves the remaining bytes of accepted resumable uploads so parallel transfers cannot claim the same available space. A request that would exceed the limit gets HTTP 507. `GET /api/storage` reports physical availability, staged bytes, reservations and the effective free space for uploads. Other applications can still consume disk space during a transfer.

For a foreground or session-only process, set these environment variables before starting the Rust server. For a Windows service, set them before running the installer. Rerun the installer with updated values to change them. The service saves them per port and does not inherit your interactive PowerShell environment on restart.

| Variable | Default | Effect |
| --- | ---: | --- |
| `ONESVD_MIN_FREE_BYTES` | 67108864 | Keep 64 MiB of disk space in reserve |
| `ONESVD_QUOTA_BYTES` | 0 | Optional cap on vault contents and pending uploads in bytes. Zero disables the cap |
| `ONESVD_UPLOAD_TTL_SECS` | 604800 | Remove managed partial uploads after seven idle days. Zero disables expiry |
| `ONESVD_VERIFY_INTERVAL_SECS` | 86400 | Server default for full verification in seconds. Zero means manual only. Vault settings take precedence |

Cleanup runs on startup and periodically while serving. Partials from older versions remain untouched until resumed with this version. Completed vault files and recycle-bin items are excluded from partial cleanup.

## Use a trusted LAN

OneSVD uses plain HTTP. Anyone who can observe the traffic can read credentials and files. Enable LAN access only on a network you trust.

### Windows service

A new Windows service with LAN access lets anyone on the allowed subnet browse and download files unless you set an access token. **Until you lock web changes, anyone with access can also upload, delete files or set the first password.**

For the safest setup, protect edits before enabling LAN access.

1. In an elevated 64-bit PowerShell window, open the folder to share and run the [Windows setup command](../README.md#windows-x64). Keep the wizard's local-only setting.
2. On the server PC, open [the explorer](http://127.0.0.1:7777/) and choose **+ → Lock web changes**. [Set a password](#lock-web-changes) for uploads, deletion and other edits.
3. Connect to your trusted Wi-Fi or Ethernet network. Rerun the wizard for the same folder and port and enable LAN access. To skip the wizard, append `-Release -LAN` or `-Source -LAN`. Add `-PromptToken` to require sign-in for browsing.
4. Run `onesvd status --port 7777`. On the other device, open the **LAN** URL it reports. The server PC can still use `http://127.0.0.1:7777/`.

At the wizard's subnet prompt, press Enter for automatic detection. If several networks qualify, enter the exact network and prefix you want or append `-Subnet '192.168.1.0/24'` with your own subnet to a LAN install command. If the PC gets a new IP on that subnet, check `onesvd status --port 7777` again for the new URL.

Upgrading a service for the same folder and port keeps any saved access token. Append `-PromptToken` to set or replace it at a hidden prompt. To remove the sign-in requirement, append `-ClearToken`, for example `-Release -LAN -ClearToken`. The web changes password stays in place. See [Windows service access settings](SERVICE.md#access-tokens-and-web-changes) for the supported combinations.

To return to local access, rerun the wizard for the same folder and port and choose local access. This removes the [OneSVD firewall rule](SERVICE.md#lan-access-and-windows-firewall) and keeps any saved token unless you explicitly clear it.

### Foreground server

For a separate foreground LAN server, choose a folder and port unused by other instances. Replace the address and subnet below with the computer's Wi-Fi or Ethernet IPv4 address and the network that should have access. The following PowerShell 7 example prompts for a token, so the command history contains no secret.

```powershell
$env:ONESVD_TOKEN = Read-Host "Access token" -MaskInput
try {
  .\onesvd-rust.exe serve --host 192.168.1.10 --allow 192.168.1.0/24 --port 7778 "$HOME\OneSVD-Vault"
} finally {
  Remove-Item Env:ONESVD_TOKEN
}
```

Open the printed HTTP address from an allowed device and enter that token. A foreground LAN server requires a specific interface IP, an allowed IPv4 network and a nonempty token. It leaves firewall settings unchanged. The host firewall must allow TCP on the chosen port.

## Commands

The examples omit the Windows file extension.

```text
onesvd-rust hash [--cached | --verify] [--jobs 4] [--repeat 1] [--tree | --json] PATH
onesvd-rust serve [--verify] [--host IPv4] [--allow CIDR] [--port 7777] [--jobs 4] [--service-config PATH] [--tray] PATH
```

- `up` is an alias for `serve`. The default path comes from `ONESVD_ROOT` if set. Use `--help` for a summary.
- Plain `hash` prints the root and reads every regular file on each iteration. `--tree` prints the nested browser tree. `--json` prints one summary per iteration with the root, file count, directory count including the root, bytes and elapsed nanoseconds.
- `--jobs` sets the maximum number of concurrent file readers from 1 through 64. SHA-256 processes the bytes of each file in order. OneSVD hashes sorted, concatenated child hex digests for directories and preserves duplicates. A rename leaves the hash unchanged. Symlinks and special files are skipped. Use UTF-8 filenames for portable trees.
- `serve` scans at startup, batches file events for 150 ms and periodically reconciles the directory. It can reuse unchanged file hashes in memory. If an event is lost and an edit preserves both size and modification time, use `hash` for a fresh verification. The UI can briefly show its cached tree while a new scan is running.
- `GET /health` checks the listener. `GET /api/tree` returns the latest complete tree once available. The root path serves the UI and accepts the live WebSocket connection.

## Persistent hashes in Rust

The Rust server saves SHA-256 hashes automatically. The first scan reads every file. On restart, OneSVD walks the folders, checks file metadata and rebuilds the directory hashes. It reuses a saved file hash only when the relative path, size, modification time, filesystem identity and change time match. New, renamed or changed files are read again. Deleted files disappear from the tree and index. The watcher saves updates as scans finish, so a clean shutdown is unnecessary.

The **Startup scan** link in the **•••** menu opens `/api/cache`. It shows how many files were reused or hashed, how many bytes were hashed and how long the first scan took. The endpoint uses the same access controls as the tree. The counts describe startup only.

For a Windows service, choose **Verify now** in the integrity panel to refresh its cache. The PowerShell commands below use the interactive user's cache. The first reuses saved hashes and the second reads every file.

```powershell
.\onesvd-rust.exe hash --cached --json "$HOME\OneSVD-Vault"
.\onesvd-rust.exe hash --verify --json "$HOME\OneSVD-Vault"
```

Both commands include `hashed_files`, `reused_files` and `hashed_bytes` in the JSON output. For a full check when starting the server, use `serve --verify`. Use verification whenever you need assurance about file contents independent of filesystem metadata. Plain `hash` bypasses the cache completely.

The executable includes SQLite. Each vault gets a separate database containing relative file paths, metadata and hashes. Windows service data lives under `%ProgramFiles%\OneSVD\services\<port>\data`. Interactive runs use `%LOCALAPPDATA%\OneSVD\cache` on Windows or `$XDG_CACHE_HOME/OneSVD/cache` (default `~/.cache/OneSVD/cache`) on Linux. To override the interactive cache location, set `ONESVD_CACHE_DIR` to an absolute, private directory outside the vault. If the cache is missing or unusable, OneSVD reads the files again. Files without reliable identity information are rehashed on startup. Removing a cache while OneSVD is stopped leaves the vault untouched.

## Integrity and hash history

Choose the shield in the bottom bar to see **Alerts**, **Changes** and **Scans**, or choose **Verify now** to reread the vault. The watcher serializes full checks with ordinary scans. Scheduled verification continues while the server runs, even when the browser is closed.

Choose **Schedule** to set hourly, six-hourly, daily, weekly, custom or manual-only verification. Custom intervals accept whole seconds, minutes, hours or days up to 365 days. Each full check rereads every file, so frequent checks can keep the disk busy. **Apply** saves the schedule for this vault in its integrity history database. All devices using that vault share it, and it survives a restart. Choose **Server default** to remove the override and use `ONESVD_VERIFY_INTERVAL_SECS` again.

The next check is measured from the end of the last full verification, or the initial scan if there hasn't been one yet. Overdue checks run when the server starts or the interval changes. Manual-only mode leaves ordinary file watching and **Verify now** active. A scan already in progress can finish.

After the initial baseline, the server records paths and before/after hashes in a separate SQLite database in the cache directory's `history` subfolder. It keeps the latest 10,000 changes plus unreviewed alerts, and the latest 1,000 scan records plus the baseline and last full check. The panel shows the latest 25 scans. Keep the history database if you remove the speed cache.

Changes to existing file contents outside a recognized upload trigger in-app alerts. **Hash mismatch** means the bytes changed despite matching size and modification time. Legitimate edits can also trigger an alert. Compare with a known good copy before marking alerts reviewed. Marking reviewed leaves the file untouched. History contains digests only and cannot restore earlier file contents.

The integrity report includes the absolute watched folder path for users with access to the explorer. The API exposes `GET /api/integrity`, `POST /api/integrity/verify` and `POST /api/integrity/ack?through=ID` under the existing access controls. Send JSON to `POST /api/integrity/schedule` to update the interval. Use `{"interval":21600}` for six hours, `{"interval":0}` for manual only or `{"interval":null}` to restore the server default. The response includes the active interval, the server default, whether the schedule is customized and the next check time.

## Local access and storage

To require sign-in, set a token in the Windows wizard, use `-PromptToken` to request a hidden prompt when skipping the wizard or set `ONESVD_TOKEN` before starting a foreground server. Rust exchanges the form token for an HttpOnly session cookie. Sessions live in memory and end on sign-out, expiry or restart.

### Lock web changes

Set the upload password **before sharing access**. Anyone who can write to an unprotected vault through the explorer can set its first password. In the Rust explorer, choose **+ → Lock web changes**, enter a separate password twice and confirm. This protects uploads, folder creation, renaming, moving, deleting, restoring, purging and changes to integrity settings. Browsing, previews and downloads remain available to readers.

Tap the padlock and enter the upload password to unlock this browser session. Tabs sharing that session unlock together, including after a page refresh. Other sessions stay locked. Choose **+ → Lock web changes** again to relock this session. In-progress browser uploads pause and can resume after unlocking. Non-JavaScript forms ask for the password with each write.

The Rust server stores a salted Argon2id verifier outside the shared tree. On Windows, new locks use `.onesvd-uploads-<vault ID>\web.lock` when the staging directory exists. Older Windows locks and Linux locks use `.onesvd-lock-<vault ID>` beside the vault. The lock survives restarts and clearing the hash cache. Keep the verifier with the vault and recheck the lock if its path changes. For a host-managed password, set `ONESVD_UPLOAD_LOCK` to the SHA-256 hex digest of the UTF-8 password before installation or foreground startup. That setting takes precedence over the saved verifier. The web interface cannot replace an existing password. The LAN connection still uses plain HTTP.

Use a writable parent folder for the vault. Resumable uploads use a hidden sibling staging directory specific to the implementation. Resume with the same program and vault. Allow space for temporary ZIP files when downloading folders.

Running `serve` directly leaves system startup settings unchanged. See [background services](SERVICE.md) for automatic startup options.
