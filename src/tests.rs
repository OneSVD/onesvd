use crate::{tree::scan, Shared};
use sha2::{Digest, Sha256};
use std::{collections::HashSet, fs, time::Duration};
use tempfile::tempdir;

#[tokio::test]
async fn verified_upload_seeds_watcher_but_full_check_ignores_it() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let shared = Shared::start(root.clone(), 2).unwrap();
    let mut feed = shared.subscribe();
    let timeout = Duration::from_secs(5);
    tokio::time::timeout(timeout, feed.wait_for(|s| s.version > 0))
        .await
        .unwrap()
        .unwrap();
    let dest = root.join("published");
    fs::write(&dest, b"new").unwrap();
    let handle = fs::File::open(&dest).unwrap();
    let meta = handle.metadata().unwrap();
    let identity = crate::identity::opened(&handle, &meta).unwrap();
    let digest = hex::encode(Sha256::digest(b"new"));
    shared.uploaded(
        dest.clone(),
        digest.clone(),
        3,
        meta.modified().unwrap(),
        identity.clone(),
    );
    let published = tokio::time::timeout(timeout, feed.wait_for(|s| s.files == 1))
        .await
        .unwrap()
        .unwrap()
        .clone();
    assert_eq!(published.hashed_bytes, 0, "watcher reread an uploaded file");
    assert_eq!(published.root.children[0].sha256, digest);
    // A late filesystem replacement with the same length and mtime cannot
    // inherit the digest of the old handle.
    fs::rename(&dest, root.join("other")).unwrap();
    fs::write(&dest, b"bad").unwrap();
    fs::File::options()
        .write(true)
        .open(&dest)
        .unwrap()
        .set_modified(meta.modified().unwrap())
        .unwrap();
    shared.uploaded(dest.clone(), digest, 3, meta.modified().unwrap(), identity);
    let edited = tokio::time::timeout(timeout, feed.wait_for(|s| s.files == 2))
        .await
        .unwrap()
        .unwrap()
        .clone();
    let actual = edited
        .root
        .children
        .iter()
        .find(|n| n.name == "published")
        .unwrap();
    assert_eq!(actual.sha256, hex::encode(Sha256::digest(b"bad")));
    assert_eq!(shared.integrity().summary()["alerts"], 1);
    let report = shared.integrity().report("published", true, 0).unwrap();
    assert_eq!(report["changes"][0]["kind"], "Hash mismatch");
    shared
        .integrity()
        .acknowledge(report["changes"][0]["id"].as_u64().unwrap())
        .unwrap();
    assert_eq!(shared.integrity().summary()["alerts"], 0);
    shared.verify_now();
    tokio::time::timeout(timeout, async {
        loop {
            let check = shared.integrity().report("", false, 0).unwrap();
            if check["checks"][0]["full"] == true && check["checks"][0]["files"] == 2 {
                assert_eq!(check["checks"][0]["root"], edited.root.sha256);
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    })
    .await
    .unwrap();
}

#[test]
fn duplicate_and_multibuffer_files_in_nested_directory() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let sub = root.join("nested");
    fs::create_dir(&sub).unwrap();
    let data: Vec<u8> = (0..(2 << 20) + 3).map(|i| i as u8).collect();
    for name in ["z", "a"] {
        fs::write(sub.join(name), &data).unwrap();
    }
    let file = hex::encode(Sha256::digest(&data));
    let dir = hex::encode(Sha256::digest(format!("{file}{file}")));
    let expected = hex::encode(Sha256::digest(dir));
    for jobs in [1, 4] {
        let snapshot = scan(root, jobs, None, &HashSet::new(), None).unwrap();
        assert_eq!(snapshot.root.sha256, expected);
        assert_eq!(snapshot.root.children[0].children[0].path, "nested/a");
        assert_eq!(snapshot.root.children[0].children[1].path, "nested/z");
        assert_eq!(snapshot.files, 2);
        assert_eq!(snapshot.bytes, 2 * data.len() as u64);
    }
}

#[test]
fn watcher_hints_invalidate_unchanged_metadata_and_cli_never_reuses_it() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    let path = root.join("file");
    fs::write(&path, b"aaaa").unwrap();
    let original = fs::metadata(&path).unwrap().modified().unwrap();
    let first = scan(root, 2, None, &HashSet::new(), None).unwrap();
    fs::write(&path, b"bbbb").unwrap();
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(original)
        .unwrap();
    let cached = scan(root, 2, Some(&first), &HashSet::new(), None).unwrap();
    assert_eq!(cached.root, first.root);
    let changed = scan(root, 2, Some(&first), &HashSet::from([path]), None).unwrap();
    assert_ne!(changed.root.sha256, first.root.sha256);
    let fresh = scan(root, 2, None, &HashSet::new(), None).unwrap();
    assert_eq!(fresh.root, changed.root);
}

#[cfg(unix)]
#[test]
fn symbolic_links_are_ignored_including_cycles() {
    let tmp = tempdir().unwrap();
    let root = tmp.path();
    std::os::unix::fs::symlink(root, root.join("cycle")).unwrap();
    std::os::unix::fs::symlink("missing", root.join("broken")).unwrap();
    let snapshot = scan(root, 1, None, &HashSet::new(), None).unwrap();
    assert_eq!((snapshot.files, snapshot.dirs), (0, 1));
}

#[tokio::test]
async fn renaming_and_deleting_publish_new_versions() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    fs::write(root.join("first"), b"one").unwrap();
    let shared = Shared::start(root.clone(), 2).unwrap();
    let mut feed = shared.subscribe();
    let limit = Duration::from_secs(5);
    let first = tokio::time::timeout(limit, feed.wait_for(|s| s.version > 0))
        .await
        .unwrap()
        .unwrap()
        .clone();
    fs::rename(root.join("first"), root.join("second")).unwrap();
    shared.refresh();
    let renamed = tokio::time::timeout(limit, feed.wait_for(|s| s.version > first.version))
        .await
        .unwrap()
        .unwrap()
        .clone();
    assert_eq!(first.root.sha256, renamed.root.sha256);
    assert_eq!(renamed.root.children[0].path, "second");
    fs::remove_file(root.join("second")).unwrap();
    shared.refresh();
    let empty = tokio::time::timeout(limit, feed.wait_for(|s| s.version > renamed.version))
        .await
        .unwrap()
        .unwrap()
        .clone();
    assert_eq!(empty.files, 0);
    assert!(empty.root.children.is_empty());
}
