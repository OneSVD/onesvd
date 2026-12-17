//! Rust renders complete documents. Links and forms work without the optional browser enhancements.
use super::*;
use crate::{Node, Snapshot};
use axum::response::Html;
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use std::fmt::Write;

pub(super) fn encode(s: &str) -> String {
    const QUERY: &percent_encoding::AsciiSet =
        &NON_ALPHANUMERIC.remove(b'.').remove(b'-').remove(b'_');
    utf8_percent_encode(s, QUERY).to_string()
}

pub(super) fn file_url(path: &str) -> String {
    let mut url = String::from("/file");
    for part in path.split('/') {
        url.push('/');
        url.push_str(&encode(part));
    }
    url
}

pub(super) fn esc(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn icon(name: &str) -> String {
    let width = match name {
        "Plus" => 26,
        "Folder" | "Eyes" => 17,
        "File" | "LockIcon" => 16,
        "Disk" => 12,
        "ServerIcon" | "Chevron" => 13,
        _ => 15,
    };
    format!(
        r##"<svg width="{width}" height="{width}" aria-hidden="true"><use href="#ico-{name}"/></svg>"##
    )
}

const BRAND: &str = r#"<a href="/" class="brand" aria-label="OneSVD home"><span class="word">One<span class="word-accent">SVD</span></span></a>"#;

pub(super) async fn asset(axum::extract::Path(name): axum::extract::Path<String>) -> Response {
    let (mime, text) = match name.as_str() {
        "ui.css" => ("text/css", include_str!("ui.css")),
        "icon.svg" => (
            "image/svg+xml",
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32"><rect width="32" height="32" rx="7" fill="#060e0b"/><path d="M16 4 28 16 16 28 4 16Z" fill="#16e1a0"/></svg>"##,
        ),
        "graph.css" => ("text/css", graph::CSS),
        "manage.css" => ("text/css", include_str!("manage.css")),
        "manage.js" => ("text/javascript", include_str!("manage.js")),
        "integrity.js" => ("text/javascript", include_str!("integrity.js")),
        "ui.js" => ("text/javascript", include_str!("ui.js")),
        "transfers.js" => ("text/javascript", include_str!("transfers.js")),
        "graph.js" => ("text/javascript", include_str!("graph.js")),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    (
        [(header::CONTENT_TYPE, format!("{mime}; charset=utf-8"))],
        text,
    )
        .into_response()
}

fn document(
    title: &str,
    body: String,
    status: StatusCode,
    interactive: bool,
    refresh: u8,
) -> Response {
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let mut head = String::new();
    if interactive {
        head.push_str(r#"<link rel="stylesheet" href="/assets/graph.css"><link rel="stylesheet" href="/assets/manage.css">"#);
        for name in ["transfers", "ui", "graph", "manage", "integrity"] {
            write!(
                head,
                r#"<script nonce="{nonce}" defer src="/assets/{name}.js"></script>"#
            )
            .unwrap();
        }
    }
    if refresh > 0 {
        write!(head, r#"<meta http-equiv="refresh" content="{refresh}">"#).unwrap();
    }
    let icons = include_str!("icons.svg");
    let html = format!(
        r##"<!doctype html><html lang="en"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<meta name="theme-color" content="#000000"><title>{title} · OneSVD</title><link rel="icon" href="/assets/icon.svg">
<link rel="stylesheet" href="/assets/ui.css">{head}</head><body class="svd">{icons}{body}</body></html>"##
    );
    let csp = format!("default-src 'none'; script-src 'nonce-{nonce}'; connect-src 'self'; img-src 'self' data:; media-src 'self'; frame-src 'self'; style-src 'self' 'unsafe-inline'; form-action 'self'; base-uri 'none'; frame-ancestors 'none'");
    (
        status,
        [
            (header::CONTENT_SECURITY_POLICY, csp.as_str()),
            (header::REFERRER_POLICY, "same-origin"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Html(html),
    )
        .into_response()
}

fn password_form(login: bool, invalid: bool) -> String {
    let (heading, desc, label, name, submit, auto) = if login {
        (
            "Sign in",
            "This server requires an access token to connect. Paste your token to sign in.",
            "Token",
            "token",
            "Sign in",
            "current-password",
        )
    } else {
        ("Web changes locked","Uploading and deleting require the upload password. Viewing and downloading stay open.","Upload password","key","Unlock","off")
    };
    let warning = if invalid {
        "That token was incorrect. Please try again."
    } else {
        ""
    };
    let cancel = if login {
        ""
    } else {
        r#"<button class="mbtn mbtn--ghost" type="button" data-close>Cancel</button>"#
    };
    format!(
        r#"<form action="/login" method="post"><div class="modal-head"><h1 class="modal-title"><span class="modal-title-ic">{}</span>{heading}</h1></div>
<p class="modal-text">{desc}</p><div class="gform"><label class="gfield"><span class="glabel">{label}</span>
<input class="ginput mono" type="password" name="{name}" placeholder="{label}" required maxlength="4096" autocomplete="{auto}" spellcheck="false" autofocus></label></div>
<p role="alert" class="modal-text modal-text--warn">{warning}</p>
<div class="modal-actions">{cancel}<button class="mbtn mbtn--go">{submit}</button></div></form>"#,
        icon("KeyIcon")
    )
}

pub(super) fn login(invalid: bool) -> Response {
    let status = if invalid {
        StatusCode::UNAUTHORIZED
    } else {
        StatusCode::OK
    };
    document(
        "Sign in",
        format!(
            r#"<nav class="nav">{BRAND}</nav><main class="empty"><section class="modal">{}</section></main>"#,
            password_form(true, invalid)
        ),
        status,
        false,
        0,
    )
}

pub(super) fn error(status: StatusCode, reason: &str) -> Response {
    let body = format!(
        r#"<nav class="nav">{BRAND}</nav><main class="empty"><section class="modal">
        <h1 class="modal-title">Request failed</h1><p class="modal-text" role="alert">{}</p><a class="mbtn mbtn--go" href="/">Return to vault</a></section></main>"#,
        esc(reason)
    );
    document("Request failed", body, status, false, 0)
}

pub(super) async fn home(app: App, params: Params, signed_in: bool, unlocked: bool) -> Response {
    let mut feed = app.shared.subscribe();
    let snapshot = match tokio::time::timeout(
        std::time::Duration::from_secs(2),
        feed.wait_for(|s| s.version > 0),
    )
    .await
    {
        Ok(Ok(snapshot)) => snapshot.clone(),
        _ => {
            return document(
                "Scanning",
                format!(
                    r#"<nav class="nav">{BRAND}</nav><main class="empty"><div class="empty-glyph">{}</div>
            <h1 class="empty-title">Waiting for the first snapshot</h1><p class="empty-sub">Scanning your vault…</p></main>"#,
                    include_str!("tree.svg")
                ),
                StatusCode::OK,
                false,
                2,
            )
        }
    };
    tokio::task::spawn_blocking(move || render(&app, &snapshot, &params, signed_in, unlocked))
        .await
        .unwrap_or_else(|_| {
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Could not load this folder.",
            )
        })
}

fn find<'a>(root: &'a Node, dir: &str) -> Option<&'a Node> {
    if dir == "." {
        return Some(root);
    }
    dir.split('/').try_fold(root, |node, part| {
        node.children
            .iter()
            .find(|n| n.kind == "directory" && n.name == part)
    })
}

fn size(n: u64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut v = n as f64 / 1024.;
    for unit in ["KB", "MB", "GB", "TB", "PB", "EB"] {
        if v < 1024. || unit == "EB" {
            return if v < 10. {
                format!("{v:.1} {unit}")
            } else {
                format!("{v:.0} {unit}")
            };
        }
        v /= 1024.;
    }
    unreachable!()
}

fn bytes(node: &Node) -> u64 {
    node.size + node.children.iter().map(bytes).sum::<u64>()
}

fn dots(hash: &str) -> String {
    if hash.len() < 8 {
        return "············".to_owned();
    }
    format!("{}····{}", &hash[..4], &hash[hash.len() - 4..])
}

// Windows canonical paths use verbatim prefixes. Only shorten drive and UNC
// names for display. File operations always use the original canonical path.
pub(super) fn display_root(root: &Path) -> String {
    let path = root.to_string_lossy();
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{unc}");
    }
    if let Some(drive) = path.strip_prefix(r"\\?\") {
        if matches!(drive.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic()) {
            return drive.to_owned();
        }
    }
    path.into_owned()
}

fn crumbs(root: &Node, dir: &str) -> String {
    if dir == "." {
        return String::new();
    }
    let mut html = String::from(r#"<nav aria-label="Location" class="crumbs">"#);
    let mut node = root;
    for (i, part) in dir.split('/').enumerate() {
        node = node.children.iter().find(|n| n.name == part).unwrap();
        let mut class = "crumb".to_owned();
        let mut hash = String::new();
        if i == 0 {
            class.push_str(" is-first");
            hash = format!(r#"<span class="crumb-hash">{}</span>"#, dots(&node.sha256));
        } else {
            write!(html, r#"<span class="sep">{}</span>"#, icon("Chevron")).unwrap();
        }
        if node.path == dir {
            class.push_str(" is-current");
        }
        write!(html,r#"<a class="{class}" href="/?dir={}" title="{}"><span class="crumb-name">{}</span>{hash}</a>"#,
            encode(&node.path),node.sha256,esc(part)).unwrap();
    }
    html.push_str("</nav>");
    html
}

fn form(node: &Node, params: &Params, locked: bool) -> Option<String> {
    let key = if locked {
        r#"<label>Upload password<input name="key" type="password" autocomplete="off" required></label>"#
    } else {
        ""
    };
    let dir = encode(&node.path);
    let back = format!(r#"<a class="button" href="/?dir={dir}">Cancel</a>"#);
    let html = match params.get("action").map(String::as_str) {
        Some("upload") => format!(
            r#"<h1>Upload files</h1><p>Files with matching names will be replaced.</p>
            <form method="post" action="/ui/upload?dir={dir}" enctype="multipart/form-data">{key}
            <label>Files<input name="files" type="file" multiple required></label>
            <div class="controls">{back}<button class="primary">{} Upload</button></div></form>"#,
            icon("Upload")
        ),
        Some("folder") => format!(
            r#"<h1>New folder</h1><form method="post" action="/ui/mkdir?dir={dir}">{key}
            <label>Folder name<input name="name" type="text" autocomplete="off" required maxlength="255"></label>
            <div class="controls">{back}<button class="primary">Create folder</button></div></form>"#
        ),
        Some("delete") => {
            let path = params.get("path")?;
            let target = node.children.iter().find(|n| n.path == *path)?;
            format!(
                r#"<h1>Delete {}?</h1><p>You can restore <strong>{}</strong>{} from the Recycle bin.</p>
                <form method="post" action="/ui/delete?path={}">{key}
                <div class="controls">{back}<button class="danger" name="confirm" value="yes">{} Delete</button></div></form>"#,
                if target.kind == "directory" {
                    "folder"
                } else {
                    "file"
                },
                esc(&target.name),
                if target.kind == "directory" {
                    " and its contents"
                } else {
                    ""
                },
                encode(path),
                icon("Trash")
            )
        }
        _ => return None,
    };
    Some(format!(r#"<section class="modal editor">{html}</section>"#))
}

fn listing(node: &Node, params: &Params) -> String {
    let mut children: Vec<_> = node.children.iter().collect();
    children.sort_unstable_by_key(|n| (n.kind, &n.name));
    let count = children.len();
    let dir = encode(&node.path);
    let last = count.saturating_sub(1) / 100;
    let page = params
        .get("page")
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0)
        .min(last);
    let mut html = String::from(
        r#"<div class="colhead"><span>Name</span><span class="col-size">Size</span><span class="col-hash">Hash</span><span class="col-act"></span></div>
    <div class="rows" role="list"><div id="incoming"></div>"#,
    );
    if count == 0 {
        html.push_str(r#"<div class="folder-empty">This folder is empty.</div>"#);
    }
    for n in children.into_iter().skip(page * 100).take(100) {
        let path = encode(&n.path);
        let name = esc(&n.name);
        let length = bytes(n);
        let (kind, glyph, link, open, download, amount, target, export) = if n.kind == "directory" {
            let count = n.children.len();
            (
                "dir",
                "Folder",
                "folder",
                format!("/?dir={path}"),
                format!("/zip?path={path}"),
                format!(
                    "{count} item{} · {}",
                    if count == 1 { "" } else { "s" },
                    size(length)
                ),
                "",
                "Structure ",
            )
        } else {
            (
                "file",
                "File",
                "file",
                file_url(&n.path),
                format!("/download?path={path}"),
                size(length),
                r#"target="_blank" rel="noopener noreferrer""#,
                "",
            )
        };
        let hash = &n.sha256;
        let share = if kind == "dir" { &download } else { &open };
        write!(html,r#"<div class="row row--{kind}" role="listitem" data-path="{}">
        <a class="cell-name {link}-link" href="{open}" {target} title="Open {name}"><span class="ic ic--{link}">{}</span><bdi class="nm">{name}</bdi></a>
        <span class="col-size meta" title="{length} bytes">{amount}</span>
        <a class="col-hash hash hash-copy" href="/?dir={dir}&amp;action=hash&amp;path={path}" title="{hash} (click to copy)" data-copy="{hash}">{}</a>
        <div class="col-act actions">
          <a class="act-btn act-danger" href="/?dir={dir}&amp;action=delete&amp;path={path}" aria-label="Delete {name}" title="Delete {link}" data-delete="{name}">{}</a>
          <button class="act-btn js" data-link="{share}" title="Copy link" aria-label="Copy link to {name}">{}</button>
          <a class="act-btn" href="{download}" title="Download {link}" aria-label="Download {name}">{}</a>
          <details class="info-export"><summary class="act-btn" title="Download info (CSV or JSON)" aria-label="Download info for {name}">{}</summary>
          <div class="info-export-menu"><span class="info-export-head" title="{name}">{name}</span>
          <button class="info-export-opt js" data-copy="{hash}">Copy SHA-256</button>
          <a class="info-export-opt" href="/api/export?path={path}&amp;format=csv">{export}CSV</a>
          <a class="info-export-opt" href="/api/export?path={path}&amp;format=json">{export}JSON</a></div></details>
        </div></div>"#,esc(&n.path),icon(glyph),dots(hash),icon("Trash"),icon("LinkIcon"),icon("Download"),icon("CsvIcon")).unwrap();
    }
    if last > 0 {
        write!(html,r#"<nav class="pages" aria-label="Pages"><a href="/?dir={dir}&amp;page={}" aria-disabled="{}">Previous</a>Page {} of {}<a href="/?dir={dir}&amp;page={}" aria-disabled="{}">Next</a></nav>"#,page.saturating_sub(1),page==0,page+1,last+1,(page+1).min(last),page==last).unwrap();
    }
    html.push_str("</div>");
    html
}

fn statusbar(app: &Server, node: &Node, snapshot: &Snapshot, signed_in: bool) -> String {
    let commit = env!("ONESVD_COMMIT");
    let short = commit.get(..7).unwrap_or("local build");
    let build = format!("OneSVD · Rust · {short}");
    let commit_link = if commit.is_empty() {
        String::new()
    } else {
        format!(
            r#"<a class="info-export-opt build-commit" href="https://github.com/OneSVD/onesvd/commit/{commit}" target="_blank" rel="noopener noreferrer">View commit {short} on GitHub</a>"#
        )
    };
    let count = node.children.len();
    let disk = live::disk(app).unwrap_or_default();
    let disk = &disk["disk"];
    let val = |key: &str| disk[key].as_u64().unwrap_or(0);
    let (total, used, free) = (val("total"), val("used"), val("free"));
    let pct = if total == 0 {
        0
    } else {
        (used as f64 * 100. / total as f64).round().min(100.) as u64
    };
    let quota = if disk["quota"] == true {
        "Plan"
    } else {
        "Disk"
    };
    let low = if free < total / 10 { "is-low" } else { "" };
    let available = if total == 0 {
        "Unavailable".into()
    } else {
        format!("{} free", size(free))
    };
    let signout = if signed_in {
        r#"<form method="post" action="/sign-out"><button class="info-export-opt">Sign out</button></form>"#
    } else {
        ""
    };
    let mut startup = String::new();
    if let Some(stats) = app.shared.startup() {
        let label = if stats.persistent {
            "Startup scan"
        } else {
            "Cache unavailable"
        };
        write!(startup,r#"<a class="startup" href="/api/cache" target="_blank" rel="noopener">{label} · {} reused · {} hashed · {} ms</a>"#,
            stats.reused_files,stats.hashed_files,stats.elapsed_ms).unwrap();
    }
    let dir = encode(&node.path);
    let watcher = app.shared.status().borrow().clone();
    let w: Value = serde_json::from_str(&watcher).unwrap_or_default();
    let state = esc(w["state"].as_str().unwrap_or("starting"));
    let detail = esc(w["detail"].as_str().unwrap_or(""));
    let logs = app
        .log
        .lock()
        .unwrap()
        .iter()
        .rev()
        .take(8)
        .map(|l| {
            format!(
                r#"<span class="sb-wlog-line">{}</span>"#,
                esc(l["line"].as_str().unwrap_or(""))
            )
        })
        .collect::<String>();
    format!(
        r#"<footer class="statusbar">
    <span class="sb-count">{count} item{} · {}</span>
    <button class="sb-disk {low}" aria-label="Storage details" aria-expanded="false"><span class="sb-disk-chip">{}<span id="disk-pct" class="sb-disk-pct">{pct}%</span><span id="disk-free">{available}</span></span>
    <span class="sb-disk-pop"><span class="sb-pop-row"><span class="sb-pop-k" id="disk-kind">{quota}</span><span class="sb-pop-v" id="disk-total">{}</span></span>
    <span class="sb-pop-row"><span class="sb-pop-k">Used</span><span class="sb-pop-v" id="disk-used">{} · {pct}%</span></span>
    <span class="sb-pop-row"><span class="sb-pop-k">Free for uploads</span><span class="sb-pop-v" id="disk-left">{}</span></span>
    <span class="sb-pop-row"><span class="sb-pop-k">In progress</span><span class="sb-pop-v" id="disk-partial">{}</span></span>
    <span class="sb-pop-row"><span class="sb-pop-k">Reserved</span><span class="sb-pop-v" id="disk-reserved">{}</span></span>
    <span class="sb-bar"><span class="sb-bar-fill" style="width:{pct}%"></span></span></span></button>
    <button class="sb-hub" aria-label="Server log" aria-expanded="false"><span class="sb-hub-ic">{}</span><span class="sb-hub-pop"><span class="sb-pop-row"><span class="sb-pop-k">Server</span><span class="sb-pop-v">recent events</span></span><span id="hub-log">{logs}</span></span></button>
    <button class="sb-watcher is-{state}" aria-label="Watcher" aria-expanded="false"><span class="sb-watcher-ic">{}</span><span class="sb-watcher-pop"><span class="sb-pop-row"><span class="sb-pop-k">Watcher</span><span class="sb-pop-v" id="watch-state">{state}</span></span><span id="watch-log">{detail}</span></span></button>
    <button class="integrity-open js" title="Integrity checks and hash history" aria-label="Integrity checks and hash history">
      <svg width="12" height="12" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M12 2 21 6v6q0 6-9 10-9-4-9-10V6Z"/><path d="m8 12 3 3 5-6"/></svg><span>Integrity</span></button>
    <details class="sb-version"><summary aria-label="Vault options"><span class="connection" data-build="{build}" title="{commit}">{build}</span><span class="options">•••</span></summary>
    <div class="info-export-menu"><span class="info-export-head">{} files · {} folders · {}</span>{startup}
    <button class="info-export-opt js" data-copy="{}">Copy root hash</button>
    <button class="info-export-opt js" data-integrity>Integrity &amp; hash history</button>
    <button class="info-export-opt js" data-bandwidth>Upload speed limit</button>
    <a class="info-export-opt" href="/?dir={dir}&amp;graph=1">Merkle tree</a>
    <a class="info-export-opt" href="/zip?path={dir}">Download folder ZIP</a>
    <a class="info-export-opt" href="/api/tree" target="_blank" rel="noopener">Tree JSON</a>
    <a class="info-export-opt" href="/?dir={dir}" data-refresh>Refresh</a>
    {commit_link}{signout}</div></details></footer>"#,
        if count == 1 { "" } else { "s" },
        size(bytes(node)),
        icon("Disk"),
        size(total),
        size(used),
        size(free),
        size(val("partial")),
        size(val("reserved")),
        icon("ServerIcon"),
        icon("Eyes"),
        snapshot.files,
        snapshot.dirs.saturating_sub(1),
        size(snapshot.bytes),
        snapshot.root.sha256
    )
}

fn controls() -> String {
    let mut actions = String::new();
    for (action, label, ic) in [
        ("lock", "Lock web changes", "LockIcon"),
        ("new", "New folder", "Plus"),
        ("folder", "Upload folder", "Folder"),
        ("files", "Upload files", "Upload"),
    ] {
        write!(actions,r#"<button class="fab-action" data-pick="{action}"><span class="fab-action-label">{label}</span><span class="fab-action-btn">{}</span></button>"#,icon(ic)).unwrap();
    }
    format!(
        r#"<div class="fab-wrap js"><div class="fab-scrim" hidden></div><div class="fab-actions" inert>{actions}</div>
    <button class="fab" aria-label="Upload" aria-expanded="false"><span class="fab-plus">{}</span><span class="fab-lock" hidden>{}</span></button>
    <input id="pick-files" type="file" multiple hidden><input id="pick-folder" type="file" multiple webkitdirectory hidden></div>
    <div class="bl-stack" id="bl-stack"><div class="toasts" id="feedback" role="status"></div>
    <section id="queue" hidden aria-label="File transfers"><div class="queue-head"><button id="collapse" aria-expanded="true"><span id="summary"></span></button>
    <button id="clear-done" hidden>Clear done</button></div><div class="queue-total"><div id="total-info"></div>
    <progress id="total-progress" class="transfer-progress" max="1" value="0" aria-label="Overall upload progress"></progress>
    <button class="speed-limit" data-bandwidth>Unlimited</button></div><div id="transfers"></div></section></div>
    <dialog id="bandwidth" class="modal"><form>
    <h2 class="modal-title">Upload speed limit</h2>
    <p class="modal-text">Shared by all transfers in this tab. Saved for this vault in your browser.</p>
    <label class="gfield gform"><span class="glabel">Maximum KiB/s · 0 for unlimited</span>
    <input class="ginput" name="speed" type="number" inputmode="numeric" min="0" max="1048576" step="1" required></label>
    <div class="modal-actions"><button class="mbtn mbtn--ghost" type="button" data-close>Cancel</button><button class="mbtn mbtn--go">Apply</button></div></form></dialog>
    <div class="dropzone" hidden><div class="dropzone-inner">{}<span>Drop files or folders to upload to <code id="destination"></code></span></div></div>
    <dialog class="modal" id="setup-lock" aria-labelledby="setup-lock-title"><form method="post">
    <h2 class="modal-title" id="setup-lock-title">Lock web changes</h2>
    <p class="modal-text">Choose a password for this vault. Uploads, deletions and other changes will require it. Anyone with access can still view and download files.</p>
    <div class="gform"><label class="gfield"><span class="glabel">Upload password</span>
    <input class="ginput" name="password" type="password" autocomplete="new-password" maxlength="4096" required autofocus></label>
    <label class="gfield"><span class="glabel">Confirm password</span>
    <input class="ginput" name="confirm" type="password" autocomplete="new-password" maxlength="4096" required></label></div>
    <p class="modal-text modal-text--warn" role="alert"></p>
    <div class="modal-actions"><button type="button" class="mbtn mbtn--ghost" data-close>Cancel</button>
    <button class="mbtn mbtn--go" type="submit">Lock web changes</button></div></form></dialog>
    <dialog class="modal" id="unlock">{}</dialog><dialog class="modal" id="signin">{}</dialog>
    <dialog class="modal" id="operation"><form><div class="modal-head"><h2 class="modal-title"></h2><button type="button" class="modal-close" data-close aria-label="Close">{}</button></div>
    <p class="modal-text" id="description"></p><label class="gfield gform"><span class="glabel">Folder name</span><input class="ginput" name="folder" maxlength="255" autocomplete="off" required></label>
    <p role="alert" class="modal-text modal-text--warn"></p><div class="modal-actions"><button type="button" class="mbtn mbtn--ghost" data-close>Cancel</button><button type="submit" class="mbtn mbtn--go"></button></div></form></dialog>"#,
        icon("Plus"),
        icon("LockIcon"),
        icon("Upload"),
        password_form(false, false),
        password_form(true, false),
        icon("Cross")
    )
}

fn render(
    app: &Server,
    snapshot: &Snapshot,
    params: &Params,
    signed_in: bool,
    unlocked: bool,
) -> Response {
    let root = &snapshot.root;
    let dir = params.get("dir").map_or(".", String::as_str);
    let Some(node) = find(root, dir) else {
        return error(StatusCode::NOT_FOUND, "This folder no longer exists.");
    };
    let path = encode(dir);
    let locked = app.auth.locked();
    let graph_view = params.contains_key("graph");
    let mut html = format!(
        r#"<div id="view" data-root="{}" data-dir="{}" data-version="{}" data-locked="{locked}" data-unlocked="{unlocked}">
    <header class="nav">{BRAND}{}<div class="nav-right">
    <a class="fingerprint" href="/?dir={path}&amp;graph=1" aria-label="View Merkle tree" title="Root SHA-256 {} · View Merkle tree" data-hash="{}">
    <span class="fp-dot"></span><span class="fp-label">root</span><span class="fp-hash">{}</span></a></div></header>
    <main class="explorer">"#,
        app.root_id,
        esc(dir),
        snapshot.version,
        crumbs(root, dir),
        root.sha256,
        root.sha256,
        dots(&root.sha256)
    );
    let action=form(node,params,locked).or_else(||{
        let item=params.get("path").filter(|_|params.get("action").is_some_and(|v|v=="hash"))
            .and_then(|p|node.children.iter().find(|n|n.path==*p))?;
        Some(format!(r#"<section class="modal editor"><h1>{}</h1><p>SHA-256</p><code>{}</code><div class="controls"><a class="mbtn" href="/?dir={path}">Back to folder</a></div></section>"#,esc(&item.name),item.sha256))
    });
    let interactive = action.is_none();
    if let Some(form) = action {
        html.push_str(&form);
    } else {
        if params.contains_key("pending") {
            html.push_str(r#"<p class="modal-text">Updating folder…</p>"#);
        }
        write!(html,r#"<div class="fallback"><a href="/?dir={path}&amp;action=upload">Upload files</a><a href="/?dir={path}&amp;action=folder">New folder</a><a href="/?dir={path}">Refresh</a></div>"#).unwrap();
        if graph_view {
            html.push_str(&graph::render(root, node));
        }
        html.push_str(&listing(node, params));
        html.push_str(&statusbar(app, node, snapshot, signed_in));
    }
    html.push_str("</main></div>");
    if interactive {
        html.push_str(&controls());
    }
    document(
        if graph_view { "Merkle tree" } else { "Vault" },
        html,
        StatusCode::OK,
        interactive,
        0,
    )
}

// Export from the same immutable snapshot as the browser, without reading file bytes.
fn csv_value(value: &str) -> String {
    let safe = if value.trim_start().starts_with(['=', '+', '-', '@']) {
        "'"
    } else {
        ""
    };
    format!("\"{safe}{}\"", value.replace('"', "\"\""))
}

fn flatten<'a>(n: &'a Node, out: &mut Vec<&'a Node>) {
    out.push(n);
    let mut children = n.children.iter().collect::<Vec<_>>();
    children.sort_unstable_by_key(|n| (n.kind != "file", &n.name));
    for child in children {
        flatten(child, out);
    }
}

pub(super) async fn export(
    State(app): State<App>,
    Query(params): Query<Params>,
    headers: HeaderMap,
) -> Result<Response> {
    let host = headers
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .ok_or_else(|| bad("missing host"))?
        .to_string();
    let snapshot = app.shared.snapshot();
    tokio::task::spawn_blocking(move || render_export(&snapshot.root, &params, &host))
        .await
        .map_err(|_| Error(StatusCode::INTERNAL_SERVER_ERROR, "export failed"))?
}

fn render_export(root: &Node, params: &Params, host: &str) -> Result<Response> {
    let path = params
        .get("path")
        .ok_or_else(|| bad("missing path"))?
        .as_str();
    let node = if path == "." {
        root
    } else {
        let (parent, filename) = path.rsplit_once('/').unwrap_or((".", path));
        find(root, parent)
            .and_then(|n| n.children.iter().find(|ch| ch.name == filename))
            .ok_or(Error(StatusCode::NOT_FOUND, "not found"))?
    };
    let format = params.get("format").map(String::as_str).unwrap_or("json");
    let mime = match format {
        "json" => "application/json",
        "csv" => "text/csv",
        _ => return Err(bad("unknown format")),
    };
    let dir = node.kind == "directory";
    let body = match (dir, format) {
        (false, "csv") => format!(
            "name,path,type,size_bytes,sha256\r\n{},{},file,{},{}\r\n",
            csv_value(&node.name), csv_value(path), node.size, node.sha256
        ),
        (false, _) => json!({
            "name":node.name, "path":path, "type":"file", "size_bytes":node.size, "sha256":node.sha256
        }).to_string(),
        (true, "csv") => {
            let mut text = format!(
                "directory,{}\r\nhash,{}\r\nzip,http://{host}/zip?path={}\r\n\r\nname,sha256,url\r\n",
                csv_value(&node.name), node.sha256, encode(path)
            );
            let mut items = Vec::new();
            flatten(node, &mut items);
            for item in items {
                if item.kind == "directory" {
                    write!(text, "{},,\r\n", csv_value(&item.path)).unwrap();
                } else {
                    write!(text, "{},{},http://{host}{}\r\n",
                        csv_value(&item.name),item.sha256,file_url(&item.path)).unwrap();
                }
            }
            text
        }
        (true, _) => {
            let mut items = Vec::new();
            flatten(node, &mut items);
            let mut rows = items.into_iter().map(|n| {
                let rel = if path == "." { n.path.as_str() }
                    else if n.path == path { "." }
                    else { &n.path[path.len()+1..] };
                (rel,n)
            }).collect::<Vec<_>>();
            rows.sort_unstable_by_key(|r| r.0);
            let nodes = rows.into_iter().map(|(rel,n)| {
                json!({"path":rel, "type":n.kind, "sha256":n.sha256})
            }).collect::<Vec<_>>();
            json!({"root":node.sha256, "nodes":nodes}).to_string()
        }
    };
    let label = if path == "." { "root" } else { &node.name };
    let prefix = if dir { ".structure" } else { "" };
    let attachment = files::disposition("attachment", &format!("{label}{prefix}.onesvd.{format}"));
    Ok((
        [
            (header::CONTENT_TYPE, mime),
            (header::CONTENT_DISPOSITION, &attachment),
        ],
        body,
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watched_path_preserves_native_folder_names() {
        for (raw, shown) in [
            (r"\\?\C:\", r"C:\"),
            (r"\\?\C:\My vault\資料", r"C:\My vault\資料"),
            (r"\\?\UNC\server\share\folder", r"\\server\share\folder"),
            (r"\\server\share", r"\\server\share"),
            (r"\\?\Volume{abc}\vault", r"\\?\Volume{abc}\vault"),
            ("/home/user/docs & files", "/home/user/docs & files"),
        ] {
            assert_eq!(display_root(Path::new(raw)), shown);
        }
    }
    #[test]
    fn safe_html_and_query_strings() {
        assert_eq!(esc("<&>\"'"), "&lt;&amp;&gt;&quot;&#39;");
        assert_eq!(encode("a/Δ &+?#"), "a%2F%CE%94%20%26%2B%3F%23");
    }
}
