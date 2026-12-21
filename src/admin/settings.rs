use super::{Chrome, chrome};
use crate::{
    AppState, apikey,
    auth::{self, Actor, Admin, Entry, Owner, Session},
    backup,
    error::AppError,
    mail, media,
    models::{self, Author},
    site::{self, Site},
    subscribe, totp, util, view,
};
use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use r2d2_sqlite::rusqlite::{OptionalExtension, params};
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
        .route("/admin/backup/status", get(backup_status))
        .route("/admin/profile", post(save_profile))
        .route("/admin/authors", post(add_author))
        .route("/admin/authors/{id}/link", post(author_link))
        .route("/admin/authors/{id}/remove", post(remove_author))
        .route("/admin/subscribers/{id}/remove", post(remove_subscriber))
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
    /// The mail server comes from the environment, so the form on the E-mail tab is switched off.
    mail_from_env: bool,
    me: Author,
    profile_error: Option<String>,
    authors: Vec<Author>,
    invite: Invite,
    footer_default: &'static str,
    backup_busy: bool,
    turnstile_on: bool,
    stored: Stored,
    remote: Remote,
    choices: &'static [(i64, &'static str)],
    keys: Keys,
    passkeys: Vec<super::passkey::Passkey>,
    subscribers: Vec<subscribe::Subscriber>,
    /// Addresses that asked but haven't opened their confirmation link.
    subscribers_waiting: i64,
    scopes: &'static [(&'static str, &'static str, &'static str)],
    lifetimes: &'static [(i64, &'static str)],
}

/// The add-author form, and the link for a new or locked-out author on the one page that shows it.
#[derive(Default)]
struct Invite {
    name: String,
    username: String,
    email: String,
    error: Option<String>,
    /// Who the link is for, the link, and whether it was also e-mailed.
    fresh: Option<(String, String, bool)>,
}

impl SettingsPage {
    fn may_open(&self, name: &str) -> bool {
        TABS.iter().any(|t| t.0 == name && (self.me.owner || !t.2))
    }

    /// Each group this account can open something in: its name, the tab its link goes to, and whether it holds the open tab.
    fn groups(&self) -> Vec<(&'static str, &'static str, bool)> {
        GROUPS
            .iter()
            .filter_map(|(name, tabs)| Some((*name, tabs.iter().copied().find(|t| self.may_open(t))?, tabs.contains(&self.tab))))
            .collect()
    }

    fn group(&self) -> &'static str {
        GROUPS.iter().find(|g| g.1.contains(&self.tab)).map_or("", |g| g.0)
    }

    /// The tabs beside the open one.
    fn tabs(&self) -> Vec<(&'static str, &'static str)> {
        let beside = GROUPS.iter().find(|g| g.1.contains(&self.tab)).map_or(&[][..], |g| g.1);
        beside.iter().filter(|name| self.may_open(name)).filter_map(|name| TABS.iter().find(|t| t.0 == *name)).map(|t| (t.0, t.1)).collect()
    }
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
/// The third field marks tabs only the owner sees.
const TABS: &[(&str, &str, bool)] = &[
    ("home", "Home page", true),
    ("about", "About", true),
    ("links", "Links", true),
    ("site", "General", true),
    ("icons", "Icons", true),
    ("profile", "Profile", false),
    ("authors", "Authors", true),
    ("security", "Security", false),
    ("devices", "Devices", false),
    ("mail", "E-mail", true),
    ("subscribers", "Subscribers", true),
    ("activity", "Activity", true),
    ("backup", "Backup", true),
    ("keys", "API keys", true),
];

/// Fourteen tabs in one row was a wall of words, so the page shows the groups and then one group's tabs.
const GROUPS: &[(&str, &[&str])] = &[
    ("Pages", &["home", "about", "links"]),
    ("Site", &["site", "icons", "mail", "backup"]),
    ("Account", &["profile", "security", "devices", "keys", "activity"]),
    ("People", &["authors", "subscribers"]),
];

/// The tab asked for, or the first one this account may open.
fn tab_of(who: &Actor, name: Option<&str>) -> &'static str {
    let open = |t: &&(&'static str, &'static str, bool)| who.owner || !t.2;
    TABS.iter().filter(open).map(|t| t.0).find(|t| Some(*t) == name).unwrap_or(if who.owner { "home" } else { "profile" })
}

#[derive(Deserialize, Default)]
struct PageQuery {
    tab: Option<String>,
    n: Option<String>,
}

async fn build(
    app: &AppState,
    who: &Actor,
    headers: &HeaderMap,
    tab: &'static str,
    notice: Option<&str>,
) -> Result<SettingsPage, AppError> {
    let user = who.user;
    let list_authors = tab == "authors" && who.owner;
    let (me, secret, on, codes_left, authors): (Author, Option<String>, bool, i64, Vec<Author>) = app
        .db
        .run(move |c| {
            let me = models::author_by_id(c, user)?.ok_or(AppError::Forbidden)?;
            let (secret, on, left) = c.query_row(
                "SELECT totp_secret, totp_on, (SELECT count(*) FROM recovery_codes WHERE user_id = ?1) FROM users WHERE id = ?1",
                [user],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )?;
            Ok((me, secret, on, left, if list_authors { models::authors(c)? } else { Vec::new() }))
        })
        .await?;
    let s = app.site();
    let pending = secret.filter(|_| !on);
    let offset = s.utc_offset;
    let (subscribers, subscribers_waiting) =
        if tab == "subscribers" && who.owner { app.db.run(move |c| subscribe::listed(c, offset)).await? } else { (Vec::new(), 0) };
    let qr = pending.as_deref().map(|secret| qr_svg(&totp::uri(secret, &me.username, &s.name))).unwrap_or_default();
    Ok(SettingsPage {
        c: chrome(app, who, "settings", notice).await?,
        me,
        profile_error: None,
        authors,
        invite: Invite::default(),
        footer_default: site::FOOTER_DEFAULT,
        backup_busy: backup::busy(app),
        mail_from_env: mail::from_env(app),
        s,
        tab,
        error: None,
        password_error: None,
        two_step: TwoStep { on, pending, qr, codes_left, ..Default::default() },
        sessions: if tab == "devices" { auth::sessions(app, headers, who.user).await? } else { Vec::new() },
        activity: if tab == "activity" { auth::activity(app, 100).await? } else { Vec::new() },
        mail_to: mail::recipient(app),
        mail_ready: mail::ready(app),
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
        passkeys: if tab == "security" { super::passkey::listed(app, who.user).await? } else { Vec::new() },
        subscribers,
        subscribers_waiting,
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
    Admin(who): Admin,
    State(app): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<PageQuery>,
) -> Result<Response, AppError> {
    view::page(build(&app, &who, &headers, tab_of(&who, q.tab.as_deref()), q.n.as_deref()).await?)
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
    stats_on: Option<String>,
    subscribe_on: Option<String>,
    #[serde(default)]
    ga_id: String,
    #[serde(default)]
    footer: String,
    #[serde(default)]
    smtp_host: String,
    #[serde(default)]
    smtp_port: String,
    #[serde(default)]
    smtp_security: String,
    #[serde(default)]
    smtp_user: String,
    /// Left empty to keep the password already saved.
    #[serde(default)]
    smtp_pass: String,
    #[serde(default)]
    smtp_from: String,
}

fn host_like(host: &str) -> bool {
    host.len() <= 253 && host.contains('.') && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'))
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
    Owner(who): Owner,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<SettingsInput>,
) -> Result<Response, AppError> {
    let all = input.section.is_empty();
    let tab = tab_of(&who, Some(&input.section));
    let has = |section: &str| all || tab == section;
    let offset = site::parse_offset(&input.utc_offset);
    // The seed script posts every tab at once and knows nothing of backups, so those only save from their own form.
    let schedule = tab == "backup" && !all;
    let every = input.backup_every.trim().parse::<i64>().ok().filter(|h| backup::CHOICES.iter().any(|c| c.0 == *h));
    let keep = input.backup_keep.trim().parse::<i64>().ok().filter(|days| (1..=3650).contains(days));
    let mail_form = tab == "mail" && !all;
    if mail_form && mail::from_env(&app) {
        return Err(AppError::BadRequest("The mail server is set in the environment, so it can't be changed here.".into()));
    }
    let smtp_host = input.smtp_host.trim().to_lowercase();
    let smtp_on = mail_form && !smtp_host.is_empty();
    let smtp_port = input.smtp_port.trim().parse::<u16>().ok().filter(|p| *p > 0);
    let smtp_security = if input.smtp_security == "starttls" { "starttls" } else { "tls" };
    let ga_id = input.ga_id.trim();
    let error = if smtp_on && !host_like(&smtp_host) {
        Some("Write the mail server as a host name, like smtp.example.com.")
    } else if smtp_on && smtp_port.is_none() {
        Some("The port is a number, usually 465 or 587.")
    } else if smtp_on && input.smtp_from.trim().parse::<lettre::message::Mailbox>().is_err() {
        Some("The From address has to be an e-mail address, like site@example.com.")
    } else if has("site") && !ga_id.is_empty() && site::clean_ga_id(ga_id).is_none() {
        Some("The ID starts with G- or GTM- and has letters and digits after it, like G-AB12CD34EF.")
    } else if has("site") && input.footer.chars().count() > 300 {
        Some("Keep the footer under 300 characters.")
    } else if schedule && every.is_none() {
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
        let mut page = build(&app, &who, &headers, tab, None).await?;
        page.error = Some(error.into());
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }
    let offset = offset.unwrap_or(0).to_string();
    let ga_id = site::clean_ga_id(ga_id).unwrap_or_default();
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
    // The seed script sends every tab and has never heard of this box; only the Site form can switch counting off.
    if tab == "site" && !all {
        put("site", "stats_on", if input.stats_on.is_some() { "1" } else { "0" });
    }
    put("site", "ga_id", &ga_id);
    put("site", "footer", &input.footer);
    put("icons", "icon_id", &input.icon_id);
    put("icons", "icon_file", &icon_file);
    put("icons", "share_id", &input.share_id);
    if tab == "subscribers" && !all {
        pairs.push(("subscribe_on", if input.subscribe_on.is_some() { "1" } else { "0" }.to_string()));
    }
    if schedule {
        pairs.push(("backup_every", every.unwrap_or(0).to_string()));
        pairs.push(("backup_keep", keep.unwrap_or(30).to_string()));
    }
    if mail_form {
        let on = |value: &str| if smtp_on { value.trim().to_string() } else { String::new() };
        pairs.push(("smtp_host", on(&smtp_host)));
        pairs.push(("smtp_port", on(&smtp_port.unwrap_or(465).to_string())));
        pairs.push(("smtp_security", on(smtp_security)));
        pairs.push(("smtp_user", on(&input.smtp_user)));
        pairs.push(("smtp_from", on(&input.smtp_from)));
        // An empty box keeps the saved password; clearing the host clears it too.
        if !smtp_on || !input.smtp_pass.is_empty() {
            pairs.push(("smtp_pass", if smtp_on { input.smtp_pass.clone() } else { String::new() }));
        }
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
    if mail_form {
        auth::log_event("mail_server_changed", who.ip, "");
    }
    auth::record(&app, &who, "settings_saved", if all { "Everything" } else { label }).await?;
    Ok(Redirect::to(&format!("/admin/settings?tab={tab}&n=saved")).into_response())
}

async fn remove_subscriber(Owner(who): Owner, State(app): State<AppState>, Path(id): Path<i64>) -> Result<Response, AppError> {
    let gone = app.db.run(move |c| Ok(c.execute("DELETE FROM subscribers WHERE id = ?1", [id])?)).await?;
    if gone == 0 {
        return Err(AppError::NotFound);
    }
    // The address itself stays out of the activity log.
    auth::record(&app, &who, "subscriber_removed", "").await?;
    Ok(Redirect::to("/admin/settings?tab=subscribers&n=subscriber_removed").into_response())
}

async fn password_ok(app: &AppState, user: i64, given: String) -> Result<bool, AppError> {
    let hash: String = app.db.run(move |c| Ok(c.query_row("SELECT password_hash FROM users WHERE id = ?1", [user], |r| r.get(0))?)).await?;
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
    let error = if !password_ok(&app, who.user, input.current).await? {
        Some("The current password isn't right.")
    } else if input.new.chars().count() < 10 {
        Some("Use a new password of at least 10 characters.")
    } else if input.new != input.confirm {
        Some("The two new passwords don't match. Type them again.")
    } else {
        None
    };
    if error.is_some() {
        let mut page = build(&app, &who, &headers, "security", None).await?;
        page.password_error = error;
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }
    let new = input.new;
    let new_hash = tokio::task::spawn_blocking(move || auth::hash_password(&new)).await.map_err(|e| AppError::Internal(e.into()))??;
    let (user, owner) = (who.user, who.owner);
    app.db
        .run(move |c| {
            c.execute("UPDATE users SET password_hash = ?1 WHERE id = ?2", params![new_hash, user])?;
            c.execute("DELETE FROM sessions WHERE user_id = ?1", [user])?;
            c.execute("DELETE FROM tokens WHERE user_id = ?1", [user])?;
            // Keys act for the owner, so only the owner's password change ends them.
            if owner {
                c.execute("UPDATE api_keys SET revoked_at = ?1 WHERE revoked_at = 0", [util::now()])?;
            }
            Ok(())
        })
        .await?;
    auth::log_event("password_changed", who.ip, "");
    let detail = if owner { "Other devices signed out, API keys revoked" } else { "Other devices signed out" };
    auth::record(&app, &who, "password_changed", detail).await?;
    let cookie = auth::start_session(&app, who.ip, &headers, who.user).await?;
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
    auth::revoke_sessions(&app, &headers, who.user, id).await?;
    auth::log_event("sessions_revoked", who.ip, "");
    auth::record(&app, &who, "sessions_revoked", detail).await?;
    Ok(Redirect::to(&format!("/admin/settings?tab=devices&n={notice}")).into_response())
}

async fn two_step_start(Admin(who): Admin, State(app): State<AppState>) -> Result<Response, AppError> {
    let secret = totp::new_secret();
    app.db
        .run(move |c| Ok(c.execute("UPDATE users SET totp_secret = ?1 WHERE totp_on = 0 AND id = ?2", params![secret, who.user])?))
        .await?;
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
    let user = who.user;
    let confirmed = app
        .db
        .run(move |c| {
            let tx = c.transaction()?;
            let secret: Option<String> =
                tx.query_row("SELECT totp_secret FROM users WHERE totp_on = 0 AND id = ?1", [user], |r| r.get(0)).optional()?.flatten();
            let Some(step) = secret.and_then(|s| totp::verify(&s, &input.code, util::now(), 0)) else { return Ok(false) };
            tx.execute("UPDATE users SET totp_on = 1, totp_step = ?1 WHERE id = ?2", params![step, user])?;
            tx.execute("DELETE FROM recovery_codes WHERE user_id = ?1", [user])?;
            for hash in hashes {
                tx.execute("INSERT INTO recovery_codes (code_hash, user_id) VALUES (?1, ?2)", params![hash, user])?;
            }
            tx.commit()?;
            Ok(true)
        })
        .await?;
    let mut page = build(&app, &who, &headers, "security", None).await?;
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
    if !password_ok(&app, who.user, input.current).await? {
        let mut page = build(&app, &who, &headers, "security", None).await?;
        page.two_step.error = Some("The password isn't right, so two-step sign-in stays on.");
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }
    let user = who.user;
    app.db
        .run(move |c| {
            c.execute("UPDATE users SET totp_on = 0, totp_secret = NULL, totp_step = 0 WHERE id = ?1", [user])?;
            c.execute("DELETE FROM recovery_codes WHERE user_id = ?1", [user])?;
            Ok(())
        })
        .await?;
    auth::log_event("two_step_off", who.ip, "");
    auth::record(&app, &who, "two_step_off", "").await?;
    Ok(Redirect::to("/admin/settings?tab=security&n=twostep_off").into_response())
}

async fn mail_test(Owner(who): Owner, State(app): State<AppState>, headers: HeaderMap) -> Result<Response, AppError> {
    let sender = app.clone();
    let body = format!("This is a test from {}/admin. Sign-in alerts will arrive at this address.\n", app.cfg.base_url);
    let sent = tokio::task::spawn_blocking(move || mail::send_now(&sender, "Test e-mail from your site", body))
        .await
        .unwrap_or_else(|_| Err("The send was interrupted.".into()));
    match sent {
        Ok(()) => Ok(Redirect::to("/admin/settings?tab=mail&n=mail_sent").into_response()),
        Err(why) => {
            let mut page = build(&app, &who, &headers, "mail", None).await?;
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
    Owner(who): Owner,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<BackupInput>,
) -> Result<Response, AppError> {
    if !password_ok(&app, who.user, input.current).await? {
        let mut page = build(&app, &who, &headers, "backup", None).await?;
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

    let Ok(served) = ServeFile::new(&path).oneshot(axum::http::Request::new(axum::body::Body::empty())).await;
    // The open file keeps its contents until the download ends; the name can go now.
    let _ = std::fs::remove_file(&path);
    let mut res = served.into_response();
    let h = res.headers_mut();
    h.insert(header::CONTENT_TYPE, HeaderValue::from_static("application/x-tar"));
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    let name = format!("attachment; filename=\"{folder}.tar\"");
    h.insert(header::CONTENT_DISPOSITION, HeaderValue::from_str(&name).map_err(|e| AppError::Internal(e.into()))?);
    Ok(res)
}

/// Starts the backup and answers at once, so a large site can't run into the request time limit.
async fn backup_now(Owner(who): Owner, State(app): State<AppState>) -> Result<Response, AppError> {
    if app.cfg.backup_bucket().is_none() {
        return Err(AppError::BadRequest("There's no backup bucket set, so there's nowhere to send a backup.".into()));
    }
    let started = backup::spawn(&app, who);
    Ok(Redirect::to(&format!("/admin/settings?tab=backup&n={}", if started { "backup_started" } else { "backup_running" })).into_response())
}

/// What the backup tab polls while a backup is going.
async fn backup_status(_: Owner, State(app): State<AppState>) -> Result<Response, AppError> {
    let status = backup::status(&app).await?;
    let body = serde_json::json!({ "busy": backup::busy(&app), "ok": status.ok, "note": status.note, "last": status.last });
    Ok(([(header::CACHE_CONTROL, "no-store")], axum::Json(body)).into_response())
}

/// Wrong passwords or codes on a protected step before the address has to wait, and for how long.
const REAUTH_TRIES: u32 = 5;
const REAUTH_WINDOW: i64 = 900;
const WRONG_PROOF: &str =
    "The password or the code isn't right, so no key was made. A code works once: wait for the app to show a new one.";

/// The authenticator code, when two-step sign-in is on. A code is used up like at sign-in,
/// so the one that opened this session can't also make a key.
async fn code_ok(app: &AppState, user: i64, code: String) -> Result<bool, AppError> {
    app.db
        .run(move |c| {
            let (secret, last, on): (Option<String>, i64, bool) =
                c.query_row("SELECT totp_secret, totp_step, totp_on FROM users WHERE id = ?1", [user], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })?;
            if !on {
                return Ok(true);
            }
            let Some(step) = secret.and_then(|s| totp::verify(&s, &code, util::now(), last)) else { return Ok(false) };
            c.execute("UPDATE users SET totp_step = ?1 WHERE id = ?2", params![step, user])?;
            Ok(true)
        })
        .await
}

/// Asks for the password again, and the code when there is one. A session cookie alone can't mint a key.
pub(super) async fn confirmed(app: &AppState, who: &Actor, password: String, code: String, step: &str) -> Result<bool, AppError> {
    if app.limiter.blocked("reauth", who.ip, REAUTH_TRIES, REAUTH_WINDOW) {
        return Err(AppError::TooMany);
    }
    if password_ok(app, who.user, password).await? && code_ok(app, who.user, code).await? {
        app.limiter.clear("reauth", who.ip);
        return Ok(true);
    }
    app.limiter.record("reauth", who.ip, REAUTH_WINDOW);
    auth::log_event("reauth_failed", who.ip, "");
    auth::record(app, who, "reauth_failed", step).await?;
    Ok(false)
}

async fn create_key(
    Owner(who): Owner,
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
    } else if !confirmed(&app, &who, field("current"), field("totp"), "While creating an API key").await? {
        Some(WRONG_PROOF)
    } else {
        None
    };
    let mut page = build(&app, &who, &headers, "keys", None).await?;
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

async fn revoke_key(Owner(who): Owner, State(app): State<AppState>, Form(input): Form<KeyId>) -> Result<Response, AppError> {
    let name = apikey::revoke(&app, input.id).await?.ok_or(AppError::NotFound)?;
    auth::log_event("key_revoked", who.ip, &format!("name={name:?}"));
    auth::record(&app, &who, "key_revoked", &name).await?;
    Ok(Redirect::to("/admin/settings?tab=keys&n=key_revoked").into_response())
}

#[derive(Deserialize)]
struct ProfileInput {
    name: String,
    username: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    bio: String,
    #[serde(default)]
    avatar_id: String,
    #[serde(default)]
    current: String,
}

fn username_ok(name: &str) -> bool {
    (1..=40).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn email_ok(email: &str) -> bool {
    email.is_empty() || (email.len() <= 120 && email.parse::<lettre::Address>().is_ok())
}

/// Name, bio and photo save freely. The username and e-mail are how the account is reached,
/// so changing either asks for the password again.
async fn save_profile(
    Admin(who): Admin,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<ProfileInput>,
) -> Result<Response, AppError> {
    let (name, username, email) = (input.name.trim().to_string(), input.username.trim().to_string(), input.email.trim().to_lowercase());
    let bio = input.bio.trim().replace("\r\n", "\n");
    let avatar: Option<i64> = input.avatar_id.trim().parse().ok();
    let mut page = build(&app, &who, &headers, "profile", None).await?;
    let sensitive = !page.me.username.eq_ignore_ascii_case(&username) || page.me.email != email;
    let (user, taken_name, taken_mail) = (who.user, username.clone(), email.clone());
    let (name_taken, mail_taken) =
        app.db.run(move |c| Ok((models::username_taken(c, &taken_name, user)?, models::email_taken(c, &taken_mail, user)?))).await?;
    let error = if name.is_empty() || name.chars().count() > 80 {
        Some("Add a name of up to 80 characters. It shows on your posts.")
    } else if !username_ok(&username) {
        Some("A username is up to 40 letters, digits, dots, dashes or underscores.")
    } else if name_taken {
        Some("Another account has that username. Choose a different one.")
    } else if !email_ok(&email) {
        Some("That e-mail address doesn't look right.")
    } else if mail_taken {
        Some("Another account uses that e-mail address.")
    } else if bio.chars().count() > 600 {
        Some("Keep the bio under 600 characters.")
    } else if sensitive && !confirmed(&app, &who, input.current, String::new(), "While changing a username or e-mail").await? {
        Some("Changing the username or e-mail needs your current password, and it wasn't right.")
    } else {
        None
    };
    if let Some(error) = error {
        page.profile_error = Some(error.into());
        page.me.name = name;
        page.me.username = username;
        page.me.email = email;
        page.me.bio = bio;
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }
    let renamed = page.me.name != name;
    app.db
        .run(move |c| {
            let avatar = match avatar {
                Some(id) => models::media_by_id(c, id)?.filter(|m| !m.is_video()).map(|m| m.id),
                None => None,
            };
            c.execute(
                "UPDATE users SET name = ?1, username = ?2, email = ?3, bio = ?4, avatar_id = ?5 WHERE id = ?6",
                params![name, username, email, bio, avatar, user],
            )?;
            if renamed {
                let slug = auth::free_user_slug(c, &name, user)?;
                c.execute("UPDATE users SET slug = ?1 WHERE id = ?2", params![slug, user])?;
            }
            // A link sent to the old address must not outlive the change.
            if sensitive {
                c.execute("DELETE FROM tokens WHERE user_id = ?1", [user])?;
            }
            Ok(())
        })
        .await?;
    auth::record(&app, &who, "profile_saved", if sensitive { "Username or e-mail changed" } else { "" }).await?;
    Ok(Redirect::to("/admin/settings?tab=profile&n=saved").into_response())
}

const MAX_AUTHORS: i64 = 50;
const INVITE_SECONDS: i64 = 7 * 86_400;

#[derive(Deserialize)]
struct AuthorInput {
    name: String,
    username: String,
    #[serde(default)]
    email: String,
}

/// The page that shows a sign-in link once. No cache may keep it.
fn with_link(mut page: SettingsPage, name: String, token: &str, base: &str, mailed: bool) -> Result<Response, AppError> {
    page.invite.fresh = Some((name, format!("{base}/admin/reset?token={token}"), mailed));
    let mut res = view::page(page)?;
    res.headers_mut().insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    Ok(res)
}

async fn add_author(
    Owner(who): Owner,
    State(app): State<AppState>,
    headers: HeaderMap,
    Form(input): Form<AuthorInput>,
) -> Result<Response, AppError> {
    let (name, username, email) = (input.name.trim().to_string(), input.username.trim().to_string(), input.email.trim().to_lowercase());
    let (taken_name, taken_mail) = (username.clone(), email.clone());
    let (count, name_taken, mail_taken) = app
        .db
        .run(move |c| Ok((models::author_count(c)?, models::username_taken(c, &taken_name, 0)?, models::email_taken(c, &taken_mail, 0)?)))
        .await?;
    let error = if count > MAX_AUTHORS {
        Some("Fifty authors is the limit. Remove one who no longer writes, then add this one.")
    } else if name.is_empty() || name.chars().count() > 80 {
        Some("Add the author's name, up to 80 characters.")
    } else if !username_ok(&username) {
        Some("A username is up to 40 letters, digits, dots, dashes or underscores.")
    } else if name_taken {
        Some("Another account has that username. Choose a different one.")
    } else if !email_ok(&email) {
        Some("That e-mail address doesn't look right. Leave it blank to hand over the link yourself.")
    } else if mail_taken {
        Some("Another account uses that e-mail address.")
    } else {
        None
    };
    if let Some(error) = error {
        let mut page = build(&app, &who, &headers, "authors", None).await?;
        page.invite = Invite { name, username, email, error: Some(error.into()), fresh: None };
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }
    let (new_name, new_username, new_email) = (name.clone(), username.clone(), email.clone());
    let token = app
        .db
        .run(move |c| {
            let tx = c.transaction()?;
            let slug = auth::free_user_slug(&tx, &new_name, 0)?;
            tx.execute(
                "INSERT INTO users (role, username, email, name, slug, created_at) VALUES ('author', ?1, ?2, ?3, ?4, ?5)",
                params![new_username, new_email, new_name, slug, util::now()],
            )?;
            let token = auth::new_token(&tx, tx.last_insert_rowid(), "invite", INVITE_SECONDS)?;
            tx.commit()?;
            Ok(token)
        })
        .await?;
    app.reload_site().await?;
    auth::log_event("author_added", who.ip, "");
    auth::record(&app, &who, "author_added", &format!("{name} ({username})")).await?;
    let mailed = !email.is_empty() && mail::ready(&app);
    if mailed {
        mail::invite(&app, email, &name, &format!("{}/admin/reset?token={token}", app.cfg.base_url));
    }
    let page = build(&app, &who, &headers, "authors", None).await?;
    with_link(page, name, &token, &app.cfg.base_url, mailed)
}

/// A fresh link for an author: the invitation again, or a way back in for one who lost their password.
async fn author_link(
    Owner(who): Owner,
    State(app): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Result<Response, AppError> {
    let (name, token) = app
        .db
        .run(move |c| {
            let author = models::author_by_id(c, id)?.filter(|a| !a.owner).ok_or(AppError::NotFound)?;
            let (kind, ttl) = if author.joined { ("reset", auth::RESET_SECONDS) } else { ("invite", INVITE_SECONDS) };
            Ok((author.name, auth::new_token(c, id, kind, ttl)?))
        })
        .await?;
    auth::record(&app, &who, "author_link", &name).await?;
    let page = build(&app, &who, &headers, "authors", None).await?;
    with_link(page, name, &token, &app.cfg.base_url, false)
}

/// Removes an author's account. Their posts stay on the site under the owner's name.
async fn remove_author(Owner(who): Owner, State(app): State<AppState>, Path(id): Path<i64>) -> Result<Response, AppError> {
    let owner = who.user;
    let name = app
        .db
        .run(move |c| {
            let tx = c.transaction()?;
            let author = models::author_by_id(&tx, id)?.filter(|a| !a.owner).ok_or(AppError::NotFound)?;
            tx.execute("UPDATE posts SET author_id = ?1 WHERE author_id = ?2", params![owner, id])?;
            for table in ["sessions", "recovery_codes", "tokens"] {
                tx.execute(&format!("DELETE FROM {table} WHERE user_id = ?1"), [id])?;
            }
            tx.execute("DELETE FROM users WHERE id = ?1", [id])?;
            tx.commit()?;
            Ok(author.name)
        })
        .await?;
    app.reload_site().await?;
    auth::log_event("author_removed", who.ip, "");
    auth::record(&app, &who, "author_removed", &name).await?;
    Ok(Redirect::to("/admin/settings?tab=authors&n=author_removed").into_response())
}
