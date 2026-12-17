use serde_json::Value;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::tempdir;

fn vault(base: &Path, name: &str) -> PathBuf {
    let path = base.join(name);
    fs::create_dir(&path).unwrap();
    path
}

// Each invocation is a new process. Only sibling vaults within one test
// share cache storage, and no test can pick up the user's configured root.
fn command(root: &Path, flags: &[&str]) -> Command {
    let base = root.parent().unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_onesvd-rust"));
    cmd.current_dir(base)
        .env_remove("ONESVD_ROOT")
        .env("ONESVD_CACHE_DIR", base.join("cache"))
        .args(["hash", "--json"])
        .args(flags)
        .arg(root);
    cmd
}

fn summaries(root: &Path, flags: &[&str]) -> Vec<Value> {
    let out = command(root, flags).output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn scan(root: &Path, flags: &[&str]) -> Value {
    let mut lines = summaries(root, flags);
    assert_eq!(lines.len(), 1);
    lines.pop().unwrap()
}

fn counts(stats: &Value, hashed: u64, reused: u64, bytes: u64) {
    assert_eq!(stats["files"], hashed + reused, "{stats}");
    assert_eq!(stats["hashed_files"], hashed, "{stats}");
    assert_eq!(stats["reused_files"], reused, "{stats}");
    assert_eq!(stats["hashed_bytes"], bytes, "{stats}");
}

#[test]
fn cache_is_opt_in_persistent_and_replaced_by_verification() {
    let tmp = tempdir().unwrap();
    let root = vault(tmp.path(), "vault");
    let file = root.join("file");
    fs::write(&file, b"hello").unwrap();
    fs::write(root.join("empty"), b"").unwrap();

    let plain = scan(&root, &[]);
    assert_eq!(plain.as_object().unwrap().len(), 5);
    let cold = scan(&root, &["--cached"]);
    counts(&cold, 2, 0, 5);
    assert_eq!(cold["sha256"], plain["sha256"]);
    assert!(tmp.path().join("cache").is_dir());

    let warm = summaries(&root, &["--cached", "--repeat", "2"]);
    assert_eq!(warm.len(), 2);
    for stats in warm {
        counts(&stats, 0, 2, 0);
        assert_eq!(stats["sha256"], plain["sha256"]);
    }

    // Preserve size, identity and modification time. The default command
    // and verification still have to read the changed bytes.
    let modified = fs::metadata(&file).unwrap().modified().unwrap();
    fs::write(&file, b"world").unwrap();
    File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    let fresh = scan(&root, &[]);
    assert_ne!(fresh["sha256"], plain["sha256"]);
    let verified = summaries(&root, &["--verify", "--repeat", "2"]);
    assert_eq!(verified.len(), 2);
    for stats in &verified {
        counts(stats, 2, 0, 5);
        assert_eq!(stats["sha256"], fresh["sha256"]);
    }
    let after = scan(&root, &["--cached"]);
    counts(&after, 0, 2, 0);
    assert_eq!(after["sha256"], verified[1]["sha256"]);
    assert_eq!(after["sha256"], scan(&root, &[])["sha256"]);
    assert_eq!(fs::read_dir(&root).unwrap().count(), 2);
}

#[test]
fn edit_create_delete_and_rename_track_the_live_tree() {
    let tmp = tempdir().unwrap();
    let root = vault(tmp.path(), "vault");
    fs::write(root.join("keep"), b"unchanged").unwrap();
    fs::write(root.join("edit"), b"old").unwrap();
    fs::write(root.join("remove"), b"gone").unwrap();
    let before = scan(&root, &["--cached"]);

    fs::write(root.join("edit"), b"longer").unwrap();
    fs::remove_file(root.join("remove")).unwrap();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(root.join("sub/new"), b"new").unwrap();
    let edited = scan(&root, &["--cached"]);
    counts(&edited, 2, 1, 9);
    assert_eq!(edited["dirs"], 2);
    assert_ne!(edited["sha256"], before["sha256"]);
    assert_eq!(edited["sha256"], scan(&root, &[])["sha256"]);

    fs::rename(root.join("sub/new"), root.join("sub/renamed")).unwrap();
    let renamed = scan(&root, &["--cached"]);
    assert_eq!(renamed["sha256"], edited["sha256"]);
    counts(&scan(&root, &["--cached"]), 0, 3, 0);
}

#[test]
fn replacement_with_identical_size_and_mtime_invalidates_the_digest() {
    let tmp = tempdir().unwrap();
    let root = vault(tmp.path(), "vault");
    let target = root.join("asset");
    fs::write(&target, b"old").unwrap();
    let modified = fs::metadata(&target).unwrap().modified().unwrap();
    let before = scan(&root, &["--cached"]);

    // Keep the original file alive outside the vault so its identity cannot
    // be recycled even on filesystems with coarse timestamps.
    let replacement = tmp.path().join("replacement");
    fs::write(&replacement, b"new").unwrap();
    fs::rename(&target, tmp.path().join("original")).unwrap();
    fs::rename(replacement, &target).unwrap();
    File::options()
        .write(true)
        .open(&target)
        .unwrap()
        .set_modified(modified)
        .unwrap();
    assert_eq!(fs::metadata(&target).unwrap().modified().unwrap(), modified);
    let after = scan(&root, &["--cached"]);
    counts(&after, 1, 0, 3);
    assert_ne!(after["sha256"], before["sha256"]);
    assert_eq!(after["sha256"], scan(&root, &[])["sha256"]);
}

#[test]
fn sibling_vaults_keep_independent_caches() {
    let tmp = tempdir().unwrap();
    let a = vault(tmp.path(), "first");
    let b = vault(tmp.path(), "second");
    fs::write(a.join("file"), b"abc").unwrap();
    fs::write(b.join("file"), b"xyz").unwrap();
    let first = scan(&a, &["--cached"]);
    let second = scan(&b, &["--cached"]);
    counts(&first, 1, 0, 3);
    counts(&second, 1, 0, 3);
    assert_ne!(first["sha256"], second["sha256"]);
    for (root, expected) in [(&a, first), (&b, second)] {
        let warm = scan(root, &["--cached"]);
        counts(&warm, 0, 1, 0);
        assert_eq!(warm["sha256"], expected["sha256"]);
    }
}

#[test]
fn cached_and_verify_are_mutually_exclusive() {
    let tmp = tempdir().unwrap();
    let root = vault(tmp.path(), "vault");
    for flags in [["--cached", "--verify"], ["--verify", "--cached"]] {
        let out = command(&root, &flags).output().unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
    }
}

#[test]
fn damaged_rows_and_invalid_databases_are_rebuilt() {
    let tmp = tempdir().unwrap();
    let root = vault(tmp.path(), "vault");
    fs::write(root.join("file"), b"payload").unwrap();
    fs::write(root.join("keep"), b"other").unwrap();
    let expected = scan(&root, &["--cached"]);
    let path = fs::read_dir(tmp.path().join("cache"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute("UPDATE files SET digest=zeroblob(32) WHERE path='file'", [])
        .unwrap();
    drop(db);
    let repaired = scan(&root, &["--cached"]);
    counts(&repaired, 1, 1, 7);
    assert_eq!(expected["sha256"], repaired["sha256"]);
    counts(&scan(&root, &["--cached"]), 0, 2, 0);
    fs::write(&path, b"not a SQLite database").unwrap();
    let rebuilt = scan(&root, &["--cached"]);
    counts(&rebuilt, 2, 0, 12);
    assert_eq!(expected["sha256"], rebuilt["sha256"]);
    counts(&scan(&root, &["--cached"]), 0, 2, 0);
}

#[test]
fn unusable_cache_is_optional_and_does_not_pollute_vault() {
    let tmp = tempdir().unwrap();
    let root = vault(tmp.path(), "vault");
    fs::write(root.join("only"), b"payload").unwrap();
    let expected = scan(&root, &[]);
    for path in [root.join("cache"), root.join("only")] {
        let output = command(&root, &["--cached"])
            .env("ONESVD_CACHE_DIR", path)
            .output()
            .unwrap();
        assert!(output.status.success());
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["sha256"], expected["sha256"]);
        counts(&result, 1, 0, 7);
        assert_eq!(fs::read_dir(&root).unwrap().count(), 1);
    }
}
