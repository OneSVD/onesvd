use std::{env, path::Path, process::Command};

// git archive substitutes this marker, including in archives built without Git.
const ARCHIVE_COMMIT: &str = "$Format:%H$";

fn valid_commit(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn git(args: &[&str]) -> Option<String> {
    let output = Command::new("git").args(args).output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn checkout_commit() -> Option<String> {
    // Never pick up an unrelated parent repository when building an extracted ZIP.
    if !Path::new(".git").exists() {
        return None;
    }
    // Watch the active ref as well as HEAD, including in linked worktrees.
    let mut paths = vec!["HEAD".to_owned(), "packed-refs".to_owned()];
    paths.extend(git(&["symbolic-ref", "-q", "HEAD"]));
    for name in paths {
        if let Some(path) = git(&["rev-parse", "--git-path", &name]) {
            if Path::new(&path).exists() {
                println!("cargo:rerun-if-changed={path}");
            }
        }
    }
    git(&["rev-parse", "--verify", "HEAD"]).filter(|sha| valid_commit(sha))
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=ONESVD_BUILD_COMMIT");
    let commit = match env::var("ONESVD_BUILD_COMMIT") {
        Ok(sha) => {
            assert!(valid_commit(&sha), "Expected a full Git commit hash");
            sha
        }
        Err(_) if valid_commit(ARCHIVE_COMMIT) => ARCHIVE_COMMIT.to_owned(),
        Err(_) => checkout_commit().unwrap_or_default(),
    };
    println!(
        "cargo:rustc-env=ONESVD_COMMIT={}",
        commit.to_ascii_lowercase()
    );
}
