# OneSVD benchmarks on Windows x64

[View the benchmark graphs](../README.md#benchmarks). To regenerate them from the CSV files, run `python benchmarks/charts.py` from the repository root with Python 3. No extra packages are required.

The pre-release Rust build scanned **16 × 32 MiB in 73.79 ms** with four readers and **289.76 ms** with one. Parallel readers can work on separate files. A single 512 MiB file still needs one ordered SHA-256 stream.

## Pre-release Rust build

The benchmark used the application code prepared for release. The published binaries are built separately with local build paths removed. Use the release checksums to verify downloads.

Each row shows eight fresh processes after one warm-up. The scan timer covers discovery, metadata, reading all file contents and computing the Merkle root. The command timer also includes process launch, JSON output and exit. All times are milliseconds.

| Workload | Readers | Median scan | Scan range | Median command |
| --- | ---: | ---: | ---: | ---: |
| 4,096 × 4 KiB | 4 | 65.19 | 60.54–94.70 | 88.80 |
| 16 × 32 MiB | 4 | 73.79 | 71.65–114.37 | 93.54 |
| 16 × 32 MiB | 1 | 289.76 | 267.30–310.03 | 311.97 |
| 1 × 512 MiB | 4 | 265.36 | 261.88–324.44 | 298.00 |
| 1,089 mixed files, 97 directories | 4 | 41.45 | 39.15–44.12 | 65.12 |

### Reusing saved hashes

Each pair started a fresh process with `hash --verify`, followed by a fresh process with `hash --cached` on the same unchanged directory. The first pair warmed the cache. The next eight pairs used four readers and included the database work in the scan timer.

| Workload | Median verification | Median cached scan | File bytes hashed on cached scan |
| --- | ---: | ---: | ---: |
| 16 × 32 MiB | 81.24 ms | 1.71 ms | 0 |
| 1 × 512 MiB | 287.45 ms | 1.33 ms | 0 |

The cached scan checks file identity and metadata, reuses saved digests and rebuilds the tree. Use `--verify` when every byte needs to be checked. These are CLI scan times. Server startup and page rendering have separate costs.

All [40 full scans](rust-release.csv) and [32 verification and cache scans](rust-cache.csv) matched the independent Python `hashlib` reference for the root digest, file count, directory count and byte count.

### Measure a local folder

Run these commands with the same folder and user account. Compare `sha256`, `elapsed_ns` and, for the last two commands, `hashed_bytes` and `reused_files`. Divide nanoseconds by 1,000,000 for milliseconds.

```powershell
.\onesvd-rust.exe hash --jobs 4 --json "D:\Data"
.\onesvd-rust.exe hash --jobs 4 --json --verify "D:\Data"
.\onesvd-rust.exe hash --jobs 4 --json --cached "D:\Data"
```

## Earlier Rust, Go and command-line comparisons

These older builds predate the Rust-rendered interface. Compare columns within each experiment. The pre-release measurements above came from a separate run, so the difference cannot be attributed to a code change.

| Workload | Rust scan | Go scan | Rust command | Go command | Bash/Python verifier |
| --- | ---: | ---: | ---: | ---: | ---: |
| 4,096 × 4 KiB | 95.43 | 106.07 | 122.24 | 155.52 | 2,142.52 |
| 16 × 32 MiB | 94.10 | 95.43 | 158.83 | 149.00 | 742.49 |
| 1 × 512 MiB | 359.47 | 374.55 | 329.04 | 347.36 | 520.67 |
| Mixed tree | 51.80 | 60.58 | 213.85 | 236.36 | 1,105.15 |

The first two columns came from the [scan experiment](trials.csv). The last three came from a **separate [whole-command experiment](cli-trials.csv)**. Both used medians in milliseconds, eight measured runs and four readers for OneSVD. The verifier ran serially in Git Bash with Python 3.11.9. All three commands produced the same directory root. On small files the verifier took 17.5 times as long as Rust. On the medium files Go finished the command sooner.

### File checksum tools

The following commands produced one SHA-256 per file. OneSVD also sorts child digests and hashes their concatenated lowercase hexadecimal text at every directory, including empty directories. The output differs even for a folder containing one file.

| Workload | PowerShell Get-FileHash | GNU sha256sum | MSYS OpenSSL | CertUtil |
| --- | ---: | ---: | ---: | ---: |
| 4,096 × 4 KiB | 1,285.98 | 1,259.39 | 1,175.56 | — |
| 16 × 32 MiB | 1,363.45 | 1,656.82 | 1,800.66 | — |
| 1 × 512 MiB | 960.25 | 1,227.37 | 1,569.40 | 645.63 |
| Mixed tree | 1,103.05 | 789.60 | 837.75 | — |

These medians include process launch and output. PowerShell 7.6.9 and the Git for Windows utilities discovered files for multi-file runs. In a [separate test with filenames supplied](direct-trials.csv), four native Windows OpenSSL processes took 225.53 ms for 16 × 32 MiB. Rust took 147.58 ms and Go took 148.12 ms to scan the folder and compute the root in that experiment. Across both CLI experiments, all 176 directory roots and 152 sets of file digests matched the reference, including duplicate digests.

### Live changes

In a folder of 1,024 files, overwriting one 4 KiB file took a median **165.83 ms in Rust** and **160.17 ms in Go** to deliver the expected new root over WebSocket. Each build had [eight timed edits](watch.csv). This includes a 150 ms batching delay and excludes browser rendering.

## Conditions and build identifiers

Windows x64, AMD Ryzen 5 7600X, 12 logical processors, local temporary storage and a warm OS filesystem cache. The deterministic mixed tree contains about 99 MiB, including a 64 MiB file, 32 one-MiB files, duplicate contents, Unicode paths, empty files and empty folders. Results can vary with background activity, storage and filesystem caching. These tests did not measure cold disks, network volumes or Linux.

| Windows executable | SHA-256 |
| --- | --- |
| Pre-release Rust | `8da7cb6cb0288447c81fa5c399c7db0fa71f08789cf7dc4a84af9ea6de5ae3ae` |
| Earlier Rust | `f4c684f042901342491885229755833a0d061caf16219c13a41c2e44c23f69f7` |
| Earlier Go | `a3800b307e884b239b8d040641fb65d74215f6f87cd4139f603a3e66e4b6f297` |
