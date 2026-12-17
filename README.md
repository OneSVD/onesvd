# OneSVD

OneSVD watches a folder and gives you a live file browser and a SHA-256 Merkle tree. A single Rust executable handles file access, hashing, uploads and the web interface on Windows and Linux.

[Install](#install-and-run) · [Releases](https://github.com/OneSVD/onesvd/releases) · [Benchmarks](benchmarks/README.md) · [User guide](docs/GUIDE.md) · [Apache 2.0](LICENSE)

## Install and run

Open a terminal **in the folder you want to watch**. Choose a dedicated data folder because the browser can upload, move and delete real files. The installer stores the executable separately under your user profile.

### Windows x64

Paste this line into PowerShell.

```powershell
& ([scriptblock]::Create((Invoke-RestMethod 'https://raw.githubusercontent.com/OneSVD/onesvd/v0.1.0/install.ps1')))
```

To watch another existing folder or change the port, append `-Dir 'D:\My files' -Port 7778` to the line. [Review the PowerShell installer](https://github.com/OneSVD/onesvd/blob/v0.1.0/install.ps1).

### Ubuntu x64

Run this command in a shell with curl and flock. The Linux build was tested on Ubuntu 24.04.

```sh
curl --proto '=https' --tlsv1.2 -fsSL https://raw.githubusercontent.com/OneSVD/onesvd/v0.1.0/install.sh | sh
```

For another existing folder or port, replace `| sh` with `| sh -s -- --dir "/srv/my files" --port 7778`. [Review the shell installer](https://github.com/OneSVD/onesvd/blob/v0.1.0/install.sh).

### Open the explorer

Open [http://127.0.0.1:7777/](http://127.0.0.1:7777/) or the address printed in the terminal. Create a file in the folder and watch it appear. Select the shield in the bottom bar to see the exact watched path and verification history.

- Each installer checks the SHA-256 of the executable against the digest pinned in the script. Repeating the command for the same folder and port reuses the running instance. A different folder needs a free port.
- Press **Ctrl+C** in the original terminal to stop the server. Run the same command again to restart. OneSVD reuses saved hashes for unchanged files.
- The quickstart listens only on this computer. Other local users can access the server unless you set `ONESVD_TOKEN`. The quickstart leaves startup settings and firewall rules alone.

You can also [download the executable and checksums](https://github.com/OneSVD/onesvd/releases/tag/v0.1.0). Keep the executable outside the watched folder. On Linux, make it executable with `chmod +x onesvd-rust-linux-x64`. Run it with `serve` followed by the folder path. The examples below use the Cargo build name `onesvd-rust` or `onesvd-rust.exe`.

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

Use stable Rust and Cargo with a C toolchain for bundled SQLite. On Windows, use the MSVC C++ build tools and Windows SDK.

```sh
cargo test --release --locked
cargo build --release --locked
```

The binary is in `target/release`. All browser assets are embedded at compile time. Running OneSVD requires no Node.js, separate web server or database service. See [additional tests](docs/TESTING.md) for the installer and browser checks.
