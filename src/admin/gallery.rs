use super::{
    Chrome, Notice, chrome,
    media::{note_upload, receive},
    parse_ids,
};
use crate::{
    AppState,
    auth::{self, Owner},
    error::AppError,
    models::{self, GalleryItem},
    util, view,
};
use askama::Template;
use axum::{
    Form, Router,
    extract::{Multipart, Query, State},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use r2d2_sqlite::rusqlite::params;
use serde::Deserialize;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/admin/gallery", get(gallery_page).post(save_gallery)).route("/admin/gallery/add", post(add_to_gallery))
}

pub(super) fn upload_routes() -> Router<AppState> {
    Router::new().route("/admin/gallery/upload", post(upload_gallery))
}

#[derive(Template)]
#[template(path = "admin/gallery.html")]
struct GalleryAdmin {
    c: Chrome,
    items: Vec<GalleryItem>,
}

async fn gallery_page(Owner(who): Owner, State(app): State<AppState>, Query(q): Query<Notice>) -> Result<Response, AppError> {
    let items = app.db.run(|c| Ok(models::gallery(c, 2000)?)).await?;
    view::page(GalleryAdmin { c: chrome(&app, &who, "gallery", q.n.as_deref()).await?, items })
}

pub(crate) async fn append_to_gallery(app: &AppState, media_ids: Vec<i64>) -> Result<(), AppError> {
    app.db
        .run(move |c| {
            let tx = c.transaction()?;
            for id in media_ids {
                tx.execute(
                    "INSERT OR IGNORE INTO gallery (media_id, position, created_at) \
                     SELECT id, (SELECT coalesce(max(position), 0) + 1 FROM gallery), ?2 FROM media WHERE id = ?1 AND kind = 'image'",
                    params![id, util::now()],
                )?;
            }
            Ok(tx.commit()?)
        })
        .await?;
    app.reload_site().await
}

async fn upload_gallery(Owner(who): Owner, State(app): State<AppState>, form: Multipart) -> Result<Response, AppError> {
    let stored = receive(&app, form).await?;
    note_upload(&app, &who, stored.len()).await?;
    append_to_gallery(&app, stored.iter().map(|m| m.id).collect()).await?;
    Ok(Redirect::to("/admin/gallery?n=uploaded").into_response())
}

#[derive(Deserialize)]
struct AddInput {
    media_ids: String,
}

async fn add_to_gallery(Owner(who): Owner, State(app): State<AppState>, Form(input): Form<AddInput>) -> Result<Response, AppError> {
    append_to_gallery(&app, parse_ids(&input.media_ids)).await?;
    auth::record(&app, &who, "gallery_saved", "Added photos").await?;
    Ok(Redirect::to("/admin/gallery?n=saved").into_response())
}

/// One form covers the whole page: captions, alt text, moving a photo up or down, removing one.
/// Photos are stored in the order their fields arrive.
async fn save_gallery(
    Owner(who): Owner,
    State(app): State<AppState>,
    Form(fields): Form<Vec<(String, String)>>,
) -> Result<Response, AppError> {
    let mut order: Vec<(i64, String, String)> = Vec::new();
    let (mut moving, mut removing) = (None, None);
    for (key, value) in fields {
        if let Some(id) = key.strip_prefix("caption_").and_then(|v| v.parse().ok()) {
            order.push((id, value.trim().to_string(), String::new()));
        } else if let Some(id) = key.strip_prefix("alt_").and_then(|v| v.parse::<i64>().ok()) {
            if let Some(row) = order.iter_mut().find(|r| r.0 == id) {
                row.2 = value.trim().to_string();
            }
        } else if key == "move" {
            moving = value.split_once(':').and_then(|(dir, id)| Some((dir == "up", id.parse::<i64>().ok()?)));
        } else if key == "remove" {
            removing = value.parse::<i64>().ok();
        }
    }
    if let Some((up, id)) = moving
        && let Some(i) = order.iter().position(|r| r.0 == id)
    {
        let j = if up { i.checked_sub(1) } else { Some(i + 1).filter(|j| *j < order.len()) };
        if let Some(j) = j {
            order.swap(i, j);
        }
    }
    app.db
        .run(move |c| {
            let tx = c.transaction()?;
            for (position, (id, caption, alt)) in order.iter().enumerate() {
                tx.execute("UPDATE gallery SET caption = ?1, position = ?2 WHERE id = ?3", params![caption, position as i64 + 1, id])?;
                tx.execute("UPDATE media SET alt = ?1 WHERE id = (SELECT media_id FROM gallery WHERE id = ?2)", params![alt, id])?;
            }
            if let Some(id) = removing {
                tx.execute("DELETE FROM gallery WHERE id = ?1", [id])?;
            }
            Ok(tx.commit()?)
        })
        .await?;
    app.reload_site().await?;
    auth::record(&app, &who, "gallery_saved", if removing.is_some() { "Removed a photo" } else { "Captions and order" }).await?;
    Ok(Redirect::to("/admin/gallery?n=saved").into_response())
}
