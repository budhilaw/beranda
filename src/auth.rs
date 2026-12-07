use crate::{AppState, error::AppError, util};
use argon2::{Argon2, PasswordHasher, PasswordVerifier};
use axum::{
    extract::{ConnectInfo, FromRequestParts, Request, State},
    http::{Extensions, HeaderMap, Method, header, request::Parts},
    middleware::Next,
    response::{IntoResponse, Redirect, Response},
};
use r2d2_sqlite::rusqlite::{OptionalExtension, params};
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::Mutex,
};

const SESSION_DAYS: i64 = 30;

pub fn hash_password(password: &str) -> anyhow::Result<String> {
    Argon2::default().hash_password(password.as_bytes()).map(|h| h.to_string()).map_err(|e| anyhow::anyhow!("{e}"))
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    Argon2::default().verify_password(password.as_bytes(), hash).is_ok()
}

pub fn cookie_name(secure: bool) -> &'static str {
    if secure { "__Host-beranda" } else { "beranda" }
}

pub fn read_cookie<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get_all(header::COOKIE).iter().filter_map(|v| v.to_str().ok()).flat_map(|v| v.split(';')).find_map(|pair| {
        let (k, v) = pair.trim().split_once('=')?;
        (k == name).then_some(v)
    })
}

/// Creates a session and returns the `Set-Cookie` value. Only a hash of the token is stored.
pub async fn start_session(app: &AppState, ip: IpAddr, headers: &HeaderMap) -> Result<String, AppError> {
    let token = util::random_token();
    let hash = util::sha256_hex(&[token.as_bytes()]);
    let expires = util::now() + SESSION_DAYS * 86_400;
    let agent: String = user_agent(headers).chars().take(300).collect();
    let device = device_label(&agent);
    app.db
        .run(move |c| {
            let now = util::now();
            c.execute("DELETE FROM sessions WHERE expires_at < ?1", [now])?;
            c.execute(
                "INSERT INTO sessions (token_hash, expires_at, created_at, device, ip, seen_at, seen_ip, agent) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?3, ?5, ?6)",
                params![hash, expires, now, device, ip.to_string(), agent],
            )?;
            Ok(())
        })
        .await?;
    let secure = app.cfg.secure_cookies();
    Ok(format!(
        "{}={token}; Path=/; Max-Age={}; HttpOnly; SameSite=Lax{}",
        cookie_name(secure),
        SESSION_DAYS * 86_400,
        if secure { "; Secure" } else { "" }
    ))
}

fn user_agent(headers: &HeaderMap) -> &str {
    headers.get(header::USER_AGENT).and_then(|v| v.to_str().ok()).unwrap_or("")
}

const BROWSERS: &[(&str, &str)] =
    &[("Edg/", "Edge"), ("OPR/", "Opera"), ("Firefox/", "Firefox"), ("Chrome/", "Chrome"), ("Safari/", "Safari")];
const SYSTEMS: &[(&str, &str)] =
    &[("iPhone", "iPhone"), ("iPad", "iPad"), ("Android", "Android"), ("Mac OS X", "macOS"), ("Windows", "Windows"), ("Linux", "Linux")];

fn pick(agent: &str, pairs: &'static [(&str, &str)]) -> Option<(&'static str, &'static str)> {
    pairs.iter().find(|(needle, _)| agent.contains(needle)).copied()
}

/// "Firefox on macOS" from a User-Agent header. Good enough to tell your own devices apart.
fn device_label(agent: &str) -> String {
    match (pick(agent, BROWSERS), pick(agent, SYSTEMS)) {
        (Some((_, b)), Some((_, s))) => format!("{b} on {s}"),
        (Some((_, one)), None) | (None, Some((_, one))) => one.to_string(),
        (None, None) => "Unknown device".to_string(),
    }
}

/// "Chrome 131": the browser with its major version. Safari keeps its version under `Version/`.
fn browser_label(agent: &str) -> Option<String> {
    let (needle, name) = pick(agent, BROWSERS)?;
    let marker = if name == "Safari" { "Version/" } else { needle };
    let major: String = agent.split(marker).nth(1).unwrap_or("").chars().take_while(char::is_ascii_digit).collect();
    Some(if major.is_empty() { name.to_string() } else { format!("{name} {major}") })
}

/// Which outline to draw beside a session: `phone`, `tablet` or `laptop`.
fn device_kind(agent: &str) -> &'static str {
    if agent.contains("iPad") || (agent.contains("Android") && !agent.contains("Mobile")) {
        "tablet"
    } else if agent.contains("iPhone") || agent.contains("Android") {
        "phone"
    } else {
        "laptop"
    }
}

pub struct Session {
    pub id: String,
    pub device: String,
    pub browser: String,
    pub system: String,
    pub kind: &'static str,
    pub ip: String,
    pub seen_ip: String,
    pub started: String,
    pub seen: String,
    pub expires: String,
    pub current: bool,
}

impl Session {
    /// True when the session has since been used from an address other than the one it signed in from.
    pub fn moved(&self) -> bool {
        !self.seen_ip.is_empty() && self.seen_ip != self.ip
    }
}

fn session_key(headers: &HeaderMap, secure: bool) -> Option<String> {
    read_cookie(headers, cookie_name(secure)).map(|token| util::sha256_hex(&[token.as_bytes()]))
}

/// Live sessions, newest first. The id is a prefix of the stored hash, enough to name one in a form.
pub async fn sessions(app: &AppState, headers: &HeaderMap) -> Result<Vec<Session>, AppError> {
    let own = session_key(headers, app.cfg.secure_cookies()).unwrap_or_default();
    let offset = app.site().utc_offset;
    app.db
        .run(move |c| {
            let own = own.as_str();
            let mut stmt = c.prepare_cached(
                "SELECT token_hash, device, ip, created_at, seen_at, seen_ip, agent, expires_at FROM sessions \
                 WHERE expires_at > ?1 ORDER BY token_hash = ?2 DESC, seen_at DESC, created_at DESC, token_hash",
            )?;
            let now = util::now();
            let rows = stmt.query_map(params![now, own], |r| {
                let hash: String = r.get(0)?;
                let device: String = r.get(1)?;
                let (created, seen): (i64, i64) = (r.get(3)?, r.get(4)?);
                let agent: String = r.get(6)?;
                let current = hash == own;
                Ok(Session {
                    id: hash.chars().take(16).collect(),
                    browser: browser_label(&agent).unwrap_or_else(|| device.clone()),
                    system: pick(&agent, SYSTEMS).map(|(_, name)| name.to_string()).unwrap_or_default(),
                    kind: device_kind(if agent.is_empty() { &device } else { &agent }),
                    device,
                    ip: r.get(2)?,
                    seen_ip: r.get(5)?,
                    started: if created == 0 { "Before this was recorded".into() } else { util::date_time(created, offset) },
                    seen: match seen {
                        _ if current => "Now".into(),
                        0 => "Not recorded".into(),
                        _ => util::ago(seen, now, offset),
                    },
                    expires: util::date_long(r.get(7)?, offset),
                    current,
                })
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
}

/// Ends one other session by id, or every other session when `id` is `None`.
pub async fn revoke_sessions(app: &AppState, headers: &HeaderMap, id: Option<String>) -> Result<(), AppError> {
    let own = session_key(headers, app.cfg.secure_cookies()).unwrap_or_default();
    app.db
        .run(move |c| {
            match id {
                Some(id) if id.len() == 16 && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
                    c.execute("DELETE FROM sessions WHERE token_hash <> ?1 AND substr(token_hash, 1, 16) = ?2", params![own, id])?;
                }
                Some(_) => return Err(AppError::NotFound),
                None => {
                    c.execute("DELETE FROM sessions WHERE token_hash <> ?1", [own])?;
                }
            }
            Ok(())
        })
        .await
}

pub async fn end_session(app: &AppState, headers: &HeaderMap) -> Result<String, AppError> {
    let secure = app.cfg.secure_cookies();
    if let Some(token) = read_cookie(headers, cookie_name(secure)) {
        let hash = util::sha256_hex(&[token.as_bytes()]);
        app.db.run(move |c| Ok(c.execute("DELETE FROM sessions WHERE token_hash = ?1", [hash])?)).await?;
    }
    Ok(format!("{}=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax{}", cookie_name(secure), if secure { "; Secure" } else { "" }))
}

/// Checks the session cookie. Given an address, it also notes when and where the session was
/// last used, at most once a minute so ordinary browsing doesn't write on every request.
async fn signed_in(app: &AppState, headers: &HeaderMap, seen_from: Option<IpAddr>) -> bool {
    let Some(token) = read_cookie(headers, cookie_name(app.cfg.secure_cookies())) else { return false };
    let hash = util::sha256_hex(&[token.as_bytes()]);
    app.db
        .run(move |c| {
            let now = util::now();
            let seen: Option<i64> = c
                .prepare_cached("SELECT seen_at FROM sessions WHERE token_hash = ?1 AND expires_at > ?2")?
                .query_row(params![hash, now], |r| r.get(0))
                .optional()?;
            if let (Some(seen), Some(ip)) = (seen, seen_from)
                && now - seen >= 60
            {
                c.execute("UPDATE sessions SET seen_at = ?1, seen_ip = ?2 WHERE token_hash = ?3", params![now, ip.to_string(), hash])?;
            }
            Ok(seen.is_some())
        })
        .await
        .unwrap_or(false)
}

/// Who did something: the address and a short device name, kept with each activity entry.
pub struct Actor {
    pub ip: IpAddr,
    pub device: String,
}

impl Actor {
    pub fn new(ip: IpAddr, headers: &HeaderMap) -> Self {
        Self { ip, device: device_label(user_agent(headers)) }
    }
}

const ACTIVITY_KEPT: i64 = 500;

/// Adds a line to the owner's activity log and trims it to the newest entries.
pub async fn record(app: &AppState, who: &Actor, event: &'static str, detail: &str) -> Result<(), AppError> {
    let (ip, device) = (who.ip.to_string(), who.device.clone());
    let detail: String = detail.chars().take(200).collect();
    app.db
        .run(move |c| {
            c.execute(
                "INSERT INTO activity (at, event, detail, ip, device) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![util::now(), event, detail, ip, device],
            )?;
            c.execute("DELETE FROM activity WHERE id <= (SELECT max(id) FROM activity) - ?1", [ACTIVITY_KEPT])?;
            Ok(())
        })
        .await
}

pub struct Entry {
    pub what: &'static str,
    pub detail: String,
    pub when: String,
    pub when_iso: String,
    pub ip: String,
    pub device: String,
    /// Sign-in trouble, shown with a label so it stands out from routine edits.
    pub warn: bool,
}

fn event_text(event: &str) -> &'static str {
    match event {
        "login_ok" => "Signed in",
        "login_failed" => "Sign-in failed",
        "login_locked" => "Sign-in blocked after too many tries",
        "logout" => "Signed out",
        "password_changed" => "Changed the password",
        "sessions_revoked" => "Signed out other devices",
        "two_step_on" => "Turned on two-step sign-in",
        "two_step_off" => "Turned off two-step sign-in",
        "settings_saved" => "Saved settings",
        "post_created" => "Created a draft",
        "post_saved" => "Edited",
        "post_published" => "Published",
        "post_unpublished" => "Moved back to drafts",
        "post_deleted" => "Deleted",
        "comment_approved" => "Approved a comment",
        "comment_rejected" => "Rejected a comment",
        "comment_deleted" => "Deleted a comment",
        "media_uploaded" => "Uploaded media",
        "media_deleted" => "Deleted media",
        "gallery_saved" => "Changed the gallery",
        "backup_downloaded" => "Downloaded a backup",
        "backup_made" => "Backed up to the bucket",
        "key_created" => "Created an API key",
        "key_revoked" => "Revoked an API key",
        "key_locked" => "API blocked after too many wrong keys",
        "reauth_failed" => "Wrong password or code on a protected step",
        _ => "Something else",
    }
}

/// The newest activity entries, at most `limit`.
pub async fn activity(app: &AppState, limit: i64) -> Result<Vec<Entry>, AppError> {
    let offset = app.site().utc_offset;
    app.db
        .run(move |c| {
            let mut stmt = c.prepare_cached("SELECT at, event, detail, ip, device FROM activity ORDER BY id DESC LIMIT ?1")?;
            let rows = stmt.query_map([limit], |r| {
                let at: i64 = r.get(0)?;
                let event: String = r.get(1)?;
                Ok(Entry {
                    what: event_text(&event),
                    detail: r.get(2)?,
                    when: util::date_time(at, offset),
                    when_iso: util::rfc3339(at),
                    ip: r.get(3)?,
                    device: r.get(4)?,
                    warn: matches!(event.as_str(), "login_failed" | "login_locked" | "key_locked" | "reauth_failed"),
                })
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
}

pub struct Admin(pub Actor);

impl FromRequestParts<AppState> for Admin {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Response> {
        let ip = client_ip(app, &parts.headers, &parts.extensions);
        if signed_in(app, &parts.headers, Some(ip)).await {
            return Ok(Admin(Actor::new(ip, &parts.headers)));
        }
        if parts.method == Method::GET {
            Err(Redirect::to("/admin/login").into_response())
        } else {
            Err(AppError::Forbidden.into_response())
        }
    }
}

pub struct MaybeAdmin(pub bool);

impl FromRequestParts<AppState> for MaybeAdmin {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Self::Rejection> {
        Ok(MaybeAdmin(signed_in(app, &parts.headers, None).await))
    }
}

pub struct ClientIp(pub IpAddr);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, app: &AppState) -> Result<Self, Self::Rejection> {
        Ok(ClientIp(client_ip(app, &parts.headers, &parts.extensions)))
    }
}

fn client_ip(app: &AppState, headers: &HeaderMap, extensions: &Extensions) -> IpAddr {
    let peer = extensions.get::<ConnectInfo<SocketAddr>>().map(|c| c.0.ip()).unwrap_or(IpAddr::from([0, 0, 0, 0]));
    if !app.cfg.trust_proxy {
        return peer;
    }
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    // The right-most entry is the one our own proxy added; anything left of it is client-supplied.
    let forwarded = header("cf-connecting-ip")
        .or_else(|| header("x-forwarded-for").and_then(|v| v.rsplit(',').next()))
        .and_then(|v| v.trim().parse().ok());
    forwarded.unwrap_or(peer)
}

/// One line per security event on stderr. Anything a visitor typed goes through `{:?}`,
/// so it can't forge extra lines.
pub fn log_event(event: &str, ip: IpAddr, detail: &str) {
    let detail: String = detail.chars().filter(|c| !c.is_control()).collect();
    eprintln!("{} security event={event} ip={ip} {detail}", util::rfc3339(util::now()));
}

pub async fn same_origin(State(app): State<AppState>, req: Request, next: Next) -> Response {
    // The API door signs requests with a key in a header and checks the origin itself.
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) || req.uri().path() == "/mcp" {
        return next.run(req).await;
    }
    let headers = req.headers();
    let text = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok());
    let allowed = match text(header::ORIGIN) {
        Some(origin) => {
            let host = text(header::HOST).unwrap_or("");
            origin == app.cfg.base_url || origin.split_once("://").is_some_and(|(_, h)| h == host)
        }
        None => headers.get("sec-fetch-site").is_some_and(|v| v == "same-origin"),
    };
    if allowed {
        return next.run(req).await;
    }
    let detail = format!("method={} path={:?} origin={:?}", req.method(), req.uri().path(), text(header::ORIGIN).unwrap_or(""));
    log_event("origin_refused", client_ip(&app, headers, req.extensions()), &detail);
    AppError::Forbidden.into_response()
}

/// (attempts, window start) for each bucket and address.
type Windows = HashMap<(&'static str, IpAddr), (u32, i64)>;

#[derive(Default)]
pub struct Limiter(Mutex<Windows>);

impl Limiter {
    pub fn blocked(&self, bucket: &'static str, ip: IpAddr, max: u32, window: i64) -> bool {
        let map = self.0.lock().unwrap();
        map.get(&(bucket, ip)).is_some_and(|(n, start)| *n >= max && util::now() - start < window)
    }

    /// Counts one more try and returns how many there have been in this window.
    pub fn record(&self, bucket: &'static str, ip: IpAddr, window: i64) -> u32 {
        let now = util::now();
        let mut map = self.0.lock().unwrap();
        if map.len() > 4096 {
            map.retain(|_, (_, start)| now - *start < 3600);
        }
        let entry = map.entry((bucket, ip)).or_insert((0, now));
        if now - entry.1 >= window {
            *entry = (0, now);
        }
        entry.0 += 1;
        entry.0
    }

    pub fn clear(&self, bucket: &'static str, ip: IpAddr) {
        self.0.lock().unwrap().remove(&(bucket, ip));
    }
}
