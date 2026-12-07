use crate::{
    AppState,
    auth::{ClientIp, MaybeAdmin},
    error::AppError,
    models::{self, Comment, GalleryItem, Hit, Media, Post},
    notify, turnstile, util,
    view::{self, Chrome},
};
use askama::Template;
use axum::{
    Form, Router,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use r2d2_sqlite::rusqlite::params;
use serde::Deserialize;

const PER_PAGE: i64 = 12;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(home))
        .route("/blog", get(blog_index))
        .route("/blog/{slug}", get(blog_post).post(add_comment))
        .route("/work", get(work_index))
        .route("/work/{slug}", get(work_post))
        .route("/gallery", get(gallery))
        .route("/about", get(about))
        .route("/search", get(search))
        .route("/tag/{slug}", get(tag))
        .route("/icon", get(icon))
        .route("/share.png", get(share_card))
        .route("/feed.xml", get(feed))
        .route("/sitemap.xml", get(sitemap))
        .route("/robots.txt", get(robots))
}

#[derive(Template)]
#[template(path = "home.html")]
struct HomePage {
    c: Chrome,
    posts: Vec<Post>,
    work: Vec<Post>,
    photos: Vec<GalleryItem>,
    counts: Counts,
}

struct Counts {
    posts: i64,
    work: i64,
    photos: i64,
}

async fn home(State(app): State<AppState>) -> Result<Response, AppError> {
    let offset = app.site().utc_offset;
    let (posts, work, photos, counts) = app
        .db
        .run(move |c| {
            let counts = Counts {
                posts: models::published_count(c, "blog")?,
                work: models::published_count(c, "work")?,
                photos: models::gallery_count(c)?,
            };
            Ok((models::published(c, "blog", 5, 0, offset)?, models::published(c, "work", 4, 0, offset)?, models::gallery(c, 8)?, counts))
        })
        .await?;
    view::page(HomePage { c: Chrome::new(&app, "home", "", "/"), posts, work, photos, counts })
}

struct YearGroup {
    year: i64,
    posts: Vec<Post>,
}

#[derive(Template)]
#[template(path = "blog_index.html")]
struct BlogIndex {
    c: Chrome,
    groups: Vec<YearGroup>,
    page: i64,
    pages: i64,
}

#[derive(Deserialize)]
struct PageQuery {
    page: Option<i64>,
}

async fn blog_index(State(app): State<AppState>, Query(q): Query<PageQuery>) -> Result<Response, AppError> {
    let offset = app.site().utc_offset;
    let page = q.page.unwrap_or(1).max(1);
    let (posts, total) = app
        .db
        .run(move |c| Ok((models::published(c, "blog", PER_PAGE, (page - 1) * PER_PAGE, offset)?, models::published_count(c, "blog")?)))
        .await?;
    let pages = ((total + PER_PAGE - 1) / PER_PAGE).max(1);
    if page > pages {
        return Err(AppError::NotFound);
    }
    let mut groups: Vec<YearGroup> = Vec::new();
    for post in posts {
        let year = util::year_of(post.published_at.unwrap_or(0), offset);
        match groups.last_mut() {
            Some(g) if g.year == year => g.posts.push(post),
            _ => groups.push(YearGroup { year, posts: vec![post] }),
        }
    }
    let c = Chrome::new(&app, "blog", "Blog", "/blog").describe(&format!("Posts by {}.", app.site().name));
    view::page(BlogIndex { c, groups, page, pages })
}

#[derive(Default)]
struct CommentForm {
    name: String,
    email: String,
    body: String,
    name_error: Option<&'static str>,
    email_error: Option<&'static str>,
    body_error: Option<&'static str>,
    check_error: Option<&'static str>,
    ts: i64,
    sig: String,
}

#[derive(Template)]
#[template(path = "post.html")]
struct PostPage {
    c: Chrome,
    p: Post,
    media: Vec<Media>,
    comments: Vec<Comment>,
    form: CommentForm,
    accepting: bool,
    sent: bool,
    draft: bool,
    turnstile: Option<String>,
}

#[derive(Deserialize)]
struct PostQuery {
    sent: Option<String>,
}

async fn load_post(
    app: &AppState,
    kind: &'static str,
    slug: String,
    owner: bool,
) -> Result<(Post, Vec<Media>, Vec<Comment>, bool), AppError> {
    let offset = app.site().utc_offset;
    app.db
        .run(move |c| {
            let post = models::post_by_slug(c, kind, &slug, offset)?.ok_or(AppError::NotFound)?;
            let live = post.is_published() && post.published_at.is_some_and(|t| t <= util::now());
            if !live && !owner {
                return Err(AppError::NotFound);
            }
            let media = models::post_media(c, post.id)?;
            let comments = if kind == "blog" { models::approved_comments(c, post.id, offset)? } else { Vec::new() };
            Ok((post, media, comments, !live))
        })
        .await
}

fn form_signature(app: &AppState, post_id: i64, ts: i64) -> String {
    let site = app.site();
    util::sha256_hex(&[site.secret.as_bytes(), post_id.to_string().as_bytes(), ts.to_string().as_bytes()])[..32].to_string()
}

fn post_page(
    app: &AppState,
    p: Post,
    media: Vec<Media>,
    comments: Vec<Comment>,
    mut form: CommentForm,
    sent: bool,
    draft: bool,
) -> PostPage {
    form.ts = util::now();
    form.sig = form_signature(app, p.id, form.ts);
    let accepting = app.site().comments_enabled && p.comments_open && !draft;
    let c = Chrome::new(app, "blog", &p.title, &p.url()).describe(&p.summary).with_image(p.thumb.as_ref().map(Media::url));
    PostPage { c, p, media, comments, form, accepting, sent, draft, turnstile: turnstile::site_key(app) }
}

async fn blog_post(
    State(app): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<PostQuery>,
    MaybeAdmin(owner): MaybeAdmin,
) -> Result<Response, AppError> {
    let (p, media, comments, draft) = load_post(&app, "blog", slug, owner).await?;
    view::page(post_page(&app, p, media, comments, CommentForm::default(), q.sent.is_some(), draft))
}

#[derive(Deserialize)]
struct CommentInput {
    name: String,
    #[serde(default)]
    email: String,
    body: String,
    /// Hidden from people; bots fill it in.
    #[serde(default)]
    website: String,
    ts: i64,
    sig: String,
    #[serde(default, rename = "cf-turnstile-response")]
    check: String,
}

async fn add_comment(
    State(app): State<AppState>,
    Path(slug): Path<String>,
    ClientIp(ip): ClientIp,
    Form(input): Form<CommentInput>,
) -> Result<Response, AppError> {
    let (p, media, comments, draft) = load_post(&app, "blog", slug, false).await?;
    let site = app.site();
    if !site.comments_enabled || !p.comments_open || draft {
        return Err(AppError::BadRequest("Comments are closed on this post.".into()));
    }
    let done = Redirect::to(&format!("{}?sent=1#comments", p.url())).into_response();

    let age = util::now() - input.ts;
    let genuine = util::ct_eq(&input.sig, &form_signature(&app, p.id, input.ts));
    if !input.website.is_empty() || !genuine || !(3..86_400).contains(&age) {
        // Looks automated. Answer as if it worked so the script learns nothing.
        return Ok(done);
    }
    if app.limiter.blocked("comment", ip, 5, 600) {
        crate::auth::log_event("comment_limited", ip, "");
        return Err(AppError::TooMany);
    }

    let mut form = CommentForm {
        name: input.name.trim().to_string(),
        email: input.email.trim().to_string(),
        body: input.body.trim().replace("\r\n", "\n"),
        ..Default::default()
    };
    if form.name.is_empty() {
        form.name_error = Some("Add a name so readers know who's writing.");
    } else if form.name.chars().count() > 60 {
        form.name_error = Some("Keep the name under 60 characters.");
    }
    if !form.email.is_empty() && (!form.email.contains('@') || form.email.len() > 120) {
        form.email_error = Some("That email address doesn't look right. Leave it blank if you'd rather not share one.");
    }
    match form.body.chars().count() {
        0..=1 => form.body_error = Some("Write a comment before sending."),
        4001.. => form.body_error = Some("That's over 4,000 characters. Trim it a little."),
        _ => {}
    }
    if form.name_error.is_some() || form.email_error.is_some() || form.body_error.is_some() {
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, post_page(&app, p, media, comments, form, false, false));
    }
    if !turnstile::passed(&app, &input.check).await {
        form.check_error = Some("The check above the button didn't finish. Wait for its tick, then send again.");
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, post_page(&app, p, media, comments, form, false, false));
    }

    app.limiter.record("comment", ip, 600);
    let (title, author) = (p.title.clone(), form.name.clone());
    let ip_hash = util::sha256_hex(&[site.secret.as_bytes(), ip.to_string().as_bytes()])[..12].to_string();
    let post_id = p.id;
    app.db
        .run(move |c| {
            let waiting: i64 = c.query_row("SELECT count(*) FROM comments WHERE status = 'pending'", [], |r| r.get(0))?;
            if waiting >= 500 {
                return Err(AppError::TooMany);
            }
            c.execute(
                "INSERT INTO comments (post_id, author, email, body, ip_hash, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![post_id, form.name, form.email, form.body, ip_hash, util::now()],
            )?;
            Ok(())
        })
        .await?;
    notify::comment_waiting(&app, &title, &author);
    Ok(done)
}

#[derive(Template)]
#[template(path = "work_index.html")]
struct WorkIndex {
    c: Chrome,
    items: Vec<Post>,
}

async fn work_index(State(app): State<AppState>) -> Result<Response, AppError> {
    let offset = app.site().utc_offset;
    let items = app.db.run(move |c| Ok(models::published(c, "work", 200, 0, offset)?)).await?;
    let c = Chrome::new(&app, "work", "Work", "/work").describe(&format!("Projects by {}.", app.site().name));
    view::page(WorkIndex { c, items })
}

#[derive(Template)]
#[template(path = "work.html")]
struct WorkPage {
    c: Chrome,
    p: Post,
    media: Vec<Media>,
    draft: bool,
}

async fn work_post(State(app): State<AppState>, Path(slug): Path<String>, MaybeAdmin(owner): MaybeAdmin) -> Result<Response, AppError> {
    let (p, media, _, draft) = load_post(&app, "work", slug, owner).await?;
    let c = Chrome::new(&app, "work", &p.title, &p.url()).describe(&p.summary).with_image(p.thumb.as_ref().map(Media::url));
    view::page(WorkPage { c, p, media, draft })
}

#[derive(Template)]
#[template(path = "gallery.html")]
struct GalleryPage {
    c: Chrome,
    items: Vec<GalleryItem>,
}

async fn gallery(State(app): State<AppState>) -> Result<Response, AppError> {
    let items = app.db.run(|c| Ok(models::gallery(c, 2000)?)).await?;
    if items.is_empty() {
        return Err(AppError::NotFound);
    }
    let c = Chrome::new(&app, "gallery", "Gallery", "/gallery").describe(&format!("Photos by {}.", app.site().name));
    view::page(GalleryPage { c, items })
}

#[derive(Template)]
#[template(path = "about.html")]
struct AboutPage {
    c: Chrome,
}

async fn about(State(app): State<AppState>) -> Result<Response, AppError> {
    if !app.site().has_about() {
        return Err(AppError::NotFound);
    }
    view::page(AboutPage { c: Chrome::new(&app, "about", "About", "/about") })
}

#[derive(Template)]
#[template(path = "search.html")]
struct SearchPage {
    c: Chrome,
    q: String,
    hits: Vec<Hit>,
}

#[derive(Deserialize)]
struct SearchQuery {
    #[serde(default)]
    q: String,
}

async fn search(State(app): State<AppState>, Query(input): Query<SearchQuery>) -> Result<Response, AppError> {
    let q: String = input.q.trim().chars().take(100).collect();
    let offset = app.site().utc_offset;
    let hits = match models::fts_query(&q) {
        Some(query) => app.db.run(move |c| Ok(models::search(c, &query, offset)?)).await?,
        None => Vec::new(),
    };
    let c = Chrome::new(&app, "", "Search", "").describe(&format!("Search posts and projects by {}.", app.site().name));
    view::page(SearchPage { c, q, hits })
}

#[derive(Template)]
#[template(path = "tag.html")]
struct TagPage {
    c: Chrome,
    name: String,
    posts: Vec<Post>,
}

async fn tag(State(app): State<AppState>, Path(slug): Path<String>) -> Result<Response, AppError> {
    let offset = app.site().utc_offset;
    let wanted = slug.clone();
    let (name, posts) = app
        .db
        .run(move |c| {
            let name = models::tag_name(c, &wanted)?.ok_or(AppError::NotFound)?;
            Ok((name, models::published_tagged(c, &wanted, offset)?))
        })
        .await?;
    let c = Chrome::new(&app, "", &name, &format!("/tag/{slug}")).describe(&format!("Everything tagged {name}."));
    view::page(TagPage { c, name, posts })
}

/// The browser-tab icon: the owner's image when one is set, otherwise the site's initial on a mint square.
async fn icon(State(app): State<AppState>) -> Response {
    let site = app.site();
    let cache = (header::CACHE_CONTROL, "public, max-age=3600");
    if !site.icon_file.is_empty() {
        return ([cache], Redirect::temporary(&format!("/media/{}", site.icon_file))).into_response();
    }
    let initial: String = site.name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().collect()).unwrap_or_default();
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 64 64"><rect width="64" height="64" rx="14" fill="#cfebdd"/><text x="32" y="45" text-anchor="middle" font-family="Georgia, serif" font-size="38" font-weight="700" fill="#17150f">{initial}</text></svg>"##
    );
    ([cache, (header::CONTENT_TYPE, "image/svg+xml")], svg).into_response()
}

/// The link-preview card used until the owner picks an image of their own: the mint arch, no text.
async fn share_card() -> Response {
    (
        [(header::CACHE_CONTROL, "public, max-age=86400"), (header::CONTENT_TYPE, "image/png")],
        include_bytes!("../brand/share.png").as_slice(),
    )
        .into_response()
}

async fn feed(State(app): State<AppState>) -> Result<Response, AppError> {
    let site = app.site();
    let base = app.cfg.base_url.clone();
    let rows = app
        .db
        .run(|c| {
            let mut stmt = c.prepare_cached(
                "SELECT slug, title, summary, body_html, published_at FROM posts \
                 WHERE kind = 'blog' AND status = 'published' AND published_at <= ?1 ORDER BY published_at DESC LIMIT 20",
            )?;
            let rows = stmt.query_map([util::now()], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, String>(2)?, r.get::<_, String>(3)?, r.get::<_, i64>(4)?))
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await?;

    let esc = util::xml_escape;
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss version=\"2.0\" xmlns:content=\"http://purl.org/rss/1.0/modules/content/\">\n<channel>\n\
         <title>{}</title>\n<link>{base}/blog</link>\n<description>{}</description>\n<language>{}</language>\n",
        esc(&site.name),
        esc(&site.description),
        esc(&site.lang)
    );
    for (slug, title, summary, html, ts) in rows {
        // Relative media links mean nothing inside a feed reader.
        let html = html.replace("=\"/media/", &format!("=\"{base}/media/")).replace("]]>", "]]&gt;");
        xml.push_str(&format!(
            "<item>\n<title>{}</title>\n<link>{base}/blog/{slug}</link>\n<guid>{base}/blog/{slug}</guid>\n<pubDate>{}</pubDate>\n\
             <description>{}</description>\n<content:encoded><![CDATA[{html}]]></content:encoded>\n</item>\n",
            esc(&title),
            util::rfc822(ts),
            esc(&summary),
        ));
    }
    xml.push_str("</channel>\n</rss>\n");
    Ok(([(header::CONTENT_TYPE, "application/rss+xml; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=600")], xml)
        .into_response())
}

async fn sitemap(State(app): State<AppState>) -> Result<Response, AppError> {
    let base = app.cfg.base_url.clone();
    let rows = app
        .db
        .run(|c| {
            let mut stmt = c.prepare_cached(
                "SELECT kind, slug, updated_at FROM posts WHERE status = 'published' AND published_at <= ?1 ORDER BY published_at DESC",
            )?;
            let rows = stmt.query_map([util::now()], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?)))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await?;
    let mut xml =
        String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n");
    let mut fixed = vec!["/", "/blog", "/work"];
    if app.site().has_gallery {
        fixed.push("/gallery");
    }
    if app.site().has_about() {
        fixed.push("/about");
    }
    for path in fixed {
        xml.push_str(&format!("<url><loc>{base}{path}</loc></url>\n"));
    }
    for (kind, slug, updated) in rows {
        xml.push_str(&format!("<url><loc>{base}/{kind}/{slug}</loc><lastmod>{}</lastmod></url>\n", util::rfc3339(updated)));
    }
    xml.push_str("</urlset>\n");
    Ok(([(header::CONTENT_TYPE, "application/xml; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=600")], xml).into_response())
}

async fn robots(State(app): State<AppState>) -> impl IntoResponse {
    format!("User-agent: *\nDisallow: /admin\n\nSitemap: {}/sitemap.xml\n", app.cfg.base_url)
}
