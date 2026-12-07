use super::{Chrome, Notice, chrome};
use crate::{
    AppState,
    auth::{self, Actor, Admin, Owner},
    error::AppError,
    media,
    models::{self, Media},
    util, view,
};
use askama::Template;
use axum::{
    Form, Json, Router,
    extract::{Multipart, Path, Query, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use r2d2_sqlite::rusqlite::params;
use serde::{Deserialize, Serialize};

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/media", get(media_page))
        .route("/admin/media.json", get(media_json))
        .route("/admin/media/{id}", post(update_media))
        .route("/admin/media/{id}/delete", post(delete_media))
}

pub(super) fn upload_routes() -> Router<AppState> {
    Router::new().route("/admin/media", post(upload_media))
}

#[derive(Template)]
#[template(path = "admin/media.html")]
struct MediaPage {
    c: Chrome,
    items: Vec<Media>,
    limit_label: String,
}

async fn media_page(Admin(who): Admin, State(app): State<AppState>, Query(q): Query<Notice>) -> Result<Response, AppError> {
    let items = app.db.run(|c| Ok(models::media_library(c, 500)?)).await?;
    let limit_label = util::human_bytes(app.cfg.max_upload_bytes as i64);
    view::page(MediaPage { c: chrome(&app, &who, "media", q.n.as_deref()).await?, items, limit_label })
}

#[derive(Serialize)]
struct MediaJson {
    id: i64,
    kind: String,
    url: String,
    thumb: String,
    alt: String,
    name: String,
    width: i64,
    height: i64,
    poster: Option<String>,
}

impl From<&Media> for MediaJson {
    fn from(m: &Media) -> Self {
        Self {
            id: m.id,
            kind: m.kind.clone(),
            url: m.url(),
            thumb: m.thumb_url(),
            alt: m.alt.clone(),
            name: m.original_name.clone(),
            width: m.width,
            height: m.height,
            poster: m.poster_url(),
        }
    }
}

async fn media_json(_: Admin, State(app): State<AppState>) -> Result<Response, AppError> {
    let items = app.db.run(|c| Ok(models::media_library(c, 500)?)).await?;
    Ok(Json(items.iter().map(MediaJson::from).collect::<Vec<_>>()).into_response())
}

pub(super) async fn note_upload(app: &AppState, who: &Actor, count: usize) -> Result<(), AppError> {
    if count == 0 {
        return Ok(());
    }
    auth::record(app, who, "media_uploaded", &format!("{count} file{}", if count == 1 { "" } else { "s" })).await
}

pub(super) async fn receive(app: &AppState, mut form: Multipart) -> Result<Vec<Media>, AppError> {
    let mut stored = Vec::new();
    while let Some(field) = form.next_field().await.map_err(|e| AppError::BadRequest(format!("The upload couldn't be read: {e}")))? {
        if field.name() == Some("file") && field.file_name().is_some_and(|n| !n.is_empty()) {
            stored.push(media::store(app, field).await?);
        }
    }
    if stored.is_empty() {
        return Err(AppError::BadRequest("Choose at least one file to upload.".into()));
    }
    Ok(stored)
}

fn wants_json(headers: &HeaderMap) -> bool {
    headers.get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.starts_with("application/json"))
}

async fn upload_media(Admin(who): Admin, State(app): State<AppState>, headers: HeaderMap, form: Multipart) -> Result<Response, AppError> {
    let stored = receive(&app, form).await?;
    note_upload(&app, &who, stored.len()).await?;
    if wants_json(&headers) {
        return Ok(Json(stored.iter().map(MediaJson::from).collect::<Vec<_>>()).into_response());
    }
    Ok(Redirect::to("/admin/media?n=uploaded").into_response())
}

#[derive(Deserialize)]
struct AltInput {
    alt: String,
    #[serde(default)]
    poster_id: String,
}

async fn update_media(
    _: Owner,
    State(app): State<AppState>,
    Path(id): Path<i64>,
    Form(input): Form<AltInput>,
) -> Result<Response, AppError> {
    let poster: Option<i64> = input.poster_id.trim().parse().ok();
    app.db
        .run(move |c| {
            Ok(c.execute(
                "UPDATE media SET alt = ?1, poster_id = CASE WHEN kind = 'video' THEN (SELECT p.id FROM media p WHERE p.id = ?3 AND p.kind = 'image') END \
                 WHERE id = ?2",
                params![input.alt.trim(), id, poster],
            )?)
        })
        .await?;
    app.reload_site().await?;
    Ok(Redirect::to("/admin/media?n=saved").into_response())
}

async fn delete_media(Owner(who): Owner, State(app): State<AppState>, Path(id): Path<i64>) -> Result<Response, AppError> {
    let gone = app
        .db
        .run(move |c| {
            let m = models::media_by_id(c, id)?.ok_or(AppError::NotFound)?;
            c.execute("DELETE FROM media WHERE id = ?1", [id])?;
            Ok(m)
        })
        .await?;
    media::delete_files(&app, &gone).await;
    auth::record(&app, &who, "media_deleted", &gone.file).await?;
    app.reload_site().await?;
    Ok(Redirect::to("/admin/media?n=deleted").into_response())
}
