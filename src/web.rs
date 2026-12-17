//! The browser interface, API and watcher share one Rust server and origin.
mod actions;
mod auth;
mod files;
mod graph;
#[cfg(test)]
mod listener_tests;
mod live;
mod manage;
pub(crate) mod network;
mod ui;
mod uploads;

use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, FromRequestParts, Query, Request, State, WebSocketUpgrade},
    http::{header, HeaderMap, StatusCode},
    middleware,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::watch;

use crate::Shared;

type App = Arc<Server>;
type Params = HashMap<String, String>;
type Result<T> = std::result::Result<T, Error>;

struct Server {
    root: PathBuf,
    root_id: String,
    shared: Shared,
    auth: auth::Auth,
    uploads: uploads::Uploads,
    frames: watch::Receiver<Arc<live::Frame>>,
    log: Mutex<Vec<Value>>,
    log_tx: watch::Sender<String>,
}

impl Server {
    fn event(&self, line: String) {
        let mut log = self.log.lock().unwrap();
        if log.len() >= 30 {
            log.remove(0);
        }
        log.push(json!({"at": now_ms(), "level":"info", "line":line}));
        self.log_tx
            .send_replace(json!({"kind":"hublog", "lines":*log}).to_string());
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

#[derive(Debug)]
struct Error(StatusCode, &'static str);

fn bad(reason: &'static str) -> Error {
    Error(StatusCode::BAD_REQUEST, reason)
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => Self(StatusCode::NOT_FOUND, "not found"),
            io::ErrorKind::PermissionDenied => Self(StatusCode::FORBIDDEN, "permission denied"),
            io::ErrorKind::AlreadyExists => Self(StatusCode::CONFLICT, "already exists"),
            io::ErrorKind::StorageFull => {
                Self(StatusCode::INSUFFICIENT_STORAGE, "insufficient storage")
            }
            _ => {
                eprintln!("storage error: {e}");
                Self(StatusCode::INTERNAL_SERVER_ERROR, "storage error")
            }
        }
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.1}))).into_response()
    }
}

pub async fn serve(network: network::Network, root: PathBuf, shared: Shared) -> io::Result<()> {
    serve_ready(network, root, shared, || Ok(())).await
}

pub(crate) fn vault_id(root: &Path) -> String {
    hex::encode(&Sha256::digest(root.to_string_lossy().as_bytes())[..8])
}

// A managed launch only succeeds after binding and initializing the vault.
pub(crate) async fn serve_ready(
    network: network::Network,
    root: PathBuf,
    shared: Shared,
    ready: impl FnOnce() -> io::Result<()>,
) -> io::Result<()> {
    let listener = tokio::net::TcpListener::bind(network.bind).await?;
    let app = listener_app(&server_router(root, shared)?, network);
    println!("OneSVD listening at http://{}/", listener.local_addr()?);
    ready()?;
    serve_listener(listener, app).await
}

// Build a single vault even when the service has both local and LAN listeners.
// Upload reservations, auth sessions, web locks and live events are shared.
pub(crate) fn server_router(root: PathBuf, shared: Shared) -> io::Result<Router> {
    let root = root.canonicalize()?;
    let root_id = vault_id(&root);
    let app = Arc::new(Server {
        uploads: uploads::Uploads::new(&root, &root_id)?,
        frames: live::frames(&shared),
        auth: auth::Auth::from_env(&root, &root_id)?,
        log: Mutex::new(Vec::new()),
        log_tx: watch::channel(String::new()).0,
        root,
        root_id,
        shared,
    });
    app.event("Local server started".into());
    uploads::Uploads::start_cleanup(&app);

    let api =
        Router::new()
            .route("/api/tree", get(tree))
            .route("/api/events", get(live::events))
            .route("/api/status", get(live::status))
            .route(
                "/api/storage",
                get(|State(app): State<App>| async move {
                    app.uploads
                        .stats(&app.shared)
                        .map(Json)
                        .map_err(Error::from)
                }),
            )
            .route("/api/integrity", get(integrity_report))
            .route("/api/integrity/schedule", post(integrity_schedule))
            .route(
                "/api/integrity/verify",
                post(|State(app): State<App>| async move {
                    app.shared.verify_now();
                    StatusCode::ACCEPTED
                }),
            )
            .route("/api/integrity/ack", post(acknowledge))
            .route("/api/export", get(ui::export))
            .route(
                "/api/cache",
                get(|State(app): State<App>| async move {
                    Json(json!({"startup":app.shared.startup()}))
                }),
            )
            .route("/session", post(auth::session))
            .route("/logout", post(auth::logout))
            .route(
                "/api/web-lock",
                get(auth::lock::state).post(auth::lock::configure),
            )
            .route("/api/web-unlock", post(auth::lock::unlock))
            .route("/api/web-relock", post(auth::lock::relock))
            .route(
                "/unlock",
                post(|State(app): State<App>| async move {
                    Json(json!({"ok":true, "locked":app.auth.locked()}))
                }),
            )
            .route("/file", get(files::file))
            .route("/file/{*path}", get(files::file))
            .route("/download", get(files::file))
            .route("/zip", get(files::archive))
            .route("/delete", post(files::delete))
            .route("/mkdir", post(files::mkdir))
            .route(
                "/upload",
                post(uploads::multipart).layer(DefaultBodyLimit::disable()),
            )
            .route("/upload/init", post(uploads::init))
            .route(
                "/upload/chunk",
                post(uploads::chunk).layer(DefaultBodyLimit::max(16 << 20)),
            )
            .route("/upload/status", get(uploads::status))
            .route("/upload/cancel", post(uploads::cancel))
            .route("/upload/finish", post(uploads::finish))
            .merge(manage::routes())
            .route_layer(middleware::from_fn_with_state(app.clone(), auth::authorize));
    let router = api
        .route("/", get(home))
        .route("/assets/{name}", get(ui::asset))
        .route("/ws", get(home))
        .route(
            "/login",
            post(actions::login).layer(DefaultBodyLimit::max(8192)),
        )
        .route("/sign-out", post(actions::logout))
        .route("/ui/mkdir", post(actions::mkdir))
        .route("/ui/delete", post(actions::delete))
        .route(
            "/ui/upload",
            post(actions::upload).layer(DefaultBodyLimit::disable()),
        )
        .route("/health", get(|| async { Json(json!({"ok":true})) }))
        .with_state(app);
    Ok(router)
}

pub(crate) fn listener_app(router: &Router, network: network::Network) -> Router {
    router.clone().layer(middleware::from_fn_with_state(
        network,
        network::local_origin,
    ))
}

pub(crate) async fn serve_listener(
    listener: tokio::net::TcpListener,
    router: Router,
) -> io::Result<()> {
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
    )
    .await
}

async fn tree(State(app): State<App>) -> Response {
    let mut feed = app.shared.subscribe();
    let snapshot = match tokio::time::timeout(
        std::time::Duration::from_secs(10),
        feed.wait_for(|s| s.version > 0),
    )
    .await
    {
        Ok(Ok(current)) => current.clone(),
        _ => return StatusCode::SERVICE_UNAVAILABLE.into_response(),
    };
    tokio::task::spawn_blocking(move || Json(&snapshot.root).into_response())
        .await
        .unwrap_or_else(|_| StatusCode::INTERNAL_SERVER_ERROR.into_response())
}

async fn integrity_report(
    State(app): State<App>,
    Query(params): Query<Params>,
) -> Result<Json<Value>> {
    let query = params.get("q").cloned().unwrap_or_default();
    let alerts = params.get("alerts").is_some_and(|value| value == "1");
    let before = params
        .get("before")
        .and_then(|s| s.parse().ok())
        .unwrap_or(0);
    let watched_path = ui::display_root(&app.root);
    let mut report =
        tokio::task::spawn_blocking(move || app.shared.integrity().report(&query, alerts, before))
            .await
            .map_err(io::Error::other)??;
    report["watched_path"] = Value::String(watched_path);
    Ok(Json(report))
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Schedule {
    // A required field distinguishes explicit null (restore default) from an empty request.
    interval: Value,
}

async fn integrity_schedule(
    State(app): State<App>,
    Json(input): Json<Schedule>,
) -> Result<Json<Value>> {
    let interval = match input.interval {
        Value::Null => None,
        value => Some(
            value
                .as_u64()
                .filter(|v| *v <= crate::integrity::MAX_INTERVAL)
                .ok_or_else(|| {
                    bad("interval must be whole seconds from 0 through 31536000, or null")
                })?,
        ),
    };
    tokio::task::spawn_blocking(move || {
        app.shared.integrity().set_schedule(interval)?;
        // Wake the watcher so shortening the interval takes effect immediately,
        // even if the previous schedule was disabled and no files are changing.
        app.shared.refresh();
        Ok(Json(app.shared.integrity().summary()))
    })
    .await
    .map_err(io::Error::other)?
}

async fn acknowledge(State(app): State<App>, Query(params): Query<Params>) -> Result<StatusCode> {
    let through = params
        .get("through")
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| bad("missing review position"))?;
    tokio::task::spawn_blocking(move || app.shared.integrity().acknowledge(through))
        .await
        .map_err(io::Error::other)??;
    Ok(StatusCode::NO_CONTENT)
}

async fn home(State(app): State<App>, Query(params): Query<Params>, req: Request) -> Response {
    if !req.headers().contains_key(header::UPGRADE) {
        if !actions::authenticated(&app, req.headers()) {
            return ui::login(false);
        }
        let signed_in = app.auth.session_ok(req.headers());
        let unlocked = app.auth.unlocked(req.headers());
        return ui::home(app, params, signed_in, unlocked).await;
    }
    let authed = app.auth.token_ok(req.headers(), &params);
    let (mut parts, _) = req.into_parts();
    match WebSocketUpgrade::from_request_parts(&mut parts, &app).await {
        Ok(upgrade) => upgrade.on_upgrade(move |ws| live::socket(ws, app, authed)),
        Err(e) => e.into_response(),
    }
}
