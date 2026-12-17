use super::*;
use axum::{http::Method, middleware::Next};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use uuid::Uuid;
pub(super) mod lock;

struct Session {
    expires: Instant,
    writable: bool,
}

pub(super) const SESSION_TTL: u64 = 30 * 24 * 60 * 60;
pub(super) struct Auth {
    token: Option<[u8; 32]>,
    upload_lock: lock::WebLock,
    sessions: Mutex<HashMap<String, Session>>,
    changes: watch::Sender<()>,
}

fn header_value<'a>(headers: &'a HeaderMap, key: &str) -> &'a str {
    headers.get(key).and_then(|s| s.to_str().ok()).unwrap_or("")
}

fn session_id(headers: &HeaderMap) -> &str {
    header_value(headers, "cookie")
        .split(';')
        .find_map(|part| part.trim().strip_prefix("onesvd_session="))
        .unwrap_or("")
}

fn matches(secret: &[u8; 32], provided: &[u8]) -> bool {
    !provided.is_empty() && bool::from(secret[..].ct_eq(&Sha256::digest(provided)))
}

impl Auth {
    pub(super) fn from_env(root: &Path, root_id: &str) -> io::Result<Self> {
        let token = std::env::var("ONESVD_TOKEN").unwrap_or_default();
        let token = match std::env::var("ONESVD_TOKEN_SHA256") {
            Ok(hash) if !hash.is_empty() => {
                if !token.is_empty() {
                    return Err(crate::invalid(
                        "configure either ONESVD_TOKEN or ONESVD_TOKEN_SHA256",
                    ));
                }
                let mut verifier = [0; 32];
                hex::decode_to_slice(hash.trim(), &mut verifier)
                    .map_err(|_| crate::invalid("invalid ONESVD_TOKEN_SHA256 digest"))?;
                Some(verifier)
            }
            _ => (!token.is_empty()).then(|| Sha256::digest(token.as_bytes()).into()),
        };
        let key = std::env::var("ONESVD_UPLOAD_LOCK").unwrap_or_default();
        let upload_lock = if key.trim().is_empty() {
            None
        } else {
            let mut digest = [0u8; 32];
            hex::decode_to_slice(key.trim(), &mut digest).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "ONESVD_UPLOAD_LOCK must be a SHA-256 hex digest",
                )
            })?;
            Some(digest)
        };
        Ok(Self {
            token,
            upload_lock: lock::WebLock::load(root, root_id, upload_lock)?,
            sessions: Mutex::new(HashMap::new()),
            changes: watch::channel(()).0,
        })
    }

    pub(super) fn locked(&self) -> bool {
        self.upload_lock.active()
    }

    pub(super) async fn write_allowed(&self, key: &[u8]) -> bool {
        self.upload_lock.allows(key).await
    }

    pub(super) fn changes(&self) -> watch::Receiver<()> {
        self.changes.subscribe()
    }

    fn changed(&self) {
        self.changes.send_replace(());
    }

    fn state(&self, headers: &HeaderMap) -> Value {
        json!({"locked":self.locked(), "unlocked":self.unlocked(headers)})
    }

    pub(super) fn unlocked(&self, headers: &HeaderMap) -> bool {
        self.sessions
            .lock()
            .unwrap()
            .get(session_id(headers))
            .is_some_and(|s| s.writable && s.expires > Instant::now())
    }

    pub(super) fn token_ok(&self, headers: &HeaderMap, params: &Params) -> bool {
        let Some(token) = &self.token else {
            return true;
        };
        let provided = header_value(headers, "authorization")
            .split_once(' ')
            .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("bearer"))
            .map(|(_, value)| value)
            .or_else(|| params.get("token").map(String::as_str))
            .unwrap_or("");
        matches(token, provided.as_bytes())
    }

    pub(super) fn session_ok(&self, headers: &HeaderMap) -> bool {
        self.sessions
            .lock()
            .unwrap()
            .get(session_id(headers))
            .is_some_and(|s| s.expires > Instant::now())
    }

    pub(super) fn issue_session(&self, headers: &HeaderMap, writable: bool) -> String {
        let mut sessions = self.sessions.lock().unwrap();
        let now = Instant::now();
        sessions.retain(|_, session| session.expires > now);
        let id = session_id(headers);
        let id = if sessions.contains_key(id) {
            id.to_owned()
        } else {
            Uuid::new_v4().simple().to_string()
        };
        sessions.insert(
            id.clone(),
            Session {
                expires: now + Duration::from_secs(SESSION_TTL),
                writable,
            },
        );
        id
    }
}

pub(super) async fn authorize(
    State(app): State<App>,
    Query(params): Query<Params>,
    req: Request,
    next: Next,
) -> Response {
    let auth = &app.auth;
    if !(auth.token_ok(req.headers(), &params) || auth.session_ok(req.headers())) {
        if req.method() == Method::GET
            && header_value(req.headers(), "sec-fetch-mode") == "navigate"
        {
            return axum::response::Redirect::to("/").into_response();
        }
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, "Bearer")],
        )
            .into_response();
    }
    if req.method() == Method::POST
        && !matches!(
            req.uri().path(),
            "/session"
                | "/logout"
                | "/api/zip"
                | "/api/web-lock"
                | "/api/web-unlock"
                | "/api/web-relock"
        )
        && auth.locked()
        && !auth.unlocked(req.headers())
    {
        let key = req
            .headers()
            .get("x-upload-key")
            .map_or(&[][..], |h| h.as_bytes());
        if !auth.write_allowed(key).await {
            return Error(StatusCode::FORBIDDEN, "locked").into_response();
        }
    }
    next.run(req).await
}

fn session_cookie(id: &str, age: u64) -> header::HeaderValue {
    format!("onesvd_session={id}; Path=/; Max-Age={age}; HttpOnly; SameSite=Lax")
        .parse()
        .unwrap()
}

pub(super) fn cookie(id: &str, age: u64) -> Response {
    let value = session_cookie(id, age);
    ([(header::SET_COOKIE, value)], Json(json!({"ok":true}))).into_response()
}

pub(super) async fn session(State(app): State<App>, headers: HeaderMap) -> Response {
    let id = app.auth.issue_session(&headers, false);
    cookie(&id, SESSION_TTL)
}

pub(super) async fn logout(State(app): State<App>, headers: HeaderMap) -> Response {
    app.auth
        .sessions
        .lock()
        .unwrap()
        .remove(session_id(&headers));
    cookie("", 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sessions_require_server_issued_ids_and_writes_still_require_the_lock() {
        let auth = Auth {
            token: Some(Sha256::digest(b"example").into()),
            upload_lock: lock::WebLock::load(
                Path::new("."),
                "test",
                Some(Sha256::digest(b"upload").into()),
            )
            .unwrap(),
            sessions: Mutex::new(HashMap::new()),
            changes: watch::channel(()).0,
        };
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, "onesvd_session=unknown".parse().unwrap());
        assert!(!auth.session_ok(&h));
        let id = auth.issue_session(&h, false);
        assert_ne!(id, "unknown");
        h.insert(
            header::COOKIE,
            format!("onesvd_session={id}").parse().unwrap(),
        );
        assert!(auth.session_ok(&h));
        assert!(!auth.write_allowed(b"").await);
        assert!(!auth.write_allowed(b"example").await);
        assert!(auth.write_allowed(b"upload").await);
        auth.sessions.lock().unwrap().get_mut(&id).unwrap().expires = Instant::now();
        assert!(!auth.session_ok(&h));
    }
}
