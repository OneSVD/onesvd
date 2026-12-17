use super::*;
use std::io::Seek;
use tokio::fs::{self, File};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio_util::io::ReaderStream;
use zip::{write::SimpleFileOptions, CompressionMethod, ZipWriter};

pub(super) fn component(name: &str) -> Result<()> {
    if matches!(name, "" | "." | "..")
        || name.contains(['/', '\\', ':', '\0', '\r', '\n'])
        || name.ends_with(['.', ' '])
    {
        return Err(bad("invalid name"));
    }
    #[cfg(windows)]
    {
        let stem = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        let device = matches!(
            stem.as_str(),
            "CON" | "AUX" | "NUL" | "PRN" | "CONIN$" | "CONOUT$"
        ) || ["COM", "LPT"].iter().any(|prefix| {
            stem.strip_prefix(*prefix)
                .is_some_and(|s| s.chars().count() == 1 && "0123456789¹²³".contains(s))
        });
        if device
            || name.contains(['<', '>', '"', '|', '?', '*'])
            || name.chars().any(char::is_control)
        {
            return Err(bad("invalid Windows name"));
        }
    }
    Ok(())
}

pub(super) fn link(meta: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return true;
        } // reparse point, including junctions
    }
    meta.is_symlink()
}

// The wire format uses "/" on every platform. Reject ambiguous segments rather
// than rewriting filenames. Check each existing ancestor before creating any.
pub(super) async fn resolve(root: &Path, rel: &str, allow_missing: bool) -> Result<PathBuf> {
    let metadata = fs::symlink_metadata(root).await?;
    if link(&metadata) || !metadata.is_dir() {
        return Err(bad("invalid root"));
    }
    if rel.is_empty() || rel == "." {
        return Ok(root.to_owned());
    }
    let mut path = root.to_owned();
    for name in rel.split('/') {
        component(name)?;
        path.push(name);
        match fs::symlink_metadata(&path).await {
            Ok(meta) if link(&meta) || !(meta.is_file() || meta.is_dir()) => {
                return Err(bad("unsupported file type"));
            }
            Ok(_) => {}
            Err(e) if allow_missing && e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    if !path.starts_with(root) {
        return Err(bad("invalid path"));
    }
    Ok(path)
}

pub(super) async fn mkdir(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    let rel = params.get("dir").ok_or_else(|| bad("missing dir"))?;
    let path = resolve(&app.root, rel, true).await?;
    if path == app.root {
        return Err(bad("invalid dir"));
    }
    fs::create_dir_all(path).await?;
    app.shared.refresh();
    app.event(format!("Created folder · {rel}"));
    Ok(Json(json!({"ok":true,"dir":rel})))
}

pub(super) async fn delete(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    let rel = params.get("path").ok_or_else(|| bad("missing path"))?;
    let ids = manage::recycle(&app, &[rel.to_owned()]).await?;
    Ok(Json(json!({"ok":true,"id":ids[0]})))
}

pub(super) fn disposition(kind: &str, name: &str) -> String {
    let mut fallback = String::new();
    let mut encoded = String::new();
    for b in name.bytes() {
        if b.is_ascii_alphanumeric() || b"._-".contains(&b) {
            fallback.push(b as char);
            encoded.push(b as char);
        } else {
            fallback.push(if b" ()+&,".contains(&b) {
                b as char
            } else {
                '_'
            });
            encoded.push_str(&format!("%{b:02X}"));
        }
    }
    format!("{kind}; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

// A single inclusive range, including prefix and suffix requests from media players.
fn byte_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let last = size.checked_sub(1)?;
    let (a, b) = value.strip_prefix("bytes=")?.split_once('-')?;
    if a.is_empty() {
        let suffix = b.parse::<u64>().ok()?;
        return (suffix > 0).then_some((size.saturating_sub(suffix), last));
    }
    let start = a.parse::<u64>().ok()?;
    let end = if b.is_empty() {
        last
    } else {
        last.min(b.parse().ok()?)
    };
    (start <= end).then_some((start, end))
}

pub(super) async fn stream(file: File, mime: &str, name: &str) -> Result<Response> {
    serve_bytes(file, mime, disposition("attachment", name), None, false).await
}

async fn serve_bytes(
    mut file: File,
    mime: &str,
    content_disposition: String,
    range: Option<&header::HeaderValue>,
    pdf_frame: bool,
) -> Result<Response> {
    let size = file.metadata().await?.len();
    let mut response = Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header(header::CONTENT_DISPOSITION, content_disposition)
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::CACHE_CONTROL, "private, no-store")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    let length = if let Some(raw) = range {
        let Some((first, last)) = raw.to_str().ok().and_then(|s| byte_range(s, size)) else {
            return Ok((
                StatusCode::RANGE_NOT_SATISFIABLE,
                [(header::CONTENT_RANGE, format!("bytes */{size}"))],
            )
                .into_response());
        };
        file.seek(std::io::SeekFrom::Start(first)).await?;
        response = response.status(StatusCode::PARTIAL_CONTENT).header(
            header::CONTENT_RANGE,
            format!("bytes {first}-{last}/{size}"),
        );
        last - first + 1
    } else {
        size
    };
    response = response.header(header::CONTENT_LENGTH, length);
    if pdf_frame {
        response = response
            .header(header::X_FRAME_OPTIONS, "SAMEORIGIN")
            .header(
                header::CONTENT_SECURITY_POLICY,
                "default-src 'none'; frame-ancestors 'self'; object-src 'self'",
            );
    } else {
        response = response.header(header::CONTENT_SECURITY_POLICY,
            "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; media-src 'self'");
    }
    let body = Body::from_stream(ReaderStream::with_capacity(file.take(length), 256 << 10));
    response
        .body(body)
        .map_err(|_| bad("invalid response headers"))
}

pub(super) async fn file(
    State(app): State<App>,
    uri: axum::http::Uri,
    headers: HeaderMap,
    axum::extract::Path(route): axum::extract::Path<Params>,
    Query(params): Query<Params>,
) -> Result<Response> {
    // New links end in the filename for browsers that use the URL when saving.
    // Keep accepting the original query links from bookmarks and exports.
    let rel = route
        .get("path")
        .or_else(|| params.get("path"))
        .ok_or_else(|| bad("missing path"))?;
    let path = resolve(&app.root, rel, false).await?;
    if !fs::metadata(&path).await?.is_file() {
        return Err(bad("use /zip for directories"));
    }
    let mut file = File::open(&path).await?;
    let range = headers.get(header::RANGE);
    let name = rel.rsplit('/').next().unwrap_or(rel);
    if uri.path() == "/download" {
        serve_bytes(
            file,
            "application/octet-stream",
            disposition("attachment", name),
            range,
            false,
        )
        .await
    } else {
        let mime = mime_guess::from_path(path).first_or_octet_stream();
        let preview = uri.path() == "/preview" || uri.path().starts_with("/preview/");
        if preview {
            match mime.as_ref() {
                "image/jpeg" | "image/png" | "image/gif" | "image/webp" | "image/avif"
                | "image/bmp" | "video/mp4" | "video/webm" | "video/quicktime" | "video/ogg" => {}
                "application/pdf" => {
                    let mut signature = [0; 5];
                    if file.read_exact(&mut signature).await.is_err() || &signature != b"%PDF-" {
                        return Err(bad("invalid PDF"));
                    }
                    file.rewind().await?;
                }
                _ => {
                    return Err(Error(
                        StatusCode::UNSUPPORTED_MEDIA_TYPE,
                        "preview unavailable",
                    ))
                }
            }
        }
        serve_bytes(
            file,
            mime.as_ref(),
            disposition("inline", name),
            range,
            preview && mime.as_ref() == "application/pdf",
        )
        .await
    }
}

pub(super) fn add_folder(
    zip: &mut ZipWriter<std::fs::File>,
    dir: &Path,
    prefix: &str,
) -> io::Result<()> {
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    zip.add_directory(format!("{prefix}/"), options)?;
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)?;
        if link(&meta) {
            continue;
        }
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| io::Error::other("non-UTF-8 name"))?;
        component(name).map_err(|_| io::Error::other("invalid ZIP name"))?;
        let arcpath = format!("{prefix}/{name}");
        if meta.is_dir() {
            add_folder(zip, &path, &arcpath)?;
        } else if meta.is_file() {
            zip.start_file(arcpath, options.large_file(meta.len() >= u32::MAX as u64))?;
            io::copy(&mut std::fs::File::open(path)?, zip)?;
        }
    }
    Ok(())
}

pub(super) async fn archive(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Response> {
    let rel = params.get("path").map_or(".", String::as_str);
    let path = resolve(&app.root, rel, false).await?;
    if !fs::metadata(&path).await?.is_dir() {
        return Err(bad("not a directory"));
    }
    let folder = if path == app.root {
        "onesvd".to_string()
    } else {
        path.file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("onesvd")
            .to_string()
    };
    let filename = format!("{folder}.zip");
    // The ZIP writer needs seekable output. Keep the archive off the async
    // runtime and seek back to stream it from an anonymous temporary file.
    let output = tokio::task::spawn_blocking(move || -> io::Result<_> {
        let mut zip = ZipWriter::new(tempfile::tempfile()?);
        add_folder(&mut zip, &path, &folder)?;
        let mut file = zip.finish()?;
        file.rewind()?;
        Ok(file)
    })
    .await
    .map_err(io::Error::other)??;
    stream(File::from_std(output), "application/zip", &filename).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn single_media_ranges_are_inclusive_and_bounded() {
        assert_eq!(byte_range("bytes=1-2", 6), Some((1, 2)));
        assert_eq!(byte_range("bytes=3-", 6), Some((3, 5)));
        assert_eq!(byte_range("bytes=3-99", 6), Some((3, 5)));
        assert_eq!(byte_range("bytes=-2", 6), Some((4, 5)));
        assert_eq!(byte_range("bytes=-99", 6), Some((0, 5)));
        for invalid in [
            "bytes=7-8",
            "bytes=1-0",
            "bytes=-0",
            "bytes=0-1,4-5",
            "bytes=-",
        ] {
            assert_eq!(byte_range(invalid, 6), None);
        }
        assert_eq!(byte_range("bytes=0-", 0), None);
    }

    #[tokio::test]
    async fn wire_paths_stay_relative_and_preserve_unicode() {
        let root = tempfile::tempdir().unwrap();
        for rel in [
            "../file",
            "a/../file",
            "a/./file",
            "a//file",
            "/file",
            "a\\file",
            "C:/file",
            "file:stream",
        ] {
            assert!(resolve(root.path(), rel, true).await.is_err(), "{rel}");
        }
        let path = resolve(root.path(), "資料/café.txt", true).await.unwrap();
        assert_eq!(path, root.path().join("資料").join("café.txt"));
        assert!(disposition("inline", "café.txt").contains("filename*=UTF-8''caf%C3%A9.txt"));
    }

    #[test]
    fn zip_preserves_empty_folders_and_contents() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir(root.path().join("empty")).unwrap();
        std::fs::write(root.path().join("example.txt"), b"hello").unwrap();
        let mut zip = ZipWriter::new(tempfile::tempfile().unwrap());
        add_folder(&mut zip, root.path(), "onesvd").unwrap();
        let mut archive = zip::ZipArchive::new(zip.finish().unwrap()).unwrap();
        assert!(archive.by_name("onesvd/empty/").unwrap().is_dir());
        let mut contents = String::new();
        archive
            .by_name("onesvd/example.txt")
            .unwrap()
            .read_to_string(&mut contents)
            .unwrap();
        assert_eq!(contents, "hello");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn refuses_symlinked_ancestors_and_staging() {
        use std::os::unix::fs::symlink;
        let workspace = tempfile::tempdir().unwrap();
        let root = workspace.path().join("root");
        std::fs::create_dir(&root).unwrap();
        symlink(workspace.path(), root.join("outside")).unwrap();
        assert!(resolve(&root, "outside/f", true).await.is_err());
        let uploads = uploads::Uploads::new(&root, "test").unwrap();
        symlink(
            workspace.path(),
            workspace.path().join(".onesvd-uploads-test"),
        )
        .unwrap();
        // Reject the link both during startup recovery and if added at runtime.
        assert!(uploads::Uploads::new(&root, "test").is_err());
        assert!(uploads.directory().await.is_err());
    }
}
