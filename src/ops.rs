//! A report for the owner's own monitoring: how the things the site depends on are doing and which
//! comments came in. It can also start a backup, and that is the only thing it changes.
//! Off unless `BERANDA_OPS_TOKEN` is set, and then open only to that token.

use crate::{
    AppState,
    auth::{Actor, ClientIp},
    backup,
    error::AppError,
    mail, util,
};
use axum::{
    Router,
    extract::State,
    http::{HeaderMap, HeaderValue, header},
    response::{IntoResponse, Response},
    routing::get,
};
use r2d2_sqlite::rusqlite::params;
use serde_json::{Value, json};
use std::time::{Duration, Instant};

const RECENT: i64 = 5;
const EXCERPT_CHARS: usize = 160;
const BUCKET_WAIT: Duration = Duration::from_secs(8);
/// A leaked token can't fill the bucket: one backup on request, then a wait.
const BACKUP_GAP: i64 = 300;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/ops/status", get(status))
        .route("/ops/comments", get(comments))
        .route("/ops/backup", get(backup_state).post(backup_now))
}

/// A wrong token and no token set look the same from outside: the page isn't there.
fn allowed(app: &AppState, headers: &HeaderMap) -> Result<(), AppError> {
    let sent = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
    match (&app.cfg.ops_token, sent) {
        // Hashed first so the comparison takes the same time whatever length was sent.
        (Some(token), Some(sent)) if util::ct_eq(&util::sha256_hex(&[token.as_bytes()]), &util::sha256_hex(&[sent.as_bytes()])) => Ok(()),
        _ => Err(AppError::NotFound),
    }
}

fn reply(body: Value) -> Response {
    let mut res = axum::Json(body).into_response();
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    res
}

fn check(name: &str, state: &str, note: impl Into<String>) -> Value {
    json!({ "name": name, "state": state, "note": note.into() })
}

async fn database(app: &AppState) -> Value {
    let started = Instant::now();
    let verdict = app.db.run(|c| Ok(c.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))?)).await;
    let took = started.elapsed().as_millis();
    let size = std::fs::metadata(app.cfg.data_dir.join("beranda.db")).map(|m| m.len() as i64).unwrap_or(0);
    match verdict {
        Ok(v) if v == "ok" => check("Database", "ok", format!("{}, checked in {took} ms", util::human_bytes(size))),
        Ok(v) => check("Database", "failing", v.lines().next().unwrap_or("damaged").to_string()),
        Err(_) => check("Database", "failing", "no answer"),
    }
}

/// One listing that matches nothing: it proves the keys work and the bucket answers without reading any object.
async fn bucket(app: &AppState, name: &str, bucket: Option<String>, unset: &str) -> Value {
    let (Some(s3), Some(bucket)) = (app.cfg.s3(), bucket) else { return check(name, "off", unset) };
    let started = Instant::now();
    let listing = tokio::task::spawn_blocking(move || s3.list(&bucket, "ops-check/"));
    match tokio::time::timeout(BUCKET_WAIT, listing).await {
        Ok(Ok(Ok(_))) => check(name, "ok", format!("answered in {} ms", started.elapsed().as_millis())),
        Ok(Ok(Err(why))) => check(name, "failing", why),
        Ok(Err(_)) => check(name, "failing", "the check itself broke"),
        Err(_) => check(name, "failing", format!("no answer in {} s", BUCKET_WAIT.as_secs())),
    }
}

async fn backups(app: &AppState) -> Value {
    if app.cfg.backup_bucket().is_none() {
        return check("Backups", "off", "no bucket set");
    }
    if app.site().backup_every == 0 {
        return check("Backups", "off", "schedule is off");
    }
    match backup::status(app).await {
        Ok(backup::Status { last: Some(last), ok: true, .. }) => check("Backups", "ok", format!("last {last}")),
        Ok(backup::Status { last: Some(last), note, .. }) => check("Backups", "failing", format!("{last}: {note}")),
        Ok(_) => check("Backups", "ok", "none taken yet"),
        Err(_) => check("Backups", "failing", "could not read the last result"),
    }
}

async fn status(State(app): State<AppState>, headers: HeaderMap) -> Result<Response, AppError> {
    allowed(&app, &headers)?;
    let media = app.cfg.media_bucket().map(|m| m.0.clone());
    let vault = app.cfg.backup_bucket().map(str::to_string);
    let (database, photos, vault, backups) = tokio::join!(
        database(&app),
        bucket(&app, "Photo storage", media, "on this server's disk"),
        bucket(&app, "Backup storage", vault, "no bucket set"),
        backups(&app)
    );
    let mail = if mail::ready(&app) { check("Mail", "ok", "server set") } else { check("Mail", "off", "no server set") };
    let human =
        if app.cfg.turnstile.is_some() { check("Human check", "ok", "keys set") } else { check("Human check", "off", "no keys set") };
    Ok(reply(json!({
        "up_seconds": util::now() - app.started,
        "checks": [database, photos, vault, backups, mail, human],
    })))
}

/// Starts a backup and answers at once; `backup_state` says how it went.
async fn backup_now(State(app): State<AppState>, ClientIp(ip): ClientIp, headers: HeaderMap) -> Result<Response, AppError> {
    allowed(&app, &headers)?;
    if app.cfg.backup_bucket().is_none() {
        return Ok(reply(json!({ "state": "off", "note": "no backup bucket set" })));
    }
    if let Some(ago) = backup::since_last_good(&app).await?.filter(|ago| *ago < BACKUP_GAP) {
        let wait = (BACKUP_GAP - ago + 59) / 60;
        return Ok(reply(
            json!({ "state": "recent", "note": format!("one was made {} min ago, the next can start in {wait} min", ago / 60) }),
        ));
    }
    let started = backup::spawn(&app, Actor::unsigned(ip, "Monitoring token".into()));
    Ok(reply(json!({ "state": if started { "started" } else { "running" }, "note": "" })))
}

async fn backup_state(State(app): State<AppState>, headers: HeaderMap) -> Result<Response, AppError> {
    allowed(&app, &headers)?;
    let status = backup::status(&app).await?;
    Ok(reply(json!({ "busy": backup::busy(&app), "ok": status.ok, "note": status.note, "last": status.last })))
}

fn excerpt(body: &str) -> String {
    let flat = body.split_whitespace().collect::<Vec<_>>().join(" ");
    match flat.char_indices().nth(EXCERPT_CHARS) {
        Some((cut, _)) => format!("{}…", flat[..cut].trim_end()),
        None => flat,
    }
}

/// The newest comments that weren't rejected. E-mail addresses and anything else about the visitor stay out.
async fn comments(State(app): State<AppState>, headers: HeaderMap) -> Result<Response, AppError> {
    allowed(&app, &headers)?;
    let base = app.cfg.base_url.clone();
    let (waiting, recent) = app
        .db
        .run(move |c| {
            let waiting: i64 = c.query_row("SELECT COUNT(*) FROM comments WHERE status = 'pending'", [], |r| r.get(0))?;
            let recent = c
                .prepare(
                    "SELECT c.author, c.body, c.status, c.created_at, p.title, p.kind, p.slug \
                     FROM comments c JOIN posts p ON p.id = c.post_id \
                     WHERE c.status <> 'rejected' ORDER BY c.created_at DESC, c.id DESC LIMIT ?1",
                )?
                .query_map(params![RECENT], |r| {
                    Ok(json!({
                        "author": r.get::<_, String>(0)?,
                        "excerpt": excerpt(&r.get::<_, String>(1)?),
                        "waiting": r.get::<_, String>(2)? == "pending",
                        "at": r.get::<_, i64>(3)?,
                        "post": r.get::<_, String>(4)?,
                        "url": format!("{base}/{}/{}", r.get::<_, String>(5)?, r.get::<_, String>(6)?),
                    }))
                })?
                .collect::<Result<Vec<_>, _>>()?;
            Ok((waiting, recent))
        })
        .await?;
    Ok(reply(json!({ "waiting": waiting, "recent": recent, "queue": format!("{}/admin/comments", app.cfg.base_url) })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn excerpts_are_one_line_and_cut_on_a_character() {
        assert_eq!(excerpt("two\n\nlines  here"), "two lines here");
        let long = "é".repeat(EXCERPT_CHARS + 5);
        let cut = excerpt(&long);
        assert_eq!(cut.chars().count(), EXCERPT_CHARS + 1);
        assert!(cut.ends_with('…'));
    }
}
