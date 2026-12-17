# OneSVD

OneSVD watches a folder and gives you a live file browser and a SHA-256 Merkle tree. A single Rust executable handles file access, hashing, uploads and the web interface on Windows and Linux.

[Install](#install-and-run) Ãƒâ€šÃ‚Â· [Releases](https://github.com/OneSVD/onesvd/releases) Ãƒâ€šÃ‚Â· [Benchmarks](benchmarks/README.md) Ãƒâ€šÃ‚Â· [User guide](docs/GUIDE.md) Ãƒâ€šÃ‚Â· [Apache 2.0](LICENSE)

## Install and run

Choose a dedicated data folder because the browser can upload, move and delete real files. Both installers keep the executable outside the watched folder.

### Windows x64

All four commands install or update an **automatic Windows service**. It starts at boot, runs before sign-in and keeps running after you close PowerShell.

1. Run 64-bit PowerShell 5.1 or 7 **as Administrator** under the Windows account that owns the instance.
2. Switch to the folder you want to share, for example `Set-Location -LiteralPath 'D:\My files'`. For an upgrade, use the **same folder and port**. The default is 7777.
3. Copy one command below. The [released EXE](https://github.com/OneSVD/onesvd/releases/download/v0.1.5/onesvd-rust-windows-x64.exe) is the fastest option. Building from [source](https://github.com/OneSVD/onesvd/tree/v0.1.5) takes a few minutes. Both paths verify SHA-256 checksums.

#### Share on a trusted LAN

Use this option to reach OneSVD from other computers or a phone. Choose an access token at the hidden prompt. Enter that same token in your browser. HTTP traffic, including the token, is unencrypted.

**Download the EXE and enable LAN access**

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1'))) -Release -LAN -PromptToken
```

**Build from source and enable LAN access**

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1'))) -LAN -PromptToken
```

Open the **LAN URL** printed by the installer on the other device. Run `onesvd status` to find it again. The host can still use [127.0.0.1:7777](http://127.0.0.1:7777/). OneSVD allows clients on the selected private IPv4 subnet and creates a Windows Firewall rule for the service executable, TCP port and subnet. It follows address changes within that subnet.

- Already set a token? Omit `-PromptToken` to reuse it. Keep `-LAN` on future upgrades.
- Multiple active networks? Append `-Subnet '192.168.1.0/24'` using your adapterâ€™s actual network and prefix. See [LAN setup](docs/GUIDE.md#use-a-trusted-lan).

#### Use only on this computer

These commands also switch an existing LAN service back to local access and remove its OneSVD LAN firewall rule. Existing access tokens are retained.

**Download the EXE for local access**

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1'))) -Release
```

**Build from source for local access**

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/main/install.ps1')))
```

Open [http://127.0.0.1:7777/](http://127.0.0.1:7777/). Append `-PromptToken` to require an access token on a new install. Append `-SessionOnly` in a normal PowerShell window for a local process that ends at sign-out.

#### Choose a different folder or port

Append `-Dir 'D:\My files' -Port 7778` to any command. Use an existing local folder available at boot. Each service uses its own port. The [PowerShell installer](install.ps1) places the service CLI in `%ProgramFiles%\OneSVD\bin` and adds it to your user PATH. Repeating a command with the same settings and executable keeps the running service.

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

### Ubuntu x64

Open a terminal in the folder you want to watch. Run this command in a shell with curl and flock. The Linux build was tested on Ubuntu 24.04.

```sh
curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/OneSVD/onesvd/main/install.sh | sh
```

The shell installer verifies the SHA-256 of the Linux release binary and runs it in the foreground. Keep the terminal open and press **Ctrl+C** to stop. For another existing folder or port, replace `| sh` with `| sh -s -- --dir "/srv/my files" --port 7778`. [Review the shell installer](https://github.com/OneSVD/onesvd/blob/main/install.sh).

### Open the explorer

Open [http://127.0.0.1:7777/](http://127.0.0.1:7777/) or the address printed in the terminal. Create a file in the folder and watch it appear. Select the shield in the bottom bar to see the exact watched path and verification history. The bottom-right corner shows the running serverÃƒÂ¢Ã¢â€šÂ¬Ã¢â€žÂ¢s short Git commit. Open **ÃƒÂ¢Ã¢â€šÂ¬Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã‚Â¢ÃƒÂ¢Ã¢â€šÂ¬Ã‚Â¢** to view that commit on GitHub, including on mobile.

The Ubuntu quickstart and Windows installs without `-LAN` listen only on this computer. Other local users can access the server unless you set an access token. OneSVD reuses saved hashes for unchanged files after a restart.

You can also [download the executable and checksums](https://github.com/OneSVD/onesvd/releases/tag/v0.1.5). Keep the executable outside the watched folder. On Linux, make it executable with `chmod +x onesvd-rust-linux-x64`. Run it with `serve` followed by the folder path. On Windows the installer provides the same commands under `onesvd`. The examples below use the Cargo build name `onesvd-rust` or `onesvd-rust.exe`.

## Using OneSVD

| Task | Where to start |
| --- | --- |
| Browse, upload, resume transfers and recover deleted files | [Explorer](docs/GUIDE.md#using-the-explorer) |
| Protect changes with a separate password | [Lock web changes](docs/GUIDE.md#lock-web-changes) |
| Use a phone on your local network | [Trusted LAN setup](docs/GUIDE.md#use-a-trusted-lan) |
| Change how often OneSVD rereads files | [Integrity checks](docs/GUIDE.md#integrity-and-hash-history) |
| Manage Windows services, optional scheduled tasks or systemd | [Background services](docs/SERVICE.md) |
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
