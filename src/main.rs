mod cache;
mod identity;
mod integrity;
#[cfg(windows)]
mod managed;
mod service;
mod tree;
mod watcher;
mod web;

#[cfg(test)]
mod tests;

use serde_json::json;
use std::{
    collections::HashSet,
    env, fs,
    io::{self, Write},
    net::Ipv4Addr,
    path::PathBuf,
    process::ExitCode,
};
pub use tree::{Node, Snapshot};
pub use watcher::Shared;

const USAGE: &str = "OneSVD — hash or serve a local directory

  onesvd-rust hash [--cached | --verify] [--jobs 4] [--json | --tree] [--repeat 1] PATH
  onesvd-rust serve [--verify] [--host IPv4] [--allow CIDR] [--port 7777] [--jobs 4]
                    [--service-config PATH] [--tray] PATH
  onesvd-rust up    [same options as serve] PATH
  onesvd-rust tray  [--host IPv4] [--port 7777] PATH (Windows)

Windows services and background instances:
  onesvd install-service [--port PORT] [--lan-subnet CIDR] [--clear-token] -- PATH   (Administrator)
  onesvd remove-service [--port PORT]            (Administrator)
  onesvd start [--port PORT] [-- PATH]
  onesvd status | stop | restart | logs [--port PORT]
  onesvd list
Omit --port to manage the most recently started instance.
Windows service access tokens are optional. Upgrades preserve a saved
token unless you pass --clear-token. The web changes password is separate.

PATH defaults to ONESVD_ROOT. Plain hash always reads all files.
Serve and hash --cached reuse persistent file digests. --verify forces
a full read and refreshes the cache. ONESVD_CACHE_DIR overrides the
per-user cache location. Symlinks and special files are skipped. Serve defaults to
127.0.0.1. For foreground LAN access set ONESVD_TOKEN and supply an interface IP
and allowed client subnet, e.g. --host 192.168.1.10 --allow 192.168.1.0/24.
HTTP is unencrypted. ONESVD_UPLOAD_LOCK accepts the SHA-256 hex digest
of a password for web changes. ONESVD_VERIFY_INTERVAL_SECS defaults to
86400 (daily), ONESVD_UPLOAD_TTL_SECS to 604800 (7 days), and
ONESVD_MIN_FREE_BYTES to 67108864. Set each to 0 to disable it.";

fn invalid(reason: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason.into())
}

fn parse<T: std::str::FromStr>(key: &str, value: Option<String>) -> io::Result<T> {
    value
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| invalid(format!("invalid {key}")))
}

fn run() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let mode = args.next().unwrap_or_default();
    #[cfg(windows)]
    if let Some(
        action @ ("start" | "stop" | "restart" | "status" | "logs" | "list" | "__instance"
        | "install-service" | "remove-service" | "__service"),
    ) = mode.to_str()
    {
        return managed::run(action, args);
    }
    let hash = match mode.to_str() {
        Some("--version" | "-V") => {
            let commit = env!("ONESVD_COMMIT");
            let build = if commit.is_empty() {
                "local build"
            } else {
                commit
            };
            println!("OneSVD {} ({build})", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("" | "--help" | "-h" | "help") => {
            println!("{USAGE}");
            return Ok(());
        }
        Some("hash") => true,
        Some("serve" | "up" | "tray") => false,
        _ => return Err(invalid("unknown command (see --help)")),
    };

    let mut jobs = 4usize;
    let mut host = Ipv4Addr::LOCALHOST;
    let mut allow: Option<String> = None;
    let mut port = 7777u16;
    let mut repeat = 1usize;
    let mut summary = false;
    let mut tree = false;
    let mut cached = false;
    let mut verify = false;
    let mut tray = false;
    let mut service_config: Option<PathBuf> = None;
    let mut path: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        let text = arg.to_string_lossy();
        let (key, val) = text
            .split_once('=')
            .map_or((text.as_ref(), None), |(k, v)| (k, Some(v)));
        let mut value = || {
            val.map(String::from)
                .or_else(|| args.next()?.into_string().ok())
        };
        match key {
            "--help" | "-h" => {
                println!("{USAGE}");
                return Ok(());
            }
            "--jobs" => jobs = parse(key, value())?,
            "--repeat" if hash => repeat = parse(key, value())?,
            "--json" if hash && val.is_none() => summary = true,
            "--tree" if hash && val.is_none() => tree = true,
            "--cached" if hash && val.is_none() => cached = true,
            "--verify" if val.is_none() => verify = true,
            "--tray" if !hash && val.is_none() => tray = true,
            "--service-config" if !hash => service_config = Some(parse(key, value())?),
            "--host" if !hash => host = parse(key, value())?,
            "--allow" if !hash => allow = Some(parse(key, value())?),
            "--port" if !hash => port = parse(key, value())?,
            "--" => {
                path = args.next().map(PathBuf::from);
                break;
            }
            _ if key.starts_with('-') => return Err(invalid(format!("unknown option {text}"))),
            _ => {
                path = Some(arg.into());
                break;
            }
        }
    }
    let root = path
        .or_else(|| env::var_os("ONESVD_ROOT").map(PathBuf::from))
        .filter(|p| !p.as_os_str().is_empty() && args.next().is_none())
        .ok_or_else(|| invalid("provide one directory or set ONESVD_ROOT"))?;
    if !(1..=64).contains(&jobs) {
        return Err(invalid("--jobs must be between 1 and 64"));
    }
    if !hash {
        if mode == "tray" {
            return service::tray(host, port, root);
        }
        service::prepare(service_config.as_deref())?;
        let network = web::network::Network::new(
            host,
            port,
            allow.as_deref(),
            ["ONESVD_TOKEN", "ONESVD_TOKEN_SHA256"]
                .iter()
                .any(|name| env::var(name).is_ok_and(|value| !value.trim().is_empty())),
        )?;
        if service_config.is_some() {
            if !root.is_dir() {
                return Err(invalid("service vault is unavailable"));
            }
        } else {
            fs::create_dir_all(&root)?;
        }
        let root = root.canonicalize()?;
        let shared = Shared::start_persistent(root.clone(), jobs, verify)?;
        return service::run(network, root, shared, tray);
    }
    if cached && verify {
        return Err(invalid("choose either --cached or --verify"));
    }
    if repeat == 0 || (summary && tree) {
        return Err(invalid(
            "use a positive --repeat and at most one of --json or --tree",
        ));
    }
    let mut out = io::BufWriter::new(io::stdout().lock());
    for _ in 0..repeat {
        let snapshot = if cached || verify {
            let start = std::time::Instant::now();
            let root = root.canonicalize()?;
            let mut cache = cache::Cache::open(&root, verify);
            let mut next = tree::scan_with_index(
                &root,
                jobs,
                None,
                &HashSet::new(),
                None,
                cache.as_ref().map(|c| &c.index),
            )?;
            if let Some(cache) = cache.as_mut() {
                cache.publish(None, &next);
            }
            next.elapsed_ns = start.elapsed().as_nanos() as u64;
            next
        } else {
            tree::scan(&root, jobs, None, &HashSet::new(), None)?
        };
        if tree {
            serde_json::to_writer(&mut out, &snapshot.root)?;
            writeln!(out)?;
        } else if summary {
            let mut stats = json!({
                "sha256": snapshot.root.sha256,
                "files": snapshot.files,
                "dirs": snapshot.dirs,
                "bytes": snapshot.bytes,
                "elapsed_ns": snapshot.elapsed_ns,
            });
            if cached || verify {
                stats["hashed_files"] = snapshot.hashed_files.into();
                stats["reused_files"] = (snapshot.files - snapshot.hashed_files).into();
                stats["hashed_bytes"] = snapshot.hashed_bytes.into();
            }
            writeln!(out, "{stats}")?;
        } else {
            writeln!(out, "{}", snapshot.root.sha256)?;
        }
        out.flush()?;
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("onesvd-rust: {error}");
            ExitCode::FAILURE
        }
    }
}
