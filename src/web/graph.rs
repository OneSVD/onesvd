//! The browser enhances a navigable, server-rendered branch into an SVG tree.
use super::ui::{encode, esc, file_url};
use crate::Node;
use std::fmt::Write;

const LIMIT: usize = 8;

fn parent<'a>(root: &'a Node, focus: &Node) -> Option<&'a Node> {
    if focus.path == root.path {
        return None;
    }
    let mut dir = root;
    if let Some((path, _)) = focus.path.rsplit_once('/') {
        for name in path.split('/') {
            dir = dir.children.iter().find(|child| child.name == name)?;
        }
    }
    Some(dir)
}

fn label(node: &Node) -> String {
    if node.path == "." {
        "Root".into()
    } else {
        esc(&node.name)
    }
}

fn href(node: &Node) -> String {
    if node.kind == "directory" {
        format!("/?dir={}&amp;graph=1", encode(&node.path))
    } else {
        file_url(&node.path)
    }
}

fn entry_count(n: usize) -> String {
    if n == 1 {
        "1 entry".into()
    } else {
        format!("{n} entries")
    }
}

fn neighbors(html: &mut String, dir: &Node, focus: &Node) {
    write!(
        html,
        r#"<div class="mg-up"><a href="{}">↑ <bdi>{}</bdi></a>"#,
        href(dir),
        label(dir)
    )
    .unwrap();
    let count = dir.children.len().saturating_sub(1);
    if count > 0 {
        let noun = if count == 1 { "sibling" } else { "siblings" };
        write!(html, r#"<details><summary>{count} {noun}</summary>"#).unwrap();
        for node in dir
            .children
            .iter()
            .filter(|n| n.path != focus.path)
            .take(LIMIT)
        {
            write!(
                html,
                r#"<a href="{}"><bdi>{}</bdi></a>"#,
                href(node),
                label(node)
            )
            .unwrap();
        }
        if count > LIMIT {
            write!(
                html,
                r#"<a href="/?dir={}">Browse all {}</a>"#,
                encode(&dir.path),
                entry_count(count + 1)
            )
            .unwrap();
        }
        html.push_str("</details>");
    }
    html.push_str("</div>");
}

fn branch(html: &mut String, node: &Node) {
    let (kind, icon, action) = if node.kind == "directory" {
        ("folder", "M2 6V4h7l2 2h11v14H2z M2 9h20", "Explore folder")
    } else {
        (
            "file",
            "M5 3h9l5 5v13H5z M14 3v6h5 M9 13h6 M9 17h4",
            "Open file",
        )
    };
    // Digests are lower-case ASCII hex from tree::fold / hash_file.
    let hash = &node.sha256;
    let short = match (hash.get(..12), hash.get(58..)) {
        (Some(first), Some(last)) => format!("{first}…{last}"),
        _ => hash.clone(),
    };
    let name = label(node);
    write!(html, r#"<li><a class="mg-leaf mg-{kind}" href="{}" title="{name} · {hash}">
        <svg width="21" height="21" viewBox="0 0 24 24" aria-hidden="true"><path d="{icon}"/></svg>
        <span><span class="mg-sr">{action} </span><bdi>{name}</bdi><code>{short}</code></span>
        <svg width="16" height="16" viewBox="0 0 24 24" aria-hidden="true"><path d="m9 5 7 7-7 7"/></svg>
        </a></li>"#, href(node)).unwrap();
}

pub(super) fn render(root: &Node, focus: &Node) -> String {
    let count = focus.children.len();
    let browse = format!("/?dir={}", encode(&focus.path));
    let mut html = String::from(
        r#"<section class="mg" aria-label="Merkle tree"><div class="mg-map"><div class="mg-focus">"#,
    );
    if let Some(dir) = parent(root, focus) {
        neighbors(&mut html, dir, focus);
    }
    write!(html, r#"<div class="mg-name"><svg width="22" height="22" viewBox="0 0 24 24" aria-hidden="true">
        <rect x="9" y="2" width="6" height="6" rx="1.5"/><path d="M12 8v4H5v4m7-4h7v4"/>
        <rect x="2" y="16" width="6" height="6" rx="1.5"/><rect x="16" y="16" width="6" height="6" rx="1.5"/></svg>
        <bdi>{}</bdi></div><code>{}</code>
        <div class="mg-count">{} <a href="{browse}">Browse →</a></div></div>"#,
        label(focus), focus.sha256, entry_count(count)).unwrap();
    html.push_str(r#"<ol class="mg-edges" aria-label="Children in SHA-256 order">"#);
    if count == 0 {
        html.push_str(r#"<li><p>This folder is empty.</p></li>"#);
    }
    // The scanner already puts children in the exact order used for hashing.
    for node in focus.children.iter().take(LIMIT) {
        branch(&mut html, node);
    }
    html.push_str("</ol></div>");
    if count > LIMIT {
        write!(html, r#"<div class="mg-more">First {LIMIT} in hash order <a href="{browse}">Browse all {}</a></div>"#, entry_count(count)).unwrap();
    }
    html.push_str("</section>");
    // The enhanced view fetches the current tree. Avoid embedding a second,
    // potentially large, copy of every path and digest in the document.
    write!(html, r#"<dialog class="mg-view" aria-label="Merkle tree" data-focus="{}">
        <div class="graph-zoom">
            <button class="graph-roothash" title="Copy root hash">
                <span>root</span><code></code>
                <svg viewBox="0 0 24 24" aria-hidden="true"><rect x="8" y="8" width="13" height="13" rx="2"/><path d="M16 5V4a1 1 0 0 0-1-1H4a1 1 0 0 0-1 1v11a1 1 0 0 0 1 1h1"/></svg>
            </button>
            <div class="graph-scale">
                <button class="graph-minus" aria-label="Zoom out" title="Zoom out">−</button>
                <button class="graph-zlvl" title="Fit to view">100%</button>
                <button class="graph-plus" aria-label="Zoom in" title="Zoom in">+</button>
                <button class="graph-zfit" title="Fit to view">Fit</button>
            </div>
            <div class="graph-search">
                <input type="search" aria-label="Search name or hash" placeholder="search name or hash…" spellcheck="false" autocomplete="off">
                <output aria-live="polite"></output>
            </div>
            <a class="graph-close" href="{browse}" title="Close" aria-label="Close Merkle tree" autofocus>
                <svg viewBox="0 0 16 16" aria-hidden="true"><path d="M4 4l8 8M12 4l-8 8"/></svg>
            </a>
        </div>
        <div class="graph-scroll">
            <svg class="graph-svg" tabindex="0" aria-label="Merkle tree in hash order. Use arrows to pan, plus and minus to zoom, and Home to fit."><g/></svg>
            <div class="graph-loading" role="status">Building graph…</div>
            <details class="dup-legend" hidden>
                <summary>Duplicate data <span></span></summary>
                <div class="dup-list"></div>
                <div class="dup-pager"><button aria-label="Previous page">‹</button><output></output><button aria-label="Next page">›</button></div>
            </details>
            <div class="node-pop" role="group" aria-label="Node actions" hidden>
                <div class="node-name"></div>
                <div class="node-acts">
                    <a class="node-delete" title="Delete" aria-label="Delete"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 6h18M9 6V3h6v3M5 6l1 15h12l1-15M10 10v7m4-7v7"/></svg></a>
                    <button class="node-link" title="Copy link" aria-label="Copy link"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="m10 14 4-4m-6 1-3 3a4 4 0 0 0 6 6l3-3m2-4 3-3a4 4 0 0 0-6-6l-3 3"/></svg></button>
                    <a class="node-download" title="Download" aria-label="Download"><svg viewBox="0 0 24 24" aria-hidden="true"><path d="M12 3v12m-5-5 5 5 5-5M4 16v3q0 2 2 2h12q2 0 2-2v-3"/></svg></a>
                    <button class="node-hash" title="Copy hash" aria-label="Copy hash"><svg viewBox="0 0 24 24" aria-hidden="true"><rect x="8" y="8" width="13" height="13" rx="2"/><path d="M16 5V4a1 1 0 0 0-1-1H4a1 1 0 0 0-1 1v11a1 1 0 0 0 1 1h1"/></svg></button>
                </div>
            </div>
            <div class="graph-note" role="status" hidden></div>
        </div>
    </dialog>"#, esc(&focus.path)).unwrap();
    html
}

pub(super) const CSS: &str = include_str!("graph.css");

#[test]
fn graph_escapes_paths_and_bounds_each_level() {
    use std::{collections::HashSet, fs};

    let tmp = tempfile::tempdir().unwrap();
    let parent_dir = tmp.path().join("a & b");
    let nested = parent_dir.join("Δ");
    fs::create_dir_all(&nested).unwrap();
    fs::write(parent_dir.join("a+b.txt"), b"one").unwrap();
    for i in 0..=LIMIT {
        fs::write(nested.join(i.to_string()), b"duplicate").unwrap();
    }
    let snapshot = crate::tree::scan(tmp.path(), 1, None, &HashSet::new(), None).unwrap();
    let root = &snapshot.root;
    let dir = &root.children[0];
    let focus = dir.children.iter().find(|node| node.name == "Δ").unwrap();
    let top = render(root, root);
    assert!(top.contains(r#"<dialog class="mg-view""#));
    assert!(top.contains(r#"href="/?dir=.""#));
    assert!(top.contains("a &amp; b"));
    assert!(top.contains(&href(dir)));
    assert!(!top.contains("a+b.txt"));
    let view = render(root, focus);
    assert_eq!(view.matches("class=\"mg-leaf ").count(), LIMIT);
    assert!(view.contains(&href(dir)));
    assert!(view.contains("/file/a%20%26%20b/a%2Bb.txt"));
    assert!(view.contains(&format!("Browse all {} entries", LIMIT + 1)));
}
