use super::{Chrome, chrome, parse_ids};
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
        .route("/admin/posts/{id}/translate", post(translate_post))
        .route("/admin/posts/{id}/history", get(history))
        .route("/admin/posts/{id}/restore", post(restore))
        .route("/admin/autosave", post(autosave))
        .route("/admin/autosave/discard", post(discard_autosave))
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
    /// Opens the editor on what autosave kept.
    draft: Option<String>,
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
    /// The language picked in the form.
    lang: String,
    /// Posts in the other language this one could be the translation of.
    twins: Vec<(i64, String)>,
    revisions: i64,
    kept: Kept,
}

/// What autosave is holding for this post and this person.
enum Kept {
    Nothing,
    /// Text newer than the saved post, with when it was kept.
    Waiting(String),
    /// That text is in the form now, not yet saved.
    Showing(String),
}

impl PostEditor {
    fn is_new(&self) -> bool {
        self.p.id == 0
    }

    fn langs(&self) -> [(&'static str, &'static str); 2] {
        models::LANGS
    }

    /// The language a translation of this post would be in.
    fn other_lang(&self) -> &'static str {
        models::lang_name(if self.lang == "id" { "en" } else { "id" })
    }

    fn autosave_path(&self) -> String {
        if self.is_new() { format!("/admin/posts/new?kind={}&draft=1", self.p.kind) } else { format!("/admin/posts/{}?draft=1", self.p.id) }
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
        lang: String::new(),
        twin: None,
        thumb: None,
        date: String::new(),
        date_iso: String::new(),
        minutes: 0,
    }
}

fn ids_of(media: &[Media]) -> String {
    media.iter().map(|m| m.id.to_string()).collect::<Vec<_>>().join(",")
}

/// Builds the editor page. `from_autosave` puts what autosave kept into the form.
async fn editor(
    app: &AppState,
    who: &Actor,
    mut p: Post,
    attached: Vec<Media>,
    notice: Option<&str>,
    error: Option<String>,
    from_autosave: bool,
) -> Result<PostEditor, AppError> {
    let site = app.site();
    let section = kind_of(Some(&p.kind));
    let lang = if p.lang.is_empty() { default_lang(&site.lang).to_string() } else { p.lang.clone() };
    let (user, only, id, kind, wanted, twin) =
        (who.user, who.only_own(), p.id, p.kind.clone(), lang.clone(), p.twin.as_ref().map(|t| t.id));
    let site_lang = models::lang_code(&site.lang);
    let (twins, revisions, kept) = app
        .db
        .run(move |c| {
            // A post can pair with one in the other language that has no pair yet, or with its own.
            let mut stmt = c.prepare_cached(
                "SELECT id, title FROM posts WHERE kind = ?1 AND id <> ?2 AND CASE lang WHEN '' THEN ?3 ELSE lang END <> ?4 \
                 AND (twin_id IS NULL OR id IS ?5) AND (?6 IS NULL OR author_id = ?6) ORDER BY updated_at DESC LIMIT 200",
            )?;
            let twins = stmt.query_map(params![kind, id, site_lang, wanted, twin, only], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let twins = twins.collect::<Result<Vec<(i64, String)>, _>>()?;
            Ok((twins, models::revision_count(c, id)?, models::autosave(c, user, id, &kind)?))
        })
        .await?;
    let now = models::Text { title: p.title.clone(), summary: p.summary.clone(), body_md: p.body_md.clone() };
    let kept = match kept.filter(|(at, text)| *at >= p.updated_at && *text != now) {
        Some((at, text)) if from_autosave => {
            (p.title, p.summary, p.body_md) = (text.title, text.summary, text.body_md);
            Kept::Showing(util::date_time(at, site.utc_offset))
        }
        Some((at, _)) => Kept::Waiting(util::date_time(at, site.utc_offset)),
        None => Kept::Nothing,
    };
    Ok(PostEditor {
        c: chrome(app, who, section, notice).await?,
        attached_ids: ids_of(&attached),
        published_local: p.published_at.map(|t| util::datetime_local(t, site.utc_offset)).unwrap_or_default(),
        offset_label: site.offset_label(),
        p,
        attached,
        error,
        lang,
        twins,
        revisions,
        kept,
    })
}

/// The language a new post starts in: the site's when that is one posts can be written in.
fn default_lang(site_lang: &str) -> &'static str {
    if models::lang_code(site_lang) == "id" { "id" } else { "en" }
}

async fn new_post(Admin(who): Admin, State(app): State<AppState>, Query(q): Query<KindQuery>) -> Result<Response, AppError> {
    let kind = kind_for(&who, q.kind.as_deref())?;
    view::page(editor(&app, &who, blank_post(kind), Vec::new(), None, None, q.draft.is_some()).await?)
}

async fn edit_post(
    Admin(who): Admin,
    State(app): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<KindQuery>,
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
    view::page(editor(&app, &who, p, attached, q.n.as_deref(), None, q.draft.is_some()).await?)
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
    /// "en" or "id". Empty keeps the language the post already has.
    #[serde(default)]
    pub lang: String,
    /// The post this one translates. Empty keeps the pairing, "0" ends it.
    #[serde(default)]
    pub twin_id: String,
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
        if models::LANGS.iter().any(|l| l.0 == input.lang) {
            p.lang = input.lang;
        }
        let page = editor(&app, &who, p, attached, None, Some(error.into()), false).await?;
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
    let (only, writes_as, user) = (who.only_own(), who.writes_as(), who.user);
    let site_lang = models::lang_code(&app.site().lang);
    let new_lang = default_lang(&site_lang);
    if kind == "work" && !who.owner {
        return Err(AppError::Forbidden);
    }
    let (saved_id, outcome) = app
        .db
        .run(move |c| {
            let tx = c.transaction()?;
            let mut lang = if models::LANGS.iter().any(|l| l.0 == input.lang) { input.lang.clone() } else { new_lang.to_string() };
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
                let (was, at, old_lang): (models::Text, i64, String) =
                    tx.query_row("SELECT title, summary, body_md, updated_at, lang FROM posts WHERE id = ?1", [id], |r| {
                        Ok((models::Text { title: r.get(0)?, summary: r.get(1)?, body_md: r.get(2)? }, r.get(3)?, r.get(4)?))
                    })?;
                let becomes = models::Text { title: title.clone(), summary: input.summary.trim().to_string(), body_md: input.body_md.clone() };
                if was != becomes {
                    models::keep_revision(&tx, id, user, at, &was)?;
                }
                if input.lang.is_empty() {
                    lang = old_lang;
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
                lang,
            ];
            let saved_id = if id == 0 {
                tx.execute(
                    "INSERT INTO posts (slug, title, summary, body_md, body_html, thumb_id, status, published_at, role, client, year, link, \
                     comments_open, updated_at, kind, created_at, author_id, lang) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?14 + ?16, ?17, ?18)",
                    fields,
                )?;
                tx.last_insert_rowid()
            } else {
                tx.execute(
                    "UPDATE posts SET slug = ?1, title = ?2, summary = ?3, body_md = ?4, body_html = ?5, thumb_id = ?6, status = ?7, \
                     published_at = ?8, role = ?9, client = ?10, year = ?11, link = ?12, comments_open = ?13, updated_at = ?14, \
                     lang = ?18 WHERE id = ?16 AND kind = ?15 AND ?17 > 0",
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
            if let Ok(wanted) = input.twin_id.trim().parse::<i64>() {
                pair(&tx, saved_id, wanted, kind, &lang, &site_lang, only)?;
            }
            models::drop_autosave(&tx, user, id, kind)?;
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

/// Makes `post` and `wanted` each other's translation, or ends the pairing when `wanted` is 0.
/// A post that can't be the other half (same language, another kind, someone else's) ends it too.
fn pair(
    tx: &r2d2_sqlite::rusqlite::Connection,
    post: i64,
    wanted: i64,
    kind: &str,
    lang: &str,
    site_lang: &str,
    only: Option<i64>,
) -> Result<(), AppError> {
    let fits: bool = tx.query_row(
        "SELECT EXISTS (SELECT 1 FROM posts WHERE id = ?1 AND id <> ?2 AND kind = ?3 AND CASE lang WHEN '' THEN ?4 ELSE lang END <> ?5 \
         AND (?6 IS NULL OR author_id = ?6))",
        params![wanted, post, kind, site_lang, lang, only],
        |r| r.get(0),
    )?;
    tx.execute("UPDATE posts SET twin_id = NULL WHERE twin_id = ?1 OR id = ?1", [post])?;
    if fits {
        tx.execute("UPDATE posts SET twin_id = NULL WHERE twin_id = ?1 OR id = ?1", [wanted])?;
        tx.execute("UPDATE posts SET twin_id = ?2 WHERE id = ?1", [post, wanted])?;
        tx.execute("UPDATE posts SET twin_id = ?2 WHERE id = ?1", [wanted, post])?;
    }
    Ok(())
}

/// Starts the other language's version: a draft holding the same text, ready to be translated.
async fn translate_post(Admin(who): Admin, State(app): State<AppState>, Path(id): Path<i64>) -> Result<Response, AppError> {
    let (only, writes_as) = (who.only_own(), who.writes_as());
    let site_lang = models::lang_code(&app.site().lang);
    let (new_id, title) = app
        .db
        .run(move |c| {
            let tx = c.transaction()?;
            let found: Option<(String, String, String, Option<i64>)> = tx
                .query_row(
                    "SELECT kind, title, CASE lang WHEN '' THEN ?3 ELSE lang END, twin_id FROM posts WHERE id = ?1 AND (?2 IS NULL OR author_id = ?2)",
                    params![id, only, site_lang],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
                )
                .optional()?;
            let (kind, title, lang, twin) = found.ok_or(AppError::NotFound)?;
            if let Some(twin) = twin {
                return Ok((twin, title));
            }
            let other = if lang == "id" { "en" } else { "id" };
            let slug = models::free_slug(&tx, &kind, &format!("{}-{other}", util::slugify(&title)), 0)?;
            let now = util::now();
            tx.execute(
                "INSERT INTO posts (kind, slug, title, summary, body_md, body_html, thumb_id, status, role, client, year, link, comments_open, \
                 created_at, updated_at, author_id, lang, twin_id) \
                 SELECT kind, ?2, title, summary, body_md, body_html, thumb_id, 'draft', role, client, year, link, comments_open, ?3, ?3, ?4, ?5, id \
                 FROM posts WHERE id = ?1",
                params![id, slug, now, writes_as, other],
            )?;
            let new_id = tx.last_insert_rowid();
            tx.execute("UPDATE posts SET twin_id = ?2, lang = ?3 WHERE id = ?1", params![id, new_id, lang])?;
            tx.execute("INSERT INTO post_tags (post_id, slug, name) SELECT ?2, slug, name FROM post_tags WHERE post_id = ?1", [id, new_id])?;
            tx.execute(
                "INSERT INTO post_media (post_id, media_id, position) SELECT ?2, media_id, position FROM post_media WHERE post_id = ?1",
                [id, new_id],
            )?;
            tx.commit()?;
            Ok((new_id, title))
        })
        .await?;
    auth::record(&app, &who, "post_translated", &title).await?;
    Ok(Redirect::to(&format!("/admin/posts/{new_id}?n=translation")).into_response())
}

#[derive(Template)]
#[template(path = "admin/post_history.html")]
struct HistoryPage {
    c: Chrome,
    p: Post,
    revisions: Vec<models::Revision>,
    /// The older version being compared with the post as it is now.
    shown: Option<Shown>,
}

struct Shown {
    id: i64,
    when: String,
    who: String,
    /// Old and new, when the title or the summary changed.
    title: Option<(String, String)>,
    summary: Option<(String, String)>,
    /// The body compared line by line, or nothing when it is too long for that.
    lines: Option<Vec<models::DiffLine>>,
    old_body: String,
    added: usize,
    removed: usize,
}

#[derive(Deserialize)]
struct HistoryQuery {
    rev: Option<i64>,
    n: Option<String>,
}

async fn history(
    Admin(who): Admin,
    State(app): State<AppState>,
    Path(id): Path<i64>,
    Query(q): Query<HistoryQuery>,
) -> Result<Response, AppError> {
    let offset = app.site().utc_offset;
    let (p, revisions) =
        app.db.run(move |c| Ok((models::post_by_id(c, id, offset)?.ok_or(AppError::NotFound)?, models::revisions(c, id, offset)?))).await?;
    if !who.may_edit(p.author_id) {
        return Err(AppError::NotFound);
    }
    let picked = q.rev.or(revisions.first().map(|r| r.id));
    let shown = revisions.iter().find(|r| Some(r.id) == picked).map(|r| {
        let lines = models::diff_lines(&r.text.body_md, &p.body_md);
        let count = |kind| lines.as_ref().map_or(0, |l| l.iter().filter(|x| x.kind == kind).count());
        let changed = |old: &String, new: &String| (old != new).then(|| (old.clone(), new.clone()));
        Shown {
            id: r.id,
            when: r.when.clone(),
            who: r.who.clone(),
            title: changed(&r.text.title, &p.title),
            summary: changed(&r.text.summary, &p.summary),
            added: count('+'),
            removed: count('-'),
            lines,
            old_body: r.text.body_md.clone(),
        }
    });
    if q.rev.is_some() && shown.is_none() {
        return Err(AppError::NotFound);
    }
    let section = kind_of(Some(&p.kind));
    view::page(HistoryPage { c: chrome(&app, &who, section, q.n.as_deref()).await?, p, revisions, shown })
}

#[derive(Deserialize)]
struct RestoreInput {
    rev: i64,
}

/// Puts an older version's words back. What it replaces becomes a version of its own, so this can be undone.
async fn restore(
    Admin(who): Admin,
    State(app): State<AppState>,
    Path(id): Path<i64>,
    Form(input): Form<RestoreInput>,
) -> Result<Response, AppError> {
    let (only, user) = (who.only_own(), who.user);
    let title = app
        .db
        .run(move |c| {
            let tx = c.transaction()?;
            let now: Option<(models::Text, i64)> = tx
                .query_row(
                    "SELECT title, summary, body_md, updated_at FROM posts WHERE id = ?1 AND (?2 IS NULL OR author_id = ?2)",
                    params![id, only],
                    |r| Ok((models::Text { title: r.get(0)?, summary: r.get(1)?, body_md: r.get(2)? }, r.get(3)?)),
                )
                .optional()?;
            let (now, at) = now.ok_or(AppError::NotFound)?;
            let old = models::revision(&tx, id, input.rev, 0)?.ok_or(AppError::NotFound)?.text;
            if old != now {
                models::keep_revision(&tx, id, user, at, &now)?;
                let html = markdown::render(&old.body_md, &|file| models::image_info(&tx, file));
                tx.execute(
                    "UPDATE posts SET title = ?2, summary = ?3, body_md = ?4, body_html = ?5, updated_at = ?6 WHERE id = ?1",
                    params![id, old.title, old.summary, old.body_md, html, util::now()],
                )?;
            }
            tx.commit()?;
            Ok(old.title)
        })
        .await?;
    auth::record(&app, &who, "post_restored", &title).await?;
    Ok(Redirect::to(&format!("/admin/posts/{id}?n=restored")).into_response())
}

#[derive(Deserialize)]
struct AutosaveInput {
    #[serde(default)]
    post_id: i64,
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    body_md: String,
}

/// Keeps what is in the editor right now, apart from the post, so a closed tab loses nothing.
async fn autosave(Admin(who): Admin, State(app): State<AppState>, Form(input): Form<AutosaveInput>) -> Result<Response, AppError> {
    let kind = kind_for(&who, Some(&input.kind))?;
    let (user, only, offset) = (who.user, who.only_own(), app.site().utc_offset);
    let at = app
        .db
        .run(move |c| {
            if input.post_id != 0 {
                let mine: bool = c.query_row(
                    "SELECT EXISTS (SELECT 1 FROM posts WHERE id = ?1 AND kind = ?2 AND (?3 IS NULL OR author_id = ?3))",
                    params![input.post_id, kind, only],
                    |r| r.get(0),
                )?;
                if !mine {
                    return Err(AppError::NotFound);
                }
            }
            let text = models::Text { title: input.title, summary: input.summary, body_md: input.body_md };
            models::keep_autosave(c, user, input.post_id, kind, &text)?;
            Ok(util::now())
        })
        .await?;
    let clock = util::date_time(at, offset);
    Ok(axum::Json(serde_json::json!({ "kept": clock.rsplit(", ").next().unwrap_or("") })).into_response())
}

#[derive(Deserialize)]
struct DiscardInput {
    #[serde(default)]
    post_id: i64,
    kind: String,
}

async fn discard_autosave(Admin(who): Admin, State(app): State<AppState>, Form(input): Form<DiscardInput>) -> Result<Response, AppError> {
    let kind = kind_for(&who, Some(&input.kind))?;
    let (user, post) = (who.user, input.post_id);
    app.db.run(move |c| Ok(models::drop_autosave(c, user, post, kind)?)).await?;
    let back = if post == 0 { format!("/admin/posts/new?kind={kind}") } else { format!("/admin/posts/{post}") };
    Ok(Redirect::to(&back).into_response())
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
