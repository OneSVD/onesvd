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

Run the Windows checks in a regular, non-elevated shell. They pass installer options to skip the wizard and verify that both source and release service installs reject a non-administrator before downloading or registering a service. This check is skipped in an elevated shell. The remaining installer tests exercise `-Release` and `-Binary` with `-SessionOnly -NoPathUpdate` in an isolated profile. They check that the server survives shell exit, the CLI manages it and the access token persists across restarts. The public source build is a separate release check.

### Offline Windows setup and LAN checks

Run [tests/test-setup.ps1](../tests/test-setup.ps1) for the setup wizard and [tests/test-lan.ps1](../tests/test-lan.ps1) for subnet selection and firewall handling. These checks use simulated input in a regular Windows shell without installing a service or changing Windows Firewall.

```powershell
powershell.exe -NoProfile -File .\tests\test-setup.ps1
pwsh.exe -NoProfile -File .\tests\test-setup.ps1
powershell.exe -NoProfile -File .\tests\test-lan.ps1
pwsh.exe -NoProfile -File .\tests\test-lan.ps1
```

Check that the wizard defaults to the verified release and that `-Interactive` respects preset options. With flags and no wizard, expect a source build unless `-Release` or `-Binary` is specified. `-NonInteractive` must reject both `-Interactive` and `-PromptToken`.

The Windows Rust tests also check private subnet boundaries, adapter eligibility, ambiguous addresses and DHCP address changes using synthetic network data.

### Opt-in Windows service test

[tests/test-service.ps1](../tests/test-service.ps1) installs a real, automatically started service. Use a disposable Windows x64 VM with no OneSVD installation, saved settings or `ONESVD_*` environment variables. Run 64-bit PowerShell **as Administrator** from the repository root. Use a dedicated empty local folder and a free port.

```powershell
New-Item -ItemType Directory -Path 'C:\OneSVD-Test'
.\tests\test-service.ps1 -RunServiceTest -Binary .\target\release\onesvd-rust.exe -Dir 'C:\OneSVD-Test' -Port 50777
```

The test checks the startup type, service account, executable paths, watched folder, API health, repeat installation and CLI restart, stop and start. It unregisters its test service and checks that registration is gone. Installed files and settings remain. Revert the VM to clean up. The test checks the automatic startup setting without rebooting the machine.

### Optional end-to-end LAN checks

These checks install a real service and change Windows Firewall. Use an isolated test PC with a physical Ethernet or Wi-Fi adapter, a trusted private test network, a second device on that network and an empty vault. Start with no OneSVD installation, saved settings or `ONESVD_*` variables. Use an unused port in place of 7777 throughout. The service uses unencrypted HTTP. The first check deliberately starts with unrestricted edits, so use only disposable files on a network isolated from other users.

1. In elevated 64-bit PowerShell, append `-Release -LAN` or `-Source -LAN` to the [Windows setup command](../README.md#windows-x64). Keep the same build option throughout the test. If several networks qualify, specify the exact active network with `-Subnet`. Expect no wizard or token prompt.
2. Close the installer shell and run `onesvd status --port 7777` under the installing account. Open the loopback URL on the server and the LAN URL on the second device. Both should show the same watched folder without sign-in.
3. On the host, use **+ → Lock web changes** to set a test password. Verify that the second device can browse and download a test file, but uploading and deleting require the password.
4. Rerun the installer with `-LAN -PromptToken` and enter a test token distinct from the web changes password. Check both URLs in fresh browser sessions. Both should require the token. Repeat without `-PromptToken` and verify the token still works. Repeat with `-LAN -PromptToken` to change it and check the old token fails.
5. Rerun with `-LAN -ClearToken`. Confirm both URLs allow browsing without sign-in and the original web changes password still protects edits. Repeat with `-LAN` and check that sign-in stays off.
6. [Inspect the firewall rule](SERVICE.md#lan-access-and-windows-firewall). Expect one enabled inbound allow rule named `OneSVD-LAN-7777` for `%ProgramFiles%\OneSVD\services\7777\onesvd.exe`. Verify TCP port 7777, the selected subnet for both addresses and profile `Any`, including Public.
7. Disconnect the test adapter and confirm local access remains available. Reconnect with a different IP on the same subnet and check the new LAN URL in `onesvd status --port 7777`. After a planned reboot, check LAN access before signing in on the server.
8. Rerun without `-LAN` or `-Subnet` and with `-PromptToken`. Confirm local sign-in works, remote access stops and the firewall rule is gone. Rerun locally with `-ClearToken` and verify the sign-in requirement disappears while the web changes password remains.
9. From elevated PowerShell, run `onesvd remove-service --port 7777` and restore the test PC to its clean state. Repeat with the other build option. To test the [recommended setup](GUIDE.md#use-a-trusted-lan), start locally, set the web changes password and then enable LAN access with `-Interactive -LAN`. Verify edits require the password on the first remote visit.

## Optional browser regression tests

These checks use Node.js 22 or newer, Playwright and Chromium. They run against the Rust executable and create temporary vaults. Set `CHROME_PATH` to use a local Chromium installation. Each script also accepts a path to a different Rust executable as its first argument.

```sh
npm install --no-save --no-package-lock playwright
npx playwright install chromium
node tests/browser/test-explorer.mjs
node tests/browser/test-transfers.mjs
node tests/browser/test-web-lock.mjs
node tests/browser/test-web-lock.mjs --no-token
```

The tests cover browsing and downloads, integrity scheduling, transfer recovery across navigation and reload, and the web write lock across browser tabs.

## Release checks

Tag the source commit and build both executables from that revision with locked dependencies. Verify that `onesvd-rust --version` and the footer match the tag’s commit. A Git checkout and a Git archive carry the revision automatically. For a copied tree, set `ONESVD_BUILD_COMMIT` to the full source commit when building. Without revision data the footer shows `local build`.

Update the installer pins in a separate commit after building the release. Name the uncompressed files `onesvd-rust-linux-x64` and `onesvd-rust-windows-x64.exe`. Generate `SHA256SUMS.txt`, update the version in both installers and the README, and pin the Linux asset digest in `install.sh` and Windows asset digest in `$releaseHash` in `install.ps1`. Run the installer tests with `--release` on Ubuntu and in both Windows shells.

In `install.ps1`, set `$sourceCommit` to the full tagged commit and `$sourceHash` to the SHA-256 of a UTF-8 manifest of `Cargo.toml`, `Cargo.lock`, `build.rs` and every file under `src/`. Use the files from the GitHub ZIP for that commit, since Git expands the commit marker in `build.rs` during export. Sort by relative path in ordinal order with forward slashes. Each line contains the lowercase SHA-256, two spaces, the path and a single LF, including the final line.

After publication, run the Linux README command from a dedicated test folder. For a Windows check without service registration, append `-Release -SessionOnly` to the [setup command](../README.md#windows-x64) and verify it installs the published EXE. Stop the test instance, repeat with `-Source -SessionOnly` and verify the tagged source builds.

In a non-elevated shell, verify that the Windows installer rejects `-SessionOnly` with either `-LAN` or `-ClearToken`. Check that `-ClearToken` conflicts with `-PromptToken` and with either `ONESVD_TOKEN` or `ONESVD_TOKEN_SHA256` set in the test environment. Use disposable test values. Each conflict should fail before prompting, registering a service or changing access settings.

For an optional end-to-end Windows service check, use a disposable VM as above. Run the [setup command](../README.md#windows-x64) without options from a dedicated test folder in elevated 64-bit PowerShell. Accept the wizard defaults. Verify the release EXE serves the current folder locally on port 7777 without sign-in. Close the installer shell. Under the same account, run `onesvd status` and `onesvd logs` in a regular terminal. Confirm the watched path in **Integrity & hash history**. Repeat the same install and verify the PID stays the same. Test `onesvd restart`, `onesvd stop` and `onesvd start`. After a planned VM reboot, verify the service started automatically without a manual start. Finish with `onesvd remove-service --port 7777` as Administrator.
