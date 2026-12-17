//! Launch the same server in a terminal or under a supervised background task.
use crate::{invalid, web, Shared};
use std::{
    collections::BTreeMap,
    env, fs, io,
    net::Ipv4Addr,
    path::{Path, PathBuf},
};

#[cfg(windows)]
mod windows;

// This deliberately isn't a shell or a general-purpose .env loader. Only
// settings understood by OneSVD may come from the installed service file.
fn parse_config(text: &str) -> io::Result<BTreeMap<&str, &str>> {
    let mut settings = BTreeMap::new();
    for line in text.trim_start_matches('\u{feff}').lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, value) = line
            .split_once('=')
            .ok_or_else(|| invalid("bad service config"))?;
        let valid = match name {
            "ONESVD_TOKEN_SHA256" | "ONESVD_UPLOAD_LOCK" => {
                value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
            }
            "ONESVD_CACHE_DIR" => Path::new(value).is_absolute(),
            "ONESVD_VERIFY_INTERVAL_SECS"
            | "ONESVD_UPLOAD_TTL_SECS"
            | "ONESVD_MIN_FREE_BYTES"
            | "ONESVD_QUOTA_BYTES" => value.parse::<u64>().is_ok(),
            _ => false,
        };
        if !valid || value.contains(['\0', '\r']) || settings.insert(name, value).is_some() {
            // Never echo settings, even if someone supplied a plaintext secret.
            return Err(invalid("invalid or duplicate OneSVD service setting"));
        }
    }
    Ok(settings)
}

/// Called exactly once, from main, before the watcher or Tokio creates threads.
pub(crate) fn prepare(config: Option<&Path>) -> io::Result<()> {
    if let Some(path) = config {
        if !path.is_absolute() || !fs::symlink_metadata(path)?.is_file() {
            return Err(invalid(
                "--service-config requires an absolute regular file path",
            ));
        }
        let text = fs::read_to_string(path)?;
        let settings = parse_config(&text)?;
        if settings.contains_key("ONESVD_TOKEN_SHA256") {
            // A service verifier must not conflict with an inherited development token.
            env::remove_var("ONESVD_TOKEN");
        }
        for (key, value) in settings {
            env::set_var(key, value);
        }
    }
    Ok(())
}

pub(crate) fn run(
    network: web::network::Network,
    root: PathBuf,
    shared: Shared,
    with_tray: bool,
) -> io::Result<()> {
    let runtime = tokio::runtime::Runtime::new()?;
    if !with_tray {
        return runtime.block_on(web::serve(network, root, shared));
    }
    #[cfg(windows)]
    {
        // The native message loop belongs to the foreground thread. Let the
        // scheduler see real server failures, and exit successfully on Quit.
        let task = runtime.spawn(web::serve(network, root.clone(), shared));
        windows::show(network.bind, root, Some(&task))?;
        if task.is_finished() {
            return runtime.block_on(task).map_err(io::Error::other)?;
        }
        task.abort();
        Ok(())
    }
    #[cfg(not(windows))]
    Err(invalid("--tray is available on Windows only"))
}

/// A boot task in Session 0 cannot own a notification icon. This command
/// runs in the signed-in user's desktop and never starts a second server.
pub(crate) fn tray(host: Ipv4Addr, port: u16, root: PathBuf) -> io::Result<()> {
    #[cfg(windows)]
    {
        if port == 0 || host.is_unspecified() || host.is_multicast() || host.is_broadcast() {
            return Err(invalid(
                "tray requires a specific local IPv4 address and port",
            ));
        }
        windows::show(
            std::net::SocketAddrV4::new(host, port),
            root.canonicalize()?,
            None,
        )
    }
    #[cfg(not(windows))]
    {
        let _ = (host, port, root);
        Err(invalid("tray is available on Windows only"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_accepts_qualified_settings_only() {
        let text = format!(
            "ONESVD_TOKEN_SHA256={}\r\nONESVD_VERIFY_INTERVAL_SECS=60\r\n",
            "a".repeat(64)
        );
        assert_eq!(parse_config(&text).unwrap().len(), 2);
        for bad in [
            "ONESVD_TOKEN=secret",
            "ONESVD_TOKEN_SHA256=x",
            "PATH=test",
            "ONESVD_CACHE_DIR=relative",
            "ONESVD_MIN_FREE_BYTES=-1",
            "ONESVD_QUOTA_BYTES=1\nONESVD_QUOTA_BYTES=2",
        ] {
            assert!(parse_config(bad).is_err());
        }
    }
}
