//! Vault-wide queries use an immutable snapshot. Writes resolve every component
//! against the live filesystem and share the upload publication lock.
use super::*;
use crate::Node;
use axum::{extract::FromRequest, Form};
use serde::Deserialize;
use std::io::Seek;
use tokio::fs;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

mod bin;
pub(super) use bin::recycle;

pub(super) fn routes() -> Router<App> {
    Router::new()
        .route("/api/search", get(search))
        .route("/api/duplicates", get(duplicates))
        .route("/api/trash", get(bin::list).post(bin::trash))
        .route("/api/restore", post(bin::restore))
        .route("/api/purge", post(bin::purge))
        .route("/api/move", post(move_item))
        .route("/api/zip", post(zip_selection))
        .route("/preview", get(files::file))
        .route("/preview/{*path}", get(files::file))
}

const PAGE: usize = 60;
fn offset(params: &Params) -> usize {
    params
        .get("offset")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0)
}

fn visit<'a>(node: &'a Node, f: &mut impl FnMut(&'a Node)) {
    for n in &node.children {
        f(n);
        visit(n, f);
    }
}

fn query(root: &Node, params: &Params) -> Value {
    let skip = offset(params);
    let text = params
        .get("q")
        .map(|s| s.trim().to_lowercase())
        .unwrap_or_default();
    let sha = params.get("sha");
    let mut found = Vec::new();
    let mut count = 0;
    visit(root, &mut |n| {
        if params.get("kind").is_some_and(|kind| kind != n.kind)
            || sha.is_some_and(|s| s != &n.sha256)
            || !(text.is_empty()
                || n.sha256.contains(&text)
                || n.path.to_lowercase().contains(&text))
        {
            return;
        }
        if count >= skip && found.len() < PAGE {
            found.push(json!({"path":n.path,"name":n.name,"type":n.kind,
                "size":n.size,"sha256":n.sha256,"mtime":n.mtime}));
        }
        count += 1;
    });
    json!({"items":found,"total":count})
}

fn groups(root: &Node, skip: usize) -> Value {
    let mut hashes = HashMap::<&str, (&Node, u64)>::new();
    visit(root, &mut |n| {
        if n.kind == "file" {
            hashes.entry(&n.sha256).or_insert((n, 0)).1 += 1;
        }
    });
    let mut copies = hashes
        .into_values()
        .filter(|(_, n)| *n > 1)
        .collect::<Vec<_>>();
    let redundant = |(node, count): &(&Node, u64)| node.size.saturating_mul(count - 1);
    copies.sort_unstable_by(|a, b| {
        redundant(b)
            .cmp(&redundant(a))
            .then_with(|| a.0.path.cmp(&b.0.path))
    });
    let bytes = copies.iter().map(redundant).sum::<u64>();
    let total = copies.len();
    let items = copies
        .into_iter()
        .skip(skip)
        .take(PAGE)
        .map(|(n, count)| json!({"sha256":n.sha256,"count":count,"size":n.size,"path":n.path}))
        .collect::<Vec<_>>();
    json!({"items":items,"total":total,"duplicate_bytes":bytes})
}

async fn search(State(app): State<App>, Query(params): Query<Params>) -> Result<Json<Value>> {
    let snapshot = app.shared.snapshot();
    tokio::task::spawn_blocking(move || Json(query(&snapshot.root, &params)))
        .await
        .map_err(|e| io::Error::other(e).into())
}

async fn duplicates(State(app): State<App>, Query(params): Query<Params>) -> Result<Json<Value>> {
    let snapshot = app.shared.snapshot();
    tokio::task::spawn_blocking(move || Json(groups(&snapshot.root, offset(&params))))
        .await
        .map_err(|e| io::Error::other(e).into())
}

#[derive(Deserialize)]
struct Selection {
    paths: Vec<String>,
    duplicate_sha: Option<String>,
}

// Selecting both a folder and one of its children includes that child once.
async fn selection(root: &Path, paths: &[String]) -> Result<Vec<(String, PathBuf)>> {
    if paths.is_empty() || paths.len() > 1000 {
        return Err(bad("select between 1 and 1,000 entries"));
    }
    let mut paths = paths.iter().collect::<Vec<_>>();
    paths.sort_unstable();
    let mut items = Vec::<(String, PathBuf)>::new();
    for rel in paths {
        if rel == "." || rel.is_empty() {
            return Err(bad("cannot select the vault root"));
        }
        let full = files::resolve(root, rel, false).await?;
        if !items.iter().any(|(_, p)| full.starts_with(p)) {
            items.push((rel.to_owned(), full));
        }
    }
    Ok(items)
}

async fn zip_selection(State(app): State<App>, req: Request) -> Result<Response> {
    // Native form downloads can stream into the download manager without
    // retaining the whole archive in browser memory. Also accept JSON clients.
    let selected: Selection = if req
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"application/json"))
    {
        Json::<Selection>::from_request(req, &app)
            .await
            .map_err(|_| bad("invalid selection"))?
            .0
    } else {
        let Form(form) = Form::<Params>::from_request(req, &app)
            .await
            .map_err(|_| bad("invalid form"))?;
        serde_json::from_str(
            form.get("selection")
                .ok_or_else(|| bad("missing selection"))?,
        )
        .map_err(|_| bad("invalid selection"))?
    };
    let paths = selection(&app.root, &selected.paths).await?;
    let output = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let mut zip = ZipWriter::new(tempfile::tempfile()?);
        for (rel, path) in paths {
            let meta = std::fs::symlink_metadata(&path)?;
            if files::link(&meta) {
                return Err(io::Error::other("link in selection"));
            }
            if meta.is_dir() {
                files::add_folder(&mut zip, &path, &rel)?;
            } else if meta.is_file() {
                zip.start_file(
                    rel,
                    SimpleFileOptions::default()
                        .compression_method(CompressionMethod::Stored)
                        .large_file(meta.len() >= u32::MAX as u64),
                )?;
                io::copy(&mut std::fs::File::open(path)?, &mut zip)?;
            }
        }
        let mut output = zip.finish()?;
        output.rewind()?;
        Ok(output)
    })
    .await
    .map_err(io::Error::other)??;
    files::stream(
        fs::File::from_std(output),
        "application/zip",
        "OneSVD-selection.zip",
    )
    .await
}

#[derive(Deserialize)]
struct Move {
    path: String,
    to: String,
}

async fn move_item(State(app): State<App>, Json(item): Json<Move>) -> Result<Json<Value>> {
    let _guard = app.uploads.publishing.lock().await;
    let src = files::resolve(&app.root, &item.path, false).await?;
    let dest = files::resolve(&app.root, &item.to, true).await?;
    if src == app.root || dest == app.root || dest.starts_with(&src) {
        return Err(bad(
            "choose a different destination outside the selected item",
        ));
    }
    if !fs::metadata(dest.parent().unwrap())
        .await
        .map(|m| m.is_dir())
        .unwrap_or(false)
    {
        return Err(bad("choose an existing destination folder"));
    }
    move_new(&src, &dest).await?;
    app.uploads.moved(&src, &dest);
    app.shared.refresh();
    app.event(format!("Moved · {} → {}", item.path, item.to));
    Ok(Json(json!({"ok":true,"path":item.to})))
}

async fn move_new(src: &Path, dest: &Path) -> Result<()> {
    let (src, dest) = (src.to_owned(), dest.to_owned());
    let result = tokio::task::spawn_blocking(move || rename_new(&src, &dest))
        .await
        .map_err(io::Error::other)?;
    match result {
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            Err(Error(StatusCode::CONFLICT, "that name is already in use"))
        }
        other => other.map_err(Error::from),
    }
}

// Keep an external writer from being overwritten between validation and rename.
#[cfg(windows)]
fn rename_new(src: &Path, dest: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let (from, to) = (wide(src), wide(dest));
    // SAFETY: both buffers contain NUL-terminated paths and live through the call.
    if unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), 0) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn rename_new(src: &Path, dest: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    let from = CString::new(src.as_os_str().as_bytes())?;
    let to = CString::new(dest.as_os_str().as_bytes())?;
    // SAFETY: the C strings live through the call. Both paths are absolute.
    if unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "linux")))]
fn rename_new(src: &Path, dest: &Path) -> io::Result<()> {
    if dest.try_exists()? {
        return Err(io::ErrorKind::AlreadyExists.into());
    }
    std::fs::rename(src, dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn global_matches_duplicates_and_nested_selection() {
        let tmp = tempfile::tempdir().unwrap();
        let sub = tmp.path().join("資料");
        fs::create_dir(&sub).await.unwrap();
        fs::write(sub.join("My File"), b"x").await.unwrap();
        fs::write(tmp.path().join("copy"), b"x").await.unwrap();
        let tree = crate::tree::scan(tmp.path(), 1, None, &Default::default(), None).unwrap();
        let hits = query(
            &tree.root,
            &Params::from([("q".to_owned(), "my file".to_owned())]),
        );
        assert_eq!(hits["items"][0]["path"], "資料/My File");
        let summary = groups(&tree.root, 0);
        assert_eq!(summary["total"], 1);
        assert_eq!(summary["items"][0]["count"], 2);
        assert_eq!(summary["duplicate_bytes"], 1);
        assert_eq!(
            selection(
                tmp.path(),
                &["資料/My File".into(), "資料".into(), "copy".into()]
            )
            .await
            .unwrap()
            .len(),
            2
        );
        assert!(selection(tmp.path(), &[".".into()]).await.is_err());
        assert!(selection(tmp.path(), &["../file".into()]).await.is_err());
    }
}
