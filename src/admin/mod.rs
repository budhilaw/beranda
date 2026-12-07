mod comments;
pub(crate) mod gallery;
mod media;
pub(crate) mod posts;
mod session;
mod settings;

use crate::{
    AppState,
    auth::Admin,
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
        .merge(posts::routes())
        .merge(media::routes())
        .merge(gallery::routes())
        .merge(comments::routes())
        .merge(settings::routes())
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
        "uploaded" => "Upload finished.",
        "approved" => "Comment approved. It now shows under the post.",
        "rejected" => "Comment rejected. Readers won't see it.",
        "backed_up" => "Backup finished. It's in the bucket now.",
        "mail_sent" => "Test e-mail sent. Check the inbox, and the spam folder if it isn't there.",
        "password" => "Password changed. Other devices have been signed out and API keys revoked.",
        "key_revoked" => "Key revoked. It stopped working just now.",
        "revoked" => "Signed out on the other devices.",
        "revoked-one" => "Signed out on that device.",
        "twostep_off" => "Two-step sign-in is off. Your password is all that's needed now.",
        _ => return None,
    })
}

async fn chrome(app: &AppState, section: &'static str, notice: Option<&str>) -> Result<Chrome, AppError> {
    let pending = app.db.run(|c| Ok(models::comment_counts(c)?.pending)).await?;
    Ok(Chrome {
        assets: app.assets.base.clone(),
        site_name: app.site().name.clone(),
        icon_file: app.site().icon_file.clone(),
        section,
        pending,
        notice: notice_text(notice),
        video_uploads: app.cfg.video_uploads,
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
    }
}

async fn has_owner(app: &AppState) -> Result<bool, AppError> {
    app.db.run(|c| Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM admin)", [], |r| r.get(0))?)).await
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
    empty_site: bool,
}

async fn dashboard(_: Admin, State(app): State<AppState>, Query(q): Query<Notice>) -> Result<Response, AppError> {
    let offset = app.site().utc_offset;
    let (waiting, drafts, empty_site) = app
        .db
        .run(move |c| {
            let any: bool = c.query_row("SELECT EXISTS (SELECT 1 FROM posts) OR EXISTS (SELECT 1 FROM gallery)", [], |r| r.get(0))?;
            Ok((models::comments_with_status(c, "pending", 30, offset)?, models::drafts(c, offset)?, !any))
        })
        .await?;
    view::page(Dashboard { c: chrome(&app, "home", q.n.as_deref()).await?, waiting, drafts, empty_site })
}
