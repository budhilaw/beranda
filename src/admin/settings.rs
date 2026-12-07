use super::{Chrome, chrome};
use crate::{
    AppState, apikey,
    auth::{self, Actor, Admin, Entry, Session},
    backup,
    error::AppError,
    mail, media, models,
    site::{self, Site},
    totp, util, view,
};
use askama::Template;
use axum::{
    Form, Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use r2d2_sqlite::rusqlite::params;
use serde::Deserialize;
use std::sync::Arc;
use tower::ServiceExt;
use tower_http::services::ServeFile;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/settings", get(settings_page).post(save_settings))
        .route("/admin/password", post(change_password))
        .route("/admin/sessions/revoke", post(revoke))
        .route("/admin/2fa/start", post(two_step_start))
        .route("/admin/2fa/confirm", post(two_step_confirm))
        .route("/admin/2fa/off", post(two_step_off))
        .route("/admin/mail/test", post(mail_test))
        .route("/admin/backup", post(download_backup))
        .route("/admin/backup/run", post(backup_now))
        .route("/admin/keys", post(create_key))
        .route("/admin/keys/revoke", post(revoke_key))
}

/// The API keys tab: the list, the half-filled form after a mistake, and a new key on the one page that shows it.
#[derive(Default)]
struct Keys {
    list: Vec<apikey::Listed>,
    fresh: Option<apikey::Made>,
    error: Option<String>,
    name: String,
    picked: Vec<String>,
    days: i64,
    address: String,
    full: bool,
}

impl Keys {
    fn has(&self, scope: &str) -> bool {
        self.picked.iter().any(|p| p == scope)
    }

    fn working(&self) -> usize {
        self.list.iter().filter(|k| k.is_active()).count()
    }
}

#[derive(Default)]
struct TwoStep {
    on: bool,
    /// Set while the owner is still scanning the code; nothing is enforced until it's confirmed.
    pending: Option<String>,
    qr: String,
    codes_left: i64,
    error: Option<&'static str>,
    /// Recovery codes, shown once right after turning two-step sign-in on.
    fresh_codes: Vec<String>,
}

#[derive(Template)]
#[template(path = "admin/settings.html")]
struct SettingsPage {
    c: Chrome,
    s: Arc<Site>,
    tab: &'static str,
    error: Option<String>,
    password_error: Option<&'static str>,
    two_step: TwoStep,
    sessions: Vec<Session>,
    activity: Vec<Entry>,
    /// Where alert e-mails go, when e-mail is set up and there is an address.
    mail_to: Option<String>,
    mail_ready: bool,
    turnstile_on: bool,
    stored: Stored,
    remote: Remote,
    choices: &'static [(i64, &'static str)],
    keys: Keys,
    scopes: &'static [(&'static str, &'static str, &'static str)],
    lifetimes: &'static [(i64, &'static str)],
}

/// The bucket side of the backup tab.
#[derive(Default)]
struct Remote {
    /// The private bucket backups go to, when one is set.
    bucket: Option<String>,
    /// Where photos are served from, when they live in a bucket instead of on this disk.
    photos_at: Option<String>,
    status: Option<backup::Status>,
    listed: Vec<backup::Listed>,
    list_error: Option<String>,
}

async fn remote(app: &AppState) -> Result<Remote, AppError> {
    let bucket = app.cfg.backup_bucket().map(str::to_string);
    let (listed, list_error) = match backup::listed(app).await {
        Ok(listed) => (listed, None),
        Err(why) => (Vec::new(), Some(why)),
    };
    Ok(Remote {
        status: if bucket.is_some() { Some(backup::status(app).await?) } else { None },
        bucket,
        photos_at: app.cfg.media_bucket().map(|m| m.1.clone()),
        listed,
        list_error,
    })
}

/// How much a backup would hold.
#[derive(Default)]
struct Stored {
    database: String,
    media: String,
    files: usize,
}

fn stored(cfg: &crate::config::Config) -> Stored {
    let size = |path: std::path::PathBuf| std::fs::metadata(path).map(|m| m.len() as i64).unwrap_or(0);
    let media: Vec<i64> = std::fs::read_dir(cfg.media_dir())
        .map(|dir| dir.filter_map(|e| e.ok()).filter(|e| e.path().is_file()).map(|e| size(e.path())).collect())
        .unwrap_or_default();
    Stored {
        database: util::human_bytes(size(cfg.data_dir.join("beranda.db"))),
        media: util::human_bytes(media.iter().sum()),
        files: media.len(),
    }
}

/// The settings page is split into tabs so each one is a short form with its own save button.
const TABS: &[(&str, &str)] = &[
    ("home", "Home page"),
    ("about", "About"),
    ("links", "Links"),
    ("site", "Site"),
    ("icons", "Icons"),
    ("security", "Security"),
    ("devices", "Devices"),
    ("activity", "Activity"),
    ("backup", "Backup"),
    ("keys", "API keys"),
];

fn tab_of(name: Option<&str>) -> &'static str {
    TABS.iter().map(|t| t.0).find(|t| Some(*t) == name).unwrap_or("home")
}

#[derive(Deserialize, Default)]
struct PageQuery {
    tab: Option<String>,
    n: Option<String>,
}

async fn build(app: &AppState, headers: &HeaderMap, tab: &'static str, notice: Option<&str>) -> Result<SettingsPage, AppError> {
    let (username, secret, on, codes_left): (String, Option<String>, bool, i64) = app
        .db
        .run(|c| {
            Ok(c.query_row("SELECT username, totp_secret, totp_on, (SELECT count(*) FROM recovery_codes) FROM admin", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })?)
        })
        .await?;
    let s = app.site();
    let pending = secret.filter(|_| !on);
    let qr = pending.as_deref().map(|secret| qr_svg(&totp::uri(secret, &username, &s.name))).unwrap_or_default();
    Ok(SettingsPage {
        c: chrome(app, "settings", notice).await?,
        s,
        tab,
        error: None,
        password_error: None,
        two_step: TwoStep { on, pending, qr, codes_left, ..Default::default() },
        sessions: if tab == "devices" { auth::sessions(app, headers).await? } else { Vec::new() },
        activity: if tab == "activity" { auth::activity(app, 100).await? } else { Vec::new() },
        mail_to: mail::recipient(app),
        mail_ready: app.cfg.mail.is_some(),
        turnstile_on: app.cfg.turnstile.is_some(),
        stored: if tab == "backup" { stored(&app.cfg) } else { Stored::default() },
        remote: if tab == "backup" { remote(app).await? } else { Remote::default() },
        choices: backup::CHOICES,
        keys: if tab == "keys" {
            let list = apikey::list(app).await?;
            let full = list.iter().filter(|k| k.is_active()).count() as i64 >= apikey::MAX_KEYS;
            Keys { list, full, days: 90, address: format!("{}/mcp", app.cfg.base_url), ..Default::default() }
        } else {
            Keys::default()
        },
        scopes: apikey::SCOPES,
        lifetimes: apikey::LIFETIMES,
    })
}

/// The QR code as inline SVG: one path, no styles, so it passes the site's own content policy.
fn qr_svg(data: &str) -> String {
    let Ok(code) = qrcode::QrCode::new(data.as_bytes()) else { return String::new() };
    let width = code.width();
    let mut path = String::new();
    for (i, color) in code.to_colors().into_iter().enumerate() {
        if color == qrcode::Color::Dark {
            path.push_str(&format!("M{} {}h1v1h-1z", i % width + 4, i / width + 4));
        }
    }
    let size = width + 8;
    format!(
        "<svg class=\"qr\" viewBox=\"0 0 {size} {size}\" width=\"220\" height=\"220\" role=\"img\" aria-label=\"QR code for your authenticator app\">\
         <rect width=\"{size}\" height=\"{size}\" fill=\"#fff\"/><path d=\"{path}\" fill=\"#000\"/></svg>"
    )
}

async fn settings_page(
    _: Admin,
    State(app): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PageQuery>,
) -> Result<Response, AppError> {
    view::page(build(&app, &headers, tab_of(q.tab.as_deref()), q.n.as_deref()).await?)
}

/// One tab's worth of fields. `section` names the tab; without it every field is saved,
/// which is what the seed script sends.
#[derive(Deserialize)]
struct SettingsInput {
    #[serde(default)]
    section: String,
    #[serde(default)]
    backup_every: String,
    #[serde(default)]
    backup_keep: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    headline: String,
    #[serde(default)]
    intro: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    about: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    links: String,
    #[serde(default)]
    portrait_id: String,
    #[serde(default)]
    icon_id: String,
    #[serde(default)]
    share_id: String,
    #[serde(default)]
    utc_offset: String,
    #[serde(default)]
    lang: String,
    comments_enabled: Option<String>,
}

/// Makes the small square icon for a newly chosen image and returns its file name.
async fn refresh_icon(app: &AppState, icon_id: Option<i64>) -> Result<String, AppError> {
    let site = app.site();
    if icon_id == site.icon.as_ref().map(|m| m.id) {
        return Ok(site.icon_file.clone());
    }
    let dir = app.cfg.media_dir();
    if !site.icon_file.is_empty() {
        media::delete_names(app, vec![site.icon_file.clone()], false).await;
    }
    let Some(id) = icon_id else { return Ok(String::new()) };
    let Some(source) = app.db.run(move |c| Ok(models::media_by_id(c, id)?)).await?.filter(|m| !m.is_video()) else {
        return Ok(String::new());
    };
    let name = format!("icon-{}.png", util::hex(&util::random_bytes::<6>()));
    let (from, fetched) = media::local_copy(app, &source.file).await?;
    let (src, to) = (from.clone(), dir.join(&name));
    let made = tokio::task::spawn_blocking(move || media::write_icon(&src, &to)).await.map_err(|e| AppError::Internal(e.into()));
    if fetched {
        let _ = tokio::fs::remove_file(&from).await;
    }
    made??;
    media::push(app, vec![name.clone()]).await?;
    Ok(name)
}

async fn save_settings(
    Admin(who): Admin,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<SettingsInput>,
) -> Result<Response, AppError> {
    let all = input.section.is_empty();
    let tab = tab_of(Some(&input.section));
    let has = |section: &str| all || tab == section;
    let offset = site::parse_offset(&input.utc_offset);
    // The seed script posts every tab at once and knows nothing of backups, so those only save from their own form.
    let schedule = tab == "backup" && !all;
    let every = input.backup_every.trim().parse::<i64>().ok().filter(|h| backup::CHOICES.iter().any(|c| c.0 == *h));
    let keep = input.backup_keep.trim().parse::<i64>().ok().filter(|days| (1..=3650).contains(days));
    let error = if schedule && every.is_none() {
        Some("Choose how often to back up.")
    } else if schedule && keep.is_none() {
        Some("Keep backups for a whole number of days, from 1 to 3650.")
    } else if has("home") && input.name.trim().is_empty() {
        Some("The site needs a name. Add yours.")
    } else if has("site") && offset.is_none() {
        Some("Write the time zone as an offset from UTC, like +07:00.")
    } else {
        None
    };
    if let Some(error) = error {
        let mut page = build(&app, &headers, tab, None).await?;
        page.error = Some(error.into());
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }
    let offset = offset.unwrap_or(0).to_string();
    let icon_file = if has("icons") { refresh_icon(&app, input.icon_id.trim().parse().ok()).await? } else { String::new() };
    let lang: String = input.lang.trim().chars().filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-').take(12).collect();
    let comments = if input.comments_enabled.is_some() { "1" } else { "0" };
    let mut pairs: Vec<(&'static str, String)> = Vec::new();
    let mut put = |section: &str, key: &'static str, value: &str| {
        if has(section) {
            pairs.push((key, value.trim().to_string()));
        }
    };
    put("home", "name", &input.name);
    put("home", "headline", &input.headline);
    put("home", "intro", &input.intro);
    put("home", "portrait_id", &input.portrait_id);
    put("about", "about", &input.about);
    put("links", "email", &input.email);
    put("links", "links", &input.links);
    put("site", "description", &input.description);
    put("site", "utc_offset", &offset);
    put("site", "lang", &lang);
    put("site", "comments_enabled", comments);
    put("icons", "icon_id", &input.icon_id);
    put("icons", "icon_file", &icon_file);
    put("icons", "share_id", &input.share_id);
    if schedule {
        pairs.push(("backup_every", every.unwrap_or(0).to_string()));
        pairs.push(("backup_keep", keep.unwrap_or(30).to_string()));
    }
    app.db
        .run(move |c| {
            let tx = c.transaction()?;
            for (key, value) in pairs {
                site::set(&tx, key, &value)?;
            }
            Ok(tx.commit()?)
        })
        .await?;
    app.reload_site().await?;
    let label = TABS.iter().find(|t| t.0 == tab).map_or("", |t| t.1);
    auth::record(&app, &who, "settings_saved", if all { "Everything" } else { label }).await?;
    Ok(Redirect::to(&format!("/admin/settings?tab={tab}&n=saved")).into_response())
}

async fn password_ok(app: &AppState, given: String) -> Result<bool, AppError> {
    let hash: String = app.db.run(|c| Ok(c.query_row("SELECT password_hash FROM admin", [], |r| r.get(0))?)).await?;
    Ok(tokio::task::spawn_blocking(move || auth::verify_password(&given, &hash)).await.unwrap_or(false))
}

#[derive(Deserialize)]
struct PasswordInput {
    current: String,
    new: String,
    confirm: String,
}

async fn change_password(
    Admin(who): Admin,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<PasswordInput>,
) -> Result<Response, AppError> {
    let error = if !password_ok(&app, input.current).await? {
        Some("The current password isn't right.")
    } else if input.new.chars().count() < 10 {
        Some("Use a new password of at least 10 characters.")
    } else if input.new != input.confirm {
        Some("The two new passwords don't match. Type them again.")
    } else {
        None
    };
    if error.is_some() {
        let mut page = build(&app, &headers, "security", None).await?;
        page.password_error = error;
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }
    let new = input.new;
    let new_hash = tokio::task::spawn_blocking(move || auth::hash_password(&new)).await.map_err(|e| AppError::Internal(e.into()))??;
    app.db
        .run(move |c| {
            c.execute("UPDATE admin SET password_hash = ?1", [new_hash])?;
            c.execute("DELETE FROM sessions", [])?;
            c.execute("UPDATE api_keys SET revoked_at = ?1 WHERE revoked_at = 0", [util::now()])?;
            Ok(())
        })
        .await?;
    auth::log_event("password_changed", who.ip, "");
    auth::record(&app, &who, "password_changed", "Other devices signed out, API keys revoked").await?;
    let cookie = auth::start_session(&app, who.ip, &headers).await?;
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to("/admin/settings?tab=security&n=password")).into_response())
}

#[derive(Deserialize)]
struct RevokeInput {
    id: Option<String>,
}

async fn revoke(
    Admin(who): Admin,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<RevokeInput>,
) -> Result<Response, AppError> {
    let id = input.id.filter(|id| !id.is_empty());
    let (detail, notice) = if id.is_some() { ("One device", "revoked-one") } else { ("All of them", "revoked") };
    auth::revoke_sessions(&app, &headers, id).await?;
    auth::log_event("sessions_revoked", who.ip, "");
    auth::record(&app, &who, "sessions_revoked", detail).await?;
    Ok(Redirect::to(&format!("/admin/settings?tab=devices&n={notice}")).into_response())
}

async fn two_step_start(_: Admin, State(app): State<AppState>) -> Result<Response, AppError> {
    let secret = totp::new_secret();
    app.db.run(move |c| Ok(c.execute("UPDATE admin SET totp_secret = ?1 WHERE totp_on = 0", [secret])?)).await?;
    Ok(Redirect::to("/admin/settings?tab=security").into_response())
}

#[derive(Deserialize)]
struct CodeInput {
    code: String,
}

async fn two_step_confirm(
    Admin(who): Admin,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<CodeInput>,
) -> Result<Response, AppError> {
    let codes = totp::recovery_codes();
    let hashes: Vec<String> = codes.iter().map(|c| totp::recovery_hash(c)).collect();
    let confirmed = app
        .db
        .run(move |c| {
            let tx = c.transaction()?;
            let secret: Option<String> = tx.query_row("SELECT totp_secret FROM admin WHERE totp_on = 0", [], |r| r.get(0))?;
            let Some(step) = secret.and_then(|s| totp::verify(&s, &input.code, util::now(), 0)) else { return Ok(false) };
            tx.execute("UPDATE admin SET totp_on = 1, totp_step = ?1", [step])?;
            tx.execute("DELETE FROM recovery_codes", [])?;
            for hash in hashes {
                tx.execute("INSERT INTO recovery_codes (code_hash) VALUES (?1)", [hash])?;
            }
            tx.commit()?;
            Ok(true)
        })
        .await?;
    let mut page = build(&app, &headers, "security", None).await?;
    if confirmed {
        auth::log_event("two_step_on", who.ip, "");
        auth::record(&app, &who, "two_step_on", "").await?;
        page.two_step.fresh_codes = codes;
        return view::page(page);
    }
    page.two_step.error = Some("That code isn't right. Wait for the app to show a new one, then type it here.");
    view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page)
}

#[derive(Deserialize)]
struct OffInput {
    current: String,
}

async fn two_step_off(
    Admin(who): Admin,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<OffInput>,
) -> Result<Response, AppError> {
    if !password_ok(&app, input.current).await? {
        let mut page = build(&app, &headers, "security", None).await?;
        page.two_step.error = Some("The password isn't right, so two-step sign-in stays on.");
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }
    app.db
        .run(|c| {
            c.execute("UPDATE admin SET totp_on = 0, totp_secret = NULL, totp_step = 0", params![])?;
            c.execute("DELETE FROM recovery_codes", [])?;
            Ok(())
        })
        .await?;
    auth::log_event("two_step_off", who.ip, "");
    auth::record(&app, &who, "two_step_off", "").await?;
    Ok(Redirect::to("/admin/settings?tab=security&n=twostep_off").into_response())
}

async fn mail_test(Admin(_): Admin, State(app): State<AppState>, headers: HeaderMap) -> Result<Response, AppError> {
    let sender = app.clone();
    let body = format!("This is a test from {}/admin. Sign-in alerts will arrive at this address.\n", app.cfg.base_url);
    let sent = tokio::task::spawn_blocking(move || mail::send_now(&sender, "Test e-mail from your site", body))
        .await
        .unwrap_or_else(|_| Err("The send was interrupted.".into()));
    match sent {
        Ok(()) => Ok(Redirect::to("/admin/settings?tab=security&n=mail_sent").into_response()),
        Err(why) => {
            let mut page = build(&app, &headers, "security", None).await?;
            page.error = Some(format!("The test e-mail didn't go out. The mail server said: {why}"));
            view::page_with_status(StatusCode::BAD_GATEWAY, page)
        }
    }
}

#[derive(Deserialize)]
struct BackupInput {
    current: String,
    media: Option<String>,
}

/// Builds the archive in the data folder's tmp space and sends it as a download.
async fn download_backup(
    Admin(who): Admin,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<BackupInput>,
) -> Result<Response, AppError> {
    if !password_ok(&app, input.current).await? {
        let mut page = build(&app, &headers, "backup", None).await?;
        page.error = Some("The password isn't right, so no backup was made.".into());
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }
    let with_media = input.media.is_some();
    let path = app.cfg.tmp_dir().join(format!("backup-{}.tar", util::random_token()));
    let (worker, out) = (app.clone(), path.clone());
    let made = tokio::task::spawn_blocking(move || crate::archive(&worker.cfg, &out, with_media)).await;
    let folder = match made {
        Ok(Ok(folder)) => folder,
        failed => {
            let _ = std::fs::remove_file(&path);
            return Err(AppError::Internal(match failed {
                Ok(Err(e)) => e,
                _ => anyhow::anyhow!("the backup task stopped"),
            }));
        }
    };
    auth::log_event("backup_downloaded", who.ip, "");
    auth::record(&app, &who, "backup_downloaded", if with_media { "Database and media" } else { "Database only" }).await?;

    let served = ServeFile::new(&path).oneshot(axum::http::Request::new(axum::body::Body::empty())).await;
    // The open file keeps its contents until the download ends; the name can go now.
    let _ = std::fs::remove_file(&path);
    let mut res = served.map_err(|e| AppError::Internal(e.into()))?.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/x-tar"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let name = format!("attachment; filename=\"{folder}.tar\"");
    h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&name).map_err(|e| AppError::Internal(e.into()))?);
    Ok(res)
}

async fn backup_now(Admin(who): Admin, State(app): State<AppState>, headers: HeaderMap) -> Result<Response, AppError> {
    match backup::run(&app).await {
        Ok(note) => {
            auth::record(&app, &who, "backup_made", &note).await?;
            Ok(Redirect::to("/admin/settings?tab=backup&n=backed_up").into_response())
        }
        Err(why) => {
            let mut page = build(&app, &headers, "backup", None).await?;
            page.error = Some(format!("The backup didn't go through. {why}"));
            view::page_with_status(StatusCode::BAD_GATEWAY, page)
        }
    }
}

/// Wrong passwords or codes on a protected step before the address has to wait, and for how long.
const REAUTH_TRIES: u32 = 5;
const REAUTH_WINDOW: i64 = 900;
const WRONG_PROOF: &str =
    "The password or the code isn't right, so no key was made. A code works once: wait for the app to show a new one.";

/// The authenticator code, when two-step sign-in is on. A code is used up like at sign-in,
/// so the one that opened this session can't also make a key.
async fn code_ok(app: &AppState, code: String) -> Result<bool, AppError> {
    app.db
        .run(move |c| {
            let (secret, last, on): (Option<String>, i64, bool) =
                c.query_row("SELECT totp_secret, totp_step, totp_on FROM admin", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?;
            if !on {
                return Ok(true);
            }
            let Some(step) = secret.and_then(|s| totp::verify(&s, &code, util::now(), last)) else { return Ok(false) };
            c.execute("UPDATE admin SET totp_step = ?1", [step])?;
            Ok(true)
        })
        .await
}

/// Asks for the password again, and the code when there is one. A session cookie alone can't mint a key.
async fn confirmed(app: &AppState, who: &Actor, password: String, code: String) -> Result<bool, AppError> {
    if app.limiter.blocked("reauth", who.ip, REAUTH_TRIES, REAUTH_WINDOW) {
        return Err(AppError::TooMany);
    }
    if password_ok(app, password).await? && code_ok(app, code).await? {
        app.limiter.clear("reauth", who.ip);
        return Ok(true);
    }
    app.limiter.record("reauth", who.ip, REAUTH_WINDOW);
    auth::log_event("reauth_failed", who.ip, "step=\"api key\"");
    auth::record(app, who, "reauth_failed", "While creating an API key").await?;
    Ok(false)
}

async fn create_key(
    Admin(who): Admin,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    let field = |name: &str| fields.iter().find(|f| f.0 == name).map(|f| f.1.clone()).unwrap_or_default();
    let name = apikey::clean_name(&field("name"));
    let picked: Vec<String> = fields.iter().filter(|f| f.0 == "scope").map(|f| f.1.clone()).collect();
    let scopes = apikey::clean_scopes(&picked);
    let days = field("days").parse::<i64>().ok().filter(|d| apikey::LIFETIMES.iter().any(|l| l.0 == *d));

    let error = if apikey::active_count(&app).await? >= apikey::MAX_KEYS {
        Some("Ten keys are working already. Revoke one you no longer use, then create this one.")
    } else if name.is_empty() {
        Some("Give the key a name so you can tell it apart later.")
    } else if scopes.is_empty() {
        Some("Tick at least one thing the key may do.")
    } else if days.is_none() {
        Some("Choose how long the key works.")
    } else if !confirmed(&app, &who, field("current"), field("totp")).await? {
        Some(WRONG_PROOF)
    } else {
        None
    };
    let mut page = build(&app, &headers, "keys", None).await?;
    if let Some(error) = error {
        let error = if error == WRONG_PROOF && !page.two_step.on { "The password isn't right, so no key was made." } else { error };
        page.keys.error = Some(error.into());
        page.keys.name = name;
        page.keys.picked = picked;
        page.keys.days = days.unwrap_or(90);
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }
    let days = days.unwrap_or(90);
    let labels = apikey::scope_labels(&scopes.join(" "));
    let made = apikey::create(&app, name, scopes, days).await?;
    auth::log_event("key_created", who.ip, &format!("name={:?}", made.name));
    auth::record(&app, &who, "key_created", &format!("{}: {labels}, {days} days", made.name)).await?;
    mail::key_made(&app, who.ip, &who.device, &made.name, &labels, days);
    page.keys.list = apikey::list(&app).await?;
    page.keys.full = page.keys.working() as i64 >= apikey::MAX_KEYS;
    page.keys.fresh = Some(made);
    // The page holds the key itself, so no cache may keep a copy.
    let mut res = view::page(page)?;
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

#[derive(Deserialize)]
struct KeyId {
    id: i64,
}

async fn revoke_key(Admin(who): Admin, State(app): State<AppState>, Form(input): Form<KeyId>) -> Result<Response, AppError> {
    let name = apikey::revoke(&app, input.id).await?.ok_or(AppError::NotFound)?;
    auth::log_event("key_revoked", who.ip, &format!("name={name:?}"));
    auth::record(&app, &who, "key_revoked", &name).await?;
    Ok(Redirect::to("/admin/settings?tab=keys&n=key_revoked").into_response())
}
