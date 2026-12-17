# OneSVD

OneSVD watches a folder, serves it in a browser and tracks changes with a SHA-256 Merkle tree. One Rust executable handles browsing, uploads, hashing and integrity checks on Windows and Linux.

[Windows LAN](#share-on-a-trusted-lan) · [Windows local](#use-only-on-this-computer) · [Ubuntu](#ubuntu-x64) · [Benchmarks](#benchmarks) · [Releases](https://github.com/OneSVD/onesvd/releases) · [Guide](docs/GUIDE.md) · [License](LICENSE)

## Install and run

**Copy and paste one command** from the folder you want OneSVD to watch. Choose a dedicated folder because the browser can upload, move and delete real files.

### Windows x64

Open **64-bit PowerShell as Administrator**, then switch to your folder, for example `Set-Location -LiteralPath 'D:\My files'`. Each command installs or updates a Windows service that starts before sign-in. To upgrade, use the same account, folder and port.

#### Share on a trusted LAN

**Access tokens are optional.** A fresh LAN install lets people on the selected subnet browse and download files without signing in. Use a trusted network because HTTP traffic is unencrypted.

**Install the released EXE without a token prompt**

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1'))) -Release -LAN
```

**Build from source without a token prompt**

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1'))) -LAN
```

Open the printed URL and choose **+ → Lock web changes** to set a password for uploads, deletions and other changes. Browsing and downloading stay open. Until you set the password, anyone who can access the site can make changes or set the first password. To set it privately, [install locally](#use-only-on-this-computer) first, set the lock, then rerun with `-LAN`.

**Already have an access token?** Reinstalling keeps it. To remove sign-in while keeping the web lock, run the following command in the same watched folder, using the same port.

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1'))) -Release -LAN -ClearToken
```

For a source build, omit `-Release`. Clearing the token affects both the local and LAN URLs.

<details>
<summary>Require an access token to browse or download files</summary>

Use `-PromptToken` to set or replace the token at a hidden prompt. The web changes password remains separate.

**Download the released EXE with sign-in**

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1'))) -Release -LAN -PromptToken
```

**Build from source with sign-in**

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1'))) -LAN -PromptToken
```

</details>

Run `onesvd status` to see the current LAN address. OneSVD limits its firewall rule to the service executable, port and selected subnet. If several networks are active, append `-Subnet '192.168.1.0/24'` with your actual network and prefix. [LAN setup](docs/GUIDE.md#use-a-trusted-lan)

#### Use only on this computer

These commands also switch a LAN service back to local access, remove its LAN firewall rule and keep any saved token. Append `-ClearToken` to remove sign-in.

**Download the EXE for local access**

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1'))) -Release
```

**Build from source for local access**

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1')))
```

Open [http://127.0.0.1:7777/](http://127.0.0.1:7777/). For a new local install, append `-PromptToken` to require a token. For a local process that ends at sign-out, append `-SessionOnly` in a regular PowerShell window.

#### Choose a different folder or port

Append `-Dir 'D:\My files' -Port 7778` to a Windows command. Use an existing local folder available at boot and a different port for each service. Keep `-LAN` on future upgrades if you want to keep sharing.

The [PowerShell installer](install.ps1) verifies SHA-256 checksums for the [released EXE](https://github.com/OneSVD/onesvd/releases/download/v0.1.6/onesvd-rust-windows-x64.exe) or [source](https://github.com/OneSVD/onesvd/tree/v0.1.6). It adds `%ProgramFiles%\OneSVD\bin` to your user PATH. Repeating an install with identical settings and executable keeps the running service.

### Ubuntu x64

**Download and run locally** from a terminal with `curl` and `flock`.

```sh
curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/OneSVD/onesvd/main/install.sh | sh
```

Open [http://127.0.0.1:7777/](http://127.0.0.1:7777/). The [shell installer](install.sh) verifies the Linux binary and runs it in the foreground. Press **Ctrl+C** to stop. For a different folder or port, replace `| sh` with `| sh -s -- --dir "/srv/my files" --port 7778`.

## Benchmarks

These Windows x64 measurements used an AMD Ryzen 5 7600X, local storage and a warm filesystem cache. Each bar shows the **median of eight runs in milliseconds**. Shorter bars are faster. The tests used pre-release builds. [View the full results, hardware and raw data](benchmarks/README.md).

### Full scans and saved hashes

With 16 files of 32 MiB each, four readers reduced scan time from **289.76 ms to 73.79 ms**. A single 512 MiB file still needs one ordered SHA-256 stream.

![Median Rust scan times for four workloads, including one versus four readers for 16 files of 32 MiB each.](benchmarks/scan.svg)

In a separate test, a fresh process checked the same unchanged folder in **1.71 ms** using saved hashes. Full verification took **81.24 ms**. The cached scan checked file identity and metadata and read zero bytes of file content.

![Median verification and cached scan times in milliseconds. Sixteen files took 81.24 versus 1.71, and one 512 MiB file took 287.45 versus 1.33.](benchmarks/cache.svg)

### Rust, Go and command-line tools

This earlier experiment timed the entire command, including launch and output. Rust, Go and the Bash/Python verifier all computed the same directory root. Rust finished first on three workloads. Go finished first on the 16-file workload.

![Whole-command times for earlier Rust and Go builds and the Bash/Python verifier. For 4,096 small files the medians were 122.24, 155.52 and 2,142.52 ms.](benchmarks/commands.svg)

The tools below produced a separate checksum for each file. They did not compute a directory tree. CertUtil was measured only on the single-file workload.

![Median time to compute individual file checksums with PowerShell Get-FileHash, GNU sha256sum, MSYS OpenSSL and Windows CertUtil.](benchmarks/checksums.svg)

## Using OneSVD

### Open the explorer

Open the address printed by the installer. Create a file in the watched folder and watch it appear. Select the shield in the bottom bar to see the watched path and verification history. The bottom-right corner shows the running build's short Git commit. Open the **•••** menu to view that commit on GitHub, including on mobile.

Other users on the host can access a local server unless you set an access token. OneSVD reuses saved hashes for unchanged files after a restart.

### Manage OneSVD on Windows

Use a regular PowerShell window under the installing account for everyday commands. Add `--port 7777` to select a specific instance.

| Command | What it does |
| --- | --- |
| `onesvd status` | Show the address, watched folder and running state |
| `onesvd list` | List all saved instances for your Windows user |
| `onesvd logs` | Show recent server output |
| `onesvd stop` | Stop the server and keep its settings |
| `onesvd start` | Start the saved folder again |
| `onesvd restart` | Restart the server with the installed build |
| `onesvd remove-service --port 7777` | Stop and unregister this service, retaining files. Requires Administrator |

`onesvd stop` leaves automatic startup enabled. See [Windows services](docs/SERVICE.md#windows) for installation, upgrades and removal, or the [Windows guide](docs/GUIDE.md#windows-background-instances) for session-only instances.

### Common tasks

| Task | Where to start |
| --- | --- |
| Browse, upload, resume transfers and recover deleted files | [Explorer](docs/GUIDE.md#using-the-explorer) |
| Protect changes with a separate password | [Lock web changes](docs/GUIDE.md#lock-web-changes) |
| Use a phone on your local network | [Trusted LAN setup](docs/GUIDE.md#use-a-trusted-lan) |
| Change how often OneSVD rereads files | [Integrity checks](docs/GUIDE.md#integrity-and-hash-history) |
| Manage Windows services, optional scheduled tasks or systemd | [Background services](docs/SERVICE.md) |
| Compare hashing speeds and see the raw measurements | [Benchmark results](benchmarks/README.md) |

## Hash a folder

You can also [download the executable and checksums](https://github.com/OneSVD/onesvd/releases/tag/v0.1.6). Keep the executable outside the watched folder. On Linux, make it executable with `chmod +x onesvd-rust-linux-x64`. On Windows, the installer provides the same commands under `onesvd`. The examples use the Cargo build name.

```sh
onesvd-rust hash --json "/path/to/data"
onesvd-rust hash --cached --json "/path/to/data"
onesvd-rust hash --verify --json "/path/to/data"
```

The first command reads every file. The second uses the persistent cache and the third rereads every file to refresh it. Use `--tree` instead of `--json` for the full tree.

Files use SHA-256 of their bytes. A directory's digest is SHA-256 of its immediate children's lowercase hexadecimal digests, sorted and concatenated without separators. Duplicate digests count separately. Names and timestamps are excluded, so a rename within a folder preserves its root hash. Symlinks and special files are skipped. An empty directory hashes like an empty file.

## Build and test

Use stable Rust and Cargo with a C toolchain for bundled SQLite. For a manual Windows MSVC build, use the C++ build tools and Windows SDK.

```sh
cargo test --release --locked
cargo build --release --locked
```

The binary is in `target/release`. All browser assets are embedded at compile time. Running OneSVD requires no Node.js, separate web server or database service. See [additional tests](docs/TESTING.md) for the installer and browser checks.
