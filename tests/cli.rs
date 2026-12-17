use serde_json::Value;
use std::{fs, process::Command};
use tempfile::tempdir;

const ROOT: &str = "a7714b14e55f7fbfc19131515793dda1ffc3b99831c4f7fcf2ce166efaa9d1ec";
const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

fn command() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_onesvd-rust"));
    cmd.env_remove("ONESVD_ROOT");
    cmd
}

fn output(cmd: &mut Command) -> String {
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn readme_vector_and_nested_wire_order() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    assert_eq!(output(command().arg("hash").arg(root)).trim(), EMPTY);
    fs::create_dir(root.join("empty")).unwrap();
    fs::write(root.join("file"), b"hello").unwrap();
    assert_eq!(output(command().arg("hash").arg(root)).trim(), ROOT);
    let line = output(command().args(["hash", "--tree"]).arg(root));
    let tree: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(tree["path"], ".");
    assert_eq!(tree["type"], "directory");
    assert_eq!(tree["sha256"], ROOT);
    assert_eq!(tree["children"][0]["name"], "file");
    assert_eq!(tree["children"][0]["size"], 5);
    assert_eq!(tree["children"][1]["sha256"], EMPTY);
    assert!(tree["children"][1].get("children").is_none());
}

#[test]
fn every_repeat_has_one_summary_and_no_tree() {
    let dir = tempdir().unwrap();
    fs::create_dir(dir.path().join("empty")).unwrap();
    fs::write(dir.path().join("new name"), b"hello").unwrap();
    let lines = output(
        command()
            .env("ONESVD_ROOT", dir.path())
            .args(["hash", "--json", "--repeat", "3", "--jobs=1"]),
    );
    assert_eq!(lines.lines().count(), 3);
    for line in lines.lines() {
        let stats: Value = serde_json::from_str(line).unwrap();
        assert_eq!(stats.as_object().unwrap().len(), 5);
        assert_eq!(stats["sha256"], ROOT);
        assert_eq!(stats["files"], 1);
        assert_eq!(stats["dirs"], 2);
        assert_eq!(stats["bytes"], 5);
        assert!(stats["elapsed_ns"].as_u64().unwrap() > 0);
    }
}

#[test]
fn invalid_flags_and_paths_do_not_print_digests() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("file");
    fs::write(&path, b"hello").unwrap();
    for flags in [
        ["--jobs", "0"],
        ["--jobs", "65"],
        ["--repeat", "0"],
        ["--json", "--tree"],
    ] {
        let out = command()
            .arg("hash")
            .args(flags)
            .arg(dir.path())
            .output()
            .unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
    }
    for p in [path, dir.path().join("missing")] {
        let out = command().arg("hash").arg(p).output().unwrap();
        assert!(!out.status.success() && out.stdout.is_empty());
    }
}
