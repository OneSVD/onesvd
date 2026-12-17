//! HTML form adapters. The API and forms share the same file operations.
use super::*;
use axum::{extract::Multipart, response::Redirect, Form};

pub(super) fn authenticated(app: &App, headers: &HeaderMap) -> bool {
    app.auth.token_ok(headers, &Params::new()) || app.auth.session_ok(headers)
}

fn redirect_cookie(cookie: Response) -> Response {
    let mut redirect = Redirect::to("/").into_response();
    redirect.headers_mut().insert(
        header::SET_COOKIE,
        cookie.headers()[header::SET_COOKIE].clone(),
    );
    redirect
}

pub(super) async fn login(
    State(app): State<App>,
    headers: HeaderMap,
    Form(body): Form<Params>,
) -> Response {
    if !app.auth.token_ok(&HeaderMap::new(), &body) {
        return ui::login(true);
    }
    let id = app.auth.issue_session(&headers, false);
    redirect_cookie(auth::cookie(&id, auth::SESSION_TTL))
}

pub(super) async fn logout(state: State<App>, headers: HeaderMap) -> Response {
    redirect_cookie(auth::logout(state, headers).await)
}

async fn key_ok(app: &App, form: &Params) -> bool {
    app.auth
        .write_allowed(form.get("key").map_or(&[][..], |s| s.as_bytes()))
        .await
}

fn locked() -> Response {
    ui::error(
        StatusCode::FORBIDDEN,
        "Check your upload password and try again.",
    )
}

// Wait briefly for the watcher before redirecting. Keep a large scan off the request path.
async fn finish(app: &App, old: u64, dir: &str, result: Result<impl Sized>) -> Response {
    if let Err(Error(status, reason)) = result {
        return ui::error(status, reason);
    }
    let mut feed = app.shared.subscribe();
    let ready = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        feed.wait_for(|s| s.version > old),
    )
    .await
    .is_ok();
    let pending = if ready { "" } else { "&pending=1" };
    Redirect::to(&format!("/?dir={}{}", ui::encode(dir), pending)).into_response()
}

pub(super) async fn mkdir(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<Params>,
    Form(form): Form<Params>,
) -> Response {
    if !authenticated(&app, &headers) {
        return ui::login(false);
    }
    if !key_ok(&app, &form).await {
        return locked();
    }
    let name = form.get("name").map_or("", String::as_str);
    if files::component(name).is_err() {
        return ui::error(StatusCode::BAD_REQUEST, "Choose a valid folder name.");
    }
    let dir = query.get("dir").map_or(".", String::as_str);
    let path = if dir == "." {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    };
    let old = app.shared.snapshot().version;
    let result = files::mkdir(
        State(app.clone()),
        Query(Params::from([("dir".to_string(), path)])),
    )
    .await;
    finish(&app, old, dir, result).await
}

pub(super) async fn delete(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<Params>,
    Form(form): Form<Params>,
) -> Response {
    if !authenticated(&app, &headers) {
        return ui::login(false);
    }
    if !key_ok(&app, &form).await {
        return locked();
    }
    if form.get("confirm").map(String::as_str) != Some("yes") {
        return ui::error(
            StatusCode::BAD_REQUEST,
            "Confirm deletion before removing an item.",
        );
    }
    let dir = query
        .get("path")
        .and_then(|s| s.rsplit_once('/'))
        .map_or(".", |(dir, _)| dir)
        .to_owned();
    let old = app.shared.snapshot().version;
    let result = files::delete(State(app.clone()), Query(query)).await;
    finish(&app, old, &dir, result).await
}

pub(super) async fn upload(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<Params>,
    mut body: Multipart,
) -> Response {
    if !authenticated(&app, &headers) {
        return ui::login(false);
    }
    // A locked form sends the password first. Check before touching staging,
    // with bounded memory even if the client sends a file instead of a key.
    if app.auth.locked() {
        let Ok(Some(mut field)) = body.next_field().await else {
            return locked();
        };
        if field.name() != Some("key") || field.file_name().is_some() {
            return locked();
        }
        let mut key = Vec::new();
        loop {
            match field.chunk().await {
                Ok(Some(data)) if key.len() + data.len() <= 4096 => key.extend_from_slice(&data),
                Ok(None) => break,
                _ => return locked(),
            }
        }
        if !app.auth.write_allowed(&key).await {
            return locked();
        }
    }
    let dir = query.get("dir").map_or(".", String::as_str);
    let old = app.shared.snapshot().version;
    let result = uploads::store(&app, dir, body).await;
    finish(&app, old, dir, result).await
}
