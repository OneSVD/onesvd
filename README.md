# OneSVD

OneSVD watches a folder and gives you a live file browser and a SHA-256 Merkle tree. A single Rust executable handles file access, hashing, uploads and the web interface on Windows and Linux.

[Install](#install-and-run) · [Releases](https://github.com/OneSVD/onesvd/releases) · [Benchmarks](benchmarks/README.md) · [User guide](docs/GUIDE.md) · [Apache 2.0](LICENSE)

## Install and run

Open a terminal **in the folder you want to watch**. Choose a dedicated data folder because the browser can upload, move and delete real files. The installer stores the executable separately under your user profile.

### Windows x64

**Paste one command** into Windows PowerShell 5.1 or PowerShell 7. Both options start OneSVD in the background and add `onesvd` to your user PATH.

#### Download and run the released EXE

For the quickest start, the installer downloads the [Windows x64 executable](https://github.com/OneSVD/onesvd/releases/download/v0.1.2/onesvd-rust-windows-x64.exe) from GitHub Releases and checks its SHA-256 before running it. No compiler required.

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1'))) -Release
```

#### Build from source and run

The installer downloads the [tagged source](https://github.com/OneSVD/onesvd/tree/v0.1.2), verifies the build inputs and runs `cargo build --release --locked`. It removes the temporary Rust and C compilers after the build. Allow a few minutes on the first run.

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1')))
```

#### After either command

Open [http://127.0.0.1:7777/](http://127.0.0.1:7777/) or the address PowerShell prints. **You can close the terminal.** Run `onesvd status` from any folder to check the server.

- Append `-Dir 'D:\My files' -Port 7778` to either line to watch another existing folder on a different port.
- Append `-PromptToken` to set an access token. The default skips the prompt. To protect a running instance, stop it first and rerun the command with `-PromptToken`.
- The [PowerShell installer](install.ps1) saves `onesvd.exe` in `%LOCALAPPDATA%\OneSVD\bin`. Repeating the same command reuses the verified executable and running instance. After upgrading or switching builds, run `onesvd restart` and refresh the page to see the new commit.

### Manage OneSVD on Windows

Run these from any folder in PowerShell. Each command targets the most recently started instance unless you specify `--port`.

| Command | What it does |
| --- | --- |
| `onesvd status` | Show the address, watched folder and running state |
| `onesvd list` | List all saved instances for your Windows user |
| `onesvd logs` | Show recent server output |
| `onesvd stop` | Stop the server and keep its settings |
| `onesvd start` | Start the saved folder again |
| `onesvd restart` | Restart the server with the installed build |
| `onesvd start --port 7778 -- "D:\My files"` | Start a second folder on another port |

After signing out or rebooting, run `onesvd start` or [configure automatic startup](docs/SERVICE.md). See the [Windows guide](docs/GUIDE.md#windows-background-instances) for upgrades and changing folders.

### Ubuntu x64

Run this command in a shell with curl and flock. The Linux build was tested on Ubuntu 24.04.

```sh
curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/OneSVD/onesvd/main/install.sh | sh
```

The shell installer verifies the SHA-256 of the Linux release binary and runs it in the foreground. Keep the terminal open and press **Ctrl+C** to stop. For another existing folder or port, replace `| sh` with `| sh -s -- --dir "/srv/my files" --port 7778`. [Review the shell installer](https://github.com/OneSVD/onesvd/blob/main/install.sh).

### Open the explorer

Open [http://127.0.0.1:7777/](http://127.0.0.1:7777/) or the address printed in the terminal. Create a file in the folder and watch it appear. Select the shield in the bottom bar to see the exact watched path and verification history. The bottom-right corner shows the running server’s short Git commit. Open **•••** to view that commit on GitHub, including on mobile.

All quickstarts listen only on this computer. Other local users can access the server unless you set an access token. The installers leave startup settings and firewall rules unchanged. OneSVD reuses saved hashes for unchanged files after a restart.

You can also [download the executable and checksums](https://github.com/OneSVD/onesvd/releases/tag/v0.1.2). Keep the executable outside the watched folder. On Linux, make it executable with `chmod +x onesvd-rust-linux-x64`. Run it with `serve` followed by the folder path. On Windows the installer provides the same commands under `onesvd`. The examples below use the Cargo build name `onesvd-rust` or `onesvd-rust.exe`.

## Using OneSVD

| Task | Where to start |
| --- | --- |
| Browse, upload, resume transfers and recover deleted files | [Explorer](docs/GUIDE.md#using-the-explorer) |
| Protect changes with a separate password | [Lock web changes](docs/GUIDE.md#lock-web-changes) |
| Use a phone on your local network | [Trusted LAN setup](docs/GUIDE.md#use-a-trusted-lan) |
| Change how often OneSVD rereads files | [Integrity checks](docs/GUIDE.md#integrity-and-hash-history) |
| Run at startup with Task Scheduler or systemd | [Background services](docs/SERVICE.md) |
| Compare hashing speeds and see the raw measurements | [Benchmark results](benchmarks/README.md) |

## Hash a folder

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
