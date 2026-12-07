use super::{Chrome, Notice, chrome, parse_ids};
use crate::{
    AppState,
    auth::{self, Actor, Admin},
    error::AppError,
    markdown,
    models::{self, Media, Post},
    util, view,
};
use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::{get, post},
};
use r2d2_sqlite::rusqlite::{OptionalExtension, params};
use serde::Deserialize;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/posts", get(posts))
        .route("/admin/posts/new", get(new_post).post(create_post))
        .route("/admin/posts/{id}", get(edit_post).post(update_post))
        .route("/admin/posts/{id}/delete", post(delete_post))
        .route("/admin/preview", post(preview))
}

#[derive(Template)]
#[template(path = "admin/posts.html")]
struct PostsPage {
    c: Chrome,
    kind: &'static str,
    label: &'static str,
    posts: Vec<Post>,
    /// Shows who wrote each post, once there is more than one account.
    bylines: bool,
}

#[derive(Deserialize)]
struct KindQuery {
    kind: Option<String>,
    n: Option<String>,
}

fn kind_of(input: Option<&str>) -> &'static str {
    if input == Some("work") { "work" } else { "blog" }
}

/// Work is the owner's portfolio; authors write blog posts.
fn kind_for(who: &Actor, input: Option<&str>) -> Result<&'static str, AppError> {
    let kind = kind_of(input);
    if kind == "work" && !who.owner { Err(AppError::Forbidden) } else { Ok(kind) }
}

async fn posts(Admin(who): Admin, State(app): State<AppState>, Query(q): Query<KindQuery>) -> Result<Response, AppError> {
    let kind = kind_for(&who, q.kind.as_deref())?;
    let offset = app.site().utc_offset;
    let only = who.only_own();
    let (posts, bylines) = app.db.run(move |c| Ok((models::all_posts(c, kind, only, offset)?, models::author_count(c)? > 1))).await?;
    let bylines = bylines && who.owner && kind == "blog";
    view::page(PostsPage { c: chrome(&app, &who, kind, q.n.as_deref()).await?, kind, label: models::kind_label(kind), posts, bylines })
}

#[derive(Template)]
#[template(path = "admin/post_edit.html")]
struct PostEditor {
    c: Chrome,
    p: Post,
    attached: Vec<Media>,
    attached_ids: String,
    published_local: String,
    offset_label: String,
    error: Option<String>,
}

impl PostEditor {
    fn is_new(&self) -> bool {
        self.p.id == 0
    }
}

fn blank_post(kind: &str) -> Post {
    Post {
        id: 0,
        kind: kind.to_string(),
        slug: String::new(),
        title: String::new(),
        summary: String::new(),
        body_md: String::new(),
        body_html: String::new(),
        status: "draft".into(),
        published_at: None,
        role: String::new(),
        client: String::new(),
        year: String::new(),
        link: String::new(),
        comments_open: true,
        updated_at: 0,
        tags: Vec::new(),
        author_id: 0,
        author_name: String::new(),
        author_slug: String::new(),
        thumb: None,
        date: String::new(),
        date_iso: String::new(),
        minutes: 0,
    }
}

fn ids_of(media: &[Media]) -> String {
    media.iter().map(|m| m.id.to_string()).collect::<Vec<_>>().join(",")
}

async fn editor(
    app: &AppState,
    who: &Actor,
    p: Post,
    attached: Vec<Media>,
    notice: Option<&str>,
    error: Option<String>,
) -> Result<PostEditor, AppError> {
    let site = app.site();
    let section = kind_of(Some(&p.kind));
    Ok(PostEditor {
        c: chrome(app, who, section, notice).await?,
        attached_ids: ids_of(&attached),
        published_local: p.published_at.map(|t| util::datetime_local(t, site.utc_offset)).unwrap_or_default(),
        offset_label: site.offset_label(),
        p,
        attached,
        error,
    })
}

async fn new_post(Admin(who): Admin, State(app): State<AppState>, Query(q): Query<KindQuery>) -> Result<Response, AppError> {
    let kind = kind_for(&who, q.kind.as_deref())?;
    view::page(editor(&app, &who, blank_post(kind), Vec::new(), None, None).await?)
}

async fn edit_post(
    Admin(who): Admin,
    State(app): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<Notice>,
) -> Result<Response, AppError> {
    let offset = app.site().utc_offset;
    let (p, attached) = app
        .db
        .run(move |c| {
            let p = models::post_by_id(c, id, offset)?.ok_or(AppError::NotFound)?;
            let attached = models::post_media(c, id)?;
            Ok((p, attached))
        })
        .await?;
    // Someone else's post answers like one that isn't there.
    if !who.may_edit(p.author_id) {
        return Err(AppError::NotFound);
    }
    view::page(editor(&app, &who, p, attached, q.n.as_deref(), None).await?)
}

#[derive(Deserialize, Default)]
pub(crate) struct PostInput {
    pub kind: String,
    pub title: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub body_md: String,
    #[serde(default)]
    pub thumb_id: String,
    #[serde(default)]
    pub media_ids: String,
    #[serde(default)]
    pub published_at: String,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub client: String,
    #[serde(default)]
    pub year: String,
    #[serde(default)]
    pub link: String,
    #[serde(default)]
    pub tags: String,
    pub comments_open: Option<String>,
    #[serde(default)]
    pub action: String,
}

/// What stops this from being saved, in words for the person who typed it.
pub(crate) fn problem(input: &PostInput, offset: i64) -> Option<&'static str> {
    let link = input.link.trim();
    let when = input.published_at.trim();
    if input.title.trim().is_empty() {
        Some("Give it a title before saving.")
    } else if !link.is_empty() && !link.starts_with("https://") && !link.starts_with("http://") {
        Some("The project link has to start with https://")
    } else if !when.is_empty() && util::parse_datetime_local(when, offset).is_none() {
        Some("The publish date isn't a date the server understands. Pick it again.")
    } else {
        None
    }
}

async fn create_post(Admin(who): Admin, State(app): State<AppState>, Form(input): Form<PostInput>) -> Result<Response, AppError> {
    save_post(app, who, 0, input).await
}

async fn update_post(
    Admin(who): Admin,
    State(app): State<AppState>,
    Path(id): Path<i64>,
    Form(input): Form<PostInput>,
) -> Result<Response, AppError> {
    save_post(app, who, id, input).await
}

async fn save_post(app: AppState, who: Actor, id: i64, input: PostInput) -> Result<Response, AppError> {
    let offset = app.site().utc_offset;
    let kind = kind_for(&who, Some(&input.kind))?;
    let title = input.title.trim().to_string();
    let link = input.link.trim().to_string();
    let error = problem(&input, offset);

    let media_ids = parse_ids(&input.media_ids);
    let thumb_id: Option<i64> = input.thumb_id.trim().parse().ok();

    if let Some(error) = error {
        let ids = media_ids.clone();
        let (existing, thumb, attached) = app
            .db
            .run(move |c| {
                let existing = if id == 0 { None } else { models::post_by_id(c, id, offset)? };
                let thumb = match thumb_id {
                    Some(t) => models::media_by_id(c, t)?,
                    None => None,
                };
                let mut attached = Vec::new();
                for m in ids {
                    attached.extend(models::media_by_id(c, m)?);
                }
                Ok((existing, thumb, attached))
            })
            .await?;
        if existing.as_ref().is_some_and(|p| !who.may_edit(p.author_id)) {
            return Err(AppError::NotFound);
        }
        let mut p = existing.unwrap_or_else(|| blank_post(kind));
        p.title = title;
        p.slug = input.slug;
        p.summary = input.summary;
        p.body_md = input.body_md;
        p.role = input.role;
        p.client = input.client;
        p.year = input.year;
        p.link = link;
        p.comments_open = input.comments_open.is_some();
        p.tags = models::parse_tags(&input.tags);
        p.thumb = thumb;
        let page = editor(&app, &who, p, attached, None, Some(error.into())).await?;
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }

    let (saved_id, outcome) = write_post(&app, &who, id, input).await?;
    Ok(Redirect::to(&format!("/admin/posts/{saved_id}?n={outcome}")).into_response())
}

/// Saves a post that `problem` has passed, and returns its id with what happened to it.
pub(crate) async fn write_post(app: &AppState, who: &Actor, id: i64, input: PostInput) -> Result<(i64, &'static str), AppError> {
    let kind = kind_of(Some(&input.kind));
    let title = input.title.trim().to_string();
    let link = input.link.trim().to_string();
    let published_at = util::parse_datetime_local(input.published_at.trim(), app.site().utc_offset);
    let media_ids = parse_ids(&input.media_ids);
    let thumb_id: Option<i64> = input.thumb_id.trim().parse().ok();
    let logged_title = title.clone();
    let (only, writes_as) = (who.only_own(), who.writes_as());
    if kind == "work" && !who.owner {
        return Err(AppError::Forbidden);
    }
    let (saved_id, outcome) = app
        .db
        .run(move |c| {
            let tx = c.transaction()?;
            let current: Option<(String, Option<i64>)> = if id == 0 {
                None
            } else {
                let found: (String, Option<i64>, i64) = tx
                    .query_row("SELECT status, published_at, author_id FROM posts WHERE id = ?1", [id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
                    .optional()?
                    .ok_or(AppError::NotFound)?;
                if only.is_some_and(|me| me != found.2) {
                    return Err(AppError::NotFound);
                }
                Some((found.0, found.1))
            };
            let was_published = current.as_ref().is_some_and(|(s, _)| s == "published");
            let (status, outcome) = match input.action.as_str() {
                "publish" => ("published", if was_published { "saved" } else { "published" }),
                "unpublish" => ("draft", "unpublished"),
                _ if was_published => ("published", "saved"),
                _ => ("draft", "saved"),
            };
            let published_at = published_at
                .or(current.and_then(|(_, at)| at))
                .or_else(|| (status == "published").then(util::now));

            let wanted = if input.slug.trim().is_empty() { util::slugify(&title) } else { util::slugify(&input.slug) };
            let slug = models::free_slug(&tx, kind, &wanted, id)?;
            let body_html = markdown::render(&input.body_md, &|file| models::image_info(&tx, file));
            let thumb_id = match thumb_id {
                Some(t) => models::media_by_id(&tx, t)?.map(|m| m.id),
                None => None,
            };
            let now = util::now();
            let fields = params![
                slug,
                title,
                input.summary.trim(),
                input.body_md,
                body_html,
                thumb_id,
                status,
                published_at,
                input.role.trim(),
                input.client.trim(),
                input.year.trim(),
                link,
                input.comments_open.is_some(),
                now,
                kind,
                id,
                writes_as,
            ];
            let saved_id = if id == 0 {
                tx.execute(
                    "INSERT INTO posts (slug, title, summary, body_md, body_html, thumb_id, status, published_at, role, client, year, link, \
                     comments_open, updated_at, kind, created_at, author_id) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?14 + ?16, ?17)",
                    fields,
                )?;
                tx.last_insert_rowid()
            } else {
                tx.execute(
                    "UPDATE posts SET slug = ?1, title = ?2, summary = ?3, body_md = ?4, body_html = ?5, thumb_id = ?6, status = ?7, \
                     published_at = ?8, role = ?9, client = ?10, year = ?11, link = ?12, comments_open = ?13, updated_at = ?14 \
                     WHERE id = ?16 AND kind = ?15 AND ?17 > 0",
                    fields,
                )?;
                id
            };
            models::set_tags(&tx, saved_id, &models::parse_tags(&input.tags))?;
            tx.execute("DELETE FROM post_media WHERE post_id = ?1", [saved_id])?;
            for (position, media_id) in media_ids.iter().enumerate() {
                tx.execute(
                    "INSERT OR IGNORE INTO post_media (post_id, media_id, position) SELECT ?1, id, ?3 FROM media WHERE id = ?2",
                    params![saved_id, media_id, position as i64],
                )?;
            }
            tx.commit()?;
            Ok((saved_id, outcome))
        })
        .await?;
    let event = match outcome {
        "published" => "post_published",
        "unpublished" => "post_unpublished",
        _ if id == 0 => "post_created",
        _ => "post_saved",
    };
    auth::record(app, who, event, &logged_title).await?;
    Ok((saved_id, outcome))
}

async fn delete_post(Admin(who): Admin, State(app): State<AppState>, Path(id): Path<i64>) -> Result<Response, AppError> {
    let only = who.only_own();
    let (kind, title): (String, String) = app
        .db
        .run(move |c| {
            let found = c
                .query_row("SELECT kind, title FROM posts WHERE id = ?1 AND (?2 IS NULL OR author_id = ?2)", params![id, only], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .optional()?
                .ok_or(AppError::NotFound)?;
            c.execute("DELETE FROM posts WHERE id = ?1", [id])?;
            Ok(found)
        })
        .await?;
    auth::record(&app, &who, "post_deleted", &title).await?;
    Ok(Redirect::to(&format!("/admin/posts?kind={kind}&n=deleted")).into_response())
}

#[derive(Deserialize)]
struct PreviewInput {
    body_md: String,
}

async fn preview(_: Admin, State(app): State<AppState>, Form(input): Form<PreviewInput>) -> Result<Response, AppError> {
    let html = app.db.run(move |c| Ok(markdown::render(&input.body_md, &|file| models::image_info(c, file)))).await?;
    Ok(([(header::CONTENT_TYPE, "text/html; charset=utf-8")], html).into_response())
}
