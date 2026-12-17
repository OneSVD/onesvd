# OneSVD

OneSVD watches a folder, serves it in a browser and tracks changes with a SHA-256 Merkle tree. One Rust executable handles browsing, uploads, hashing and integrity checks on Windows and Linux.

[Windows](#windows-x64) · [Ubuntu](#ubuntu-x64) · [Benchmarks](#benchmarks) · [Releases](https://github.com/OneSVD/onesvd/releases) · [Guide](docs/GUIDE.md) · [License](LICENSE)

## Install and run

<a id="share-on-a-trusted-lan"></a>
<a id="use-only-on-this-computer"></a>

### Windows x64

Open **64-bit PowerShell as Administrator**, paste the command and follow the [setup wizard](install.ps1). Choose a dedicated folder you want to manage from the browser.

Press **Enter** to accept the defaults and review your choices before installing. By default, the verified release runs as a Windows service at boot and serves the current folder on [this PC only](http://127.0.0.1:7777/).

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1')))
```

**Optional flags** — append an example to the command above. Flags skip the wizard unless you include `-Interactive`. Scripted installs build from source unless you specify `-Release` or `-Binary`.

| Example | What it does |
| --- | --- |
| `-Release` | Download the verified Windows EXE from GitHub |
| `-Source` | Build from the verified Rust source |
| `-Release -LAN` | Share on a trusted LAN without asking for a token |
| `-Source -LAN -Subnet '192.168.1.0/24'` | Build locally and share on a specific subnet |
| `-Release -LAN -PromptToken` | Set or replace the sign-in token at a hidden prompt |
| `-Release -LAN -ClearToken` | Remove sign-in and keep the web changes password |
| `-Release -Dir 'D:\My files' -Port 7778` | Watch another folder on a different port |
| `-Release -SessionOnly` | Run locally until sign-out from a regular PowerShell window |
| `-Interactive -Source -LAN` | Preset a source build and LAN access, then ask the remaining questions |
| `-Source -Rebuild` | Recompile even if a matching build is installed |
| `-Binary 'C:\Tools\onesvd.exe' -NoPathUpdate` | Use a local EXE and leave your saved PATH unchanged |
| `-NonInteractive` | Use the original source build defaults without prompts |

**Access tokens are optional.** [Upgrades](docs/SERVICE.md#windows) keep a saved token. To allow downloads and password-protect edits, start locally, choose **+ → Lock web changes**, then rerun setup for the same folder and port with [LAN access](docs/GUIDE.md#use-a-trusted-lan) enabled. Until you set the password, anyone with access can change files. Use a trusted network because HTTP is unencrypted.

### Ubuntu x64

**Download and run locally** from the folder you want to watch. The command requires `curl` and `flock`.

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
