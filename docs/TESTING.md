# Testing OneSVD

## Rust

Run the following from the repository root with stable Rust and the platform C toolchain. Tests that start a server use temporary directories and loopback ports.

```sh
cargo fmt --check
cargo test --release --locked
cargo build --release --locked
```

## Installer checks

The installer tests use Python 3.10 or later. Copy the executable you want to test to `bin` under the checkout. Use a freshly built executable for development or the unmodified release file when checking a published digest.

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

On both platforms a temporary loopback server provides the script and executable. The tests reject a corrupt download, then check successful installation, cache reuse, port conflicts, folder selection and live file changes. By default, the test substitutes the local executable's checksum in a temporary script. Pass `--release` to require the checksum pinned in the actual installer.

Run the Windows checks in a regular, non-elevated shell. They verify that the default source and `-Release` commands reject a non-administrator before downloading or registering a service. This check is skipped in an elevated shell. The remaining installer tests exercise `-Release` and `-Binary` with `-SessionOnly -NoPathUpdate` in an isolated profile. They check that the server survives shell exit, the CLI manages it and the access token persists across restarts. The public source build is a separate release check.

### Opt-in Windows service test

[tests/test-service.ps1](../tests/test-service.ps1) installs a real, automatically started service. Use a disposable Windows x64 VM with no OneSVD installation, saved settings or `ONESVD_*` environment variables. Run 64-bit PowerShell **as Administrator** from the repository root. Use a dedicated empty local folder and a free port.

```powershell
New-Item -ItemType Directory -Path 'C:\OneSVD-Test'
.\tests\test-service.ps1 -RunServiceTest -Binary .\target\release\onesvd-rust.exe -Dir 'C:\OneSVD-Test' -Port 50777
```

The test checks the startup type, service account, executable paths, watched folder, API health, repeat installation and CLI restart, stop and start. It unregisters its test service and checks that registration is gone. Installed files and settings remain. Revert the VM to clean up. The test checks the automatic startup setting without rebooting the machine.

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

Tag the source commit and build both executables from that revision with locked dependencies. Verify that `onesvd-rust --version` and the footer match the tag’s commit. A Git checkout and a Git archive carry the revision automatically. For a copied tree, set `ONESVD_BUILD_COMMIT` to the full source commit when building. Without revision data the footer shows `local build`.

Update the installer pins in a separate commit after building the release. Name the uncompressed files `onesvd-rust-linux-x64` and `onesvd-rust-windows-x64.exe`. Generate `SHA256SUMS.txt`, update the version in both installers and the README, and pin the Linux asset digest in `install.sh` and Windows asset digest in `$releaseHash` in `install.ps1`. Run the installer tests with `--release` on Ubuntu and in both Windows shells.

In `install.ps1`, set `$sourceCommit` to the full tagged commit and `$sourceHash` to the SHA-256 of a UTF-8 manifest of `Cargo.toml`, `Cargo.lock`, `build.rs` and every file under `src/`. Use the files from the GitHub ZIP for that commit, since Git expands the commit marker in `build.rs` during export. Sort by relative path in ordinal order with forward slashes. Each line contains the lowercase SHA-256, two spaces, the path and a single LF, including the final line.

After publication, run the Linux README command from a dedicated test folder. For a Windows check without service registration, append `-SessionOnly` to each quickstart. Verify that `-Release` installs the published EXE and the source command compiles the tagged source.

For an optional end-to-end Windows service check, use a disposable VM as above. Run each unmodified quickstart from a dedicated test folder in elevated 64-bit PowerShell. Close the installer shell. Under the same account, run `onesvd status` and `onesvd logs` in a regular terminal. Confirm the watched path in **Integrity & hash history**. Repeat the same install and verify the PID stays the same. Test `onesvd restart`, `onesvd stop` and `onesvd start`. After a planned VM reboot, verify the service started automatically without a manual start. Finish with `onesvd remove-service --port 7777` as Administrator.
