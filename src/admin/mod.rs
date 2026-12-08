mod account;
mod comments;
pub(crate) mod gallery;
mod media;
mod passkey;
pub(crate) mod posts;
mod session;
mod settings;
mod stats;

use crate::{
    AppState,
    auth::{Actor, Admin},
    error::AppError,
    models::{self, Comment, Post},
    view,
};
use askama::Template;
use axum::{
    Router,
    extract::{DefaultBodyLimit, Query, State},
    response::Response,
    routing::get,
};
use serde::Deserialize;

pub fn routes(upload_limit: usize) -> Router<AppState> {
    let uploads = Router::new().merge(media::upload_routes()).merge(gallery::upload_routes()).layer(DefaultBodyLimit::max(upload_limit));

    Router::new()
        .route("/admin", get(dashboard))
        .merge(session::routes())
        .merge(account::routes())
        .merge(passkey::routes())
        .merge(posts::routes())
        .merge(media::routes())
        .merge(gallery::routes())
        .merge(comments::routes())
        .merge(settings::routes())
        .merge(stats::routes())
        .merge(uploads)
        .layer(DefaultBodyLimit::max(2 * 1024 * 1024))
}

struct Chrome {
    assets: String,
    site_name: String,
    icon_file: String,
    section: &'static str,
    pending: i64,
    notice: Option<&'static str>,
    video_uploads: bool,
    /// False for an author, who gets a shorter menu.
    owner: bool,
}

#[derive(Deserialize, Default)]
struct Notice {
    n: Option<String>,
}

fn notice_text(code: Option<&str>) -> Option<&'static str> {
    Some(match code? {
        "saved" => "Saved.",
        "published" => "Published. It's live on the site now.",
        "unpublished" => "Moved back to drafts. It's no longer on the site.",
        "deleted" => "Deleted.",
        "restored" => "That version is back in the editor and saved. The one it replaced is in the history.",
        "translation" => "This is a draft copy for the other language. Translate it here, then publish.",
        "uploaded" => "Upload finished.",
        "approved" => "Comment approved. It now shows under the post.",
        "rejected" => "Comment rejected. Readers won't see it.",
        "backed_up" => "Backup finished. It's in the bucket now.",
        "mail_sent" => "Test e-mail sent. Check the inbox, and the spam folder if it isn't there.",
        "password" => "Password changed. Other devices have been signed out.",
        "key_revoked" => "Key revoked. It stopped working just now.",
        "revoked" => "Signed out on the other devices.",
        "revoked-one" => "Signed out on that device.",
        "passkey_added" => "Passkey added. You can sign in with it from now on.",
        "passkey_removed" => "Passkey removed. It can't sign in here any more.",
        "twostep_off" => "Two-step sign-in is off. Your password is all that's needed now.",
        "backup_started" => "Backup started. This page shows the result when it's done.",
        "backup_running" => "A backup is already going. This page shows the result when it's done.",
        "subscriber_removed" => "Removed. That address won't get any more posts.",
        "author_removed" => "Author removed. Their posts are now under your name.",
        _ => return None,
    })
}

async fn chrome(app: &AppState, who: &Actor, section: &'static str, notice: Option<&str>) -> Result<Chrome, AppError> {
    let pending = if who.owner { app.db.run(|c| Ok(models::comment_counts(c)?.pending)).await? } else { 0 };
    Ok(Chrome {
        assets: app.assets.base.clone(),
        site_name: app.site().name.clone(),
        icon_file: app.site().icon_file.clone(),
        section,
        pending,
        notice: notice_text(notice),
        video_uploads: app.cfg.video_uploads,
        owner: who.owner,
    })
}

fn bare_chrome(app: &AppState) -> Chrome {
    Chrome {
        assets: app.assets.base.clone(),
        site_name: app.site().name.clone(),
        icon_file: app.site().icon_file.clone(),
        section: "",
        pending: 0,
        notice: None,
        video_uploads: app.cfg.video_uploads,
        owner: false,
    }
}

async fn has_owner(app: &AppState) -> Result<bool, AppError> {
    app.db.run(|c| Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM users)", [], |r| r.get(0))?)).await
}

fn parse_ids(csv: &str) -> Vec<i64> {
    let mut ids: Vec<i64> = Vec::new();
    for id in csv.split(',').filter_map(|s| s.trim().parse().ok()) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

#[derive(Template)]
#[template(path = "admin/dashboard.html")]
struct Dashboard {
    c: Chrome,
    waiting: Vec<Comment>,
    drafts: Vec<Post>,
    scheduled: Vec<Post>,
    empty_site: bool,
}

async fn dashboard(Admin(who): Admin, State(app): State<AppState>, Query(q): Query<Notice>) -> Result<Response, AppError> {
    let offset = app.site().utc_offset;
    let (owner, only) = (who.owner, who.only_own());
    let (waiting, drafts, scheduled, empty_site) = app
        .db
        .run(move |c| {
            let any: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM posts) OR EXISTS (SELECT 1 FROM gallery)", [], |r| r.get(0))?;
            let waiting = if owner { models::comments_with_status(c, "pending", 30, offset)? } else { Vec::new() };
            Ok((waiting, models::drafts(c, only, offset)?, models::scheduled(c, only, offset)?, !any && owner))
        })
        .await?;
    view::page(Dashboard { c: chrome(&app, &who, "home", q.n.as_deref()).await?, waiting, drafts, scheduled, empty_site })
}
