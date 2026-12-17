# Testing OneSVD

## Rust

Run the following from the repository root with stable Rust and the platform C toolchain. Tests that start a server use temporary directories and loopback ports.

```sh
cargo fmt --check
cargo test --release --locked
cargo build --release --locked
```

## Installer checks

The installer tests use Python 3.10 or later. Copy the executable you want to test to `bin` under the checkout. Use a freshly built executable for development or the unmodified Linux release file when checking a published digest.

**Ubuntu**

```sh
mkdir -p bin
cp target/release/onesvd-rust bin/
python3 tests/test-install.py
```

**Windows PowerShell 5.1 and PowerShell 7**

```powershell
New-Item -ItemType Directory -Path bin -Force
Copy-Item -LiteralPath .\target\release\onesvd-rust.exe -Destination .\bin
python tests/test-install.py
python tests/test-install.py --powershell powershell.exe
```

On Windows the tests install a local build with `-Binary` and `-NoPathUpdate` in an isolated profile. They check that the server survives the shell, the CLI manages it, and reinstalling keeps its PID and executable. The public source build is a separate release check.

On Ubuntu the test serves the installer and binary from a temporary loopback server. It checks a bad download, a missing folder, an initial install, a repeated launch, port conflicts, folder selection and a live file change. The default test substitutes the local build's checksum in a temporary script. Pass `--release` to require the checksum pinned in the actual installer.

## Optional browser regression tests

These checks use Node.js 22 or newer, Playwright and Chromium. They run against the Rust executable and create temporary vaults. Set `CHROME_PATH` to use a local Chromium installation. Each script also accepts a path to a different Rust executable as its first argument.

```sh
npm install --no-save --no-package-lock playwright
npx playwright install chromium
node tests/browser/test-explorer.mjs
node tests/browser/test-transfers.mjs
node tests/browser/test-web-lock.mjs
```

The tests cover browsing and downloads, integrity scheduling, transfer recovery across navigation and reload, and the web write lock across browser tabs.

## Release checks

Build from the same source and locked dependencies on both platforms. Name the uncompressed files `onesvd-rust-linux-x64` and `onesvd-rust-windows-x64.exe`. Generate `SHA256SUMS.txt`, update the version in both installers and the README, and pin the Linux asset digest in `install.sh`. Run the Ubuntu installer test with `--release` and the Windows tests in both shells.

For `install.ps1`, set `$sourceHash` to the SHA-256 of a UTF-8 manifest of the tagged `Cargo.toml`, `Cargo.lock` and every file under `src/`. Use the committed bytes. Sort by relative path in ordinal order with forward slashes. Each line contains the lowercase SHA-256, two spaces, the path and a single LF, including the final line.

After publication, repeat both README commands from a dedicated test folder. On Windows, verify the first run compiles the tagged source, close PowerShell and use `onesvd status` and `onesvd logs` from a new terminal. Confirm the watched path in **Integrity & hash history**, check that a repeat run keeps the same PID, then test `onesvd restart`, `onesvd stop` and `onesvd start`.
