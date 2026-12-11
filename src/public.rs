use crate::{
    AppState,
    auth::{ClientIp, MaybeAdmin},
    error::AppError,
    models::{self, Author, Comment, GalleryItem, Hit, Media, Post},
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
        .route("/author/{slug}", get(author))
        .route("/llms.txt", get(llms))
        .route("/llms-full.txt", get(llms_full))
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
    let (offset, lang) = (app.site().utc_offset, app.site().lang.clone());
    let (posts, work, photos, counts) = app
        .db
        .run(move |c| {
            let counts = Counts {
                posts: models::published_count(c, "blog", &lang)?,
                work: models::published_count(c, "work", &lang)?,
                photos: models::gallery_count(c)?,
            };
            let (posts, work) = (models::published(c, "blog", &lang, 5, 0, offset)?, models::published(c, "work", &lang, 4, 0, offset)?);
            Ok((posts, work, models::gallery(c, 8)?, counts))
        })
        .await?;
    let site = app.site();
    let c = Chrome::new(&app, "home", "", "/");
    let mut person = c.publisher();
    if !site.intro.is_empty() {
        person["description"] = site.intro.clone().into();
    }
    if let Some(m) = &site.portrait {
        person["image"] = c.absolute(&m.url()).into();
    }
    let same: Vec<&str> = site.links.iter().map(|l| l.url.as_str()).filter(|u| u.starts_with("http")).collect();
    if !same.is_empty() {
        person["sameAs"] = same.into();
    }
    let website = serde_json::json!({
        "@context": "https://schema.org",
        "@type": "WebSite",
        "name": site.name,
        "url": c.absolute("/"),
        "description": site.description,
        "inLanguage": site.lang,
        "publisher": person,
        "potentialAction": {
            "@type": "SearchAction",
            "target": { "@type": "EntryPoint", "urlTemplate": format!("{}/search?q={{search_term_string}}", app.cfg.base_url) },
            "query-input": "required name=search_term_string",
        },
    });
    view::page(HomePage { c: c.with_data(website), posts, work, photos, counts })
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
    let (offset, lang) = (app.site().utc_offset, app.site().lang.clone());
    let page = q.page.unwrap_or(1).max(1);
    let (posts, total) = app
        .db
        .run(move |c| {
            let posts = models::published(c, "blog", &lang, PER_PAGE, (page - 1) * PER_PAGE, offset)?;
            Ok((posts, models::published_count(c, "blog", &lang)?))
        })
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
    let at = |n: i64| if n <= 1 { "/blog".to_string() } else { format!("/blog?page={n}") };
    let mut c =
        Chrome::new(&app, "blog", "Blog", &at(page)).describe(&format!("Posts by {}.", app.site().name)).with_trail(&[("Blog", "/blog")]);
    c.prev = (page > 1).then(|| c.absolute(&at(page - 1)));
    c.next = (page < pages).then(|| c.absolute(&at(page + 1)));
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
    more: More,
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

/// What a post page offers to read next.
struct More {
    posts: Vec<Post>,
    /// False when nothing shares a tag and the newest posts stand in.
    by_tag: bool,
}

async fn load_post(
    app: &AppState,
    kind: &'static str,
    slug: String,
    viewer: Option<crate::auth::User>,
) -> Result<(Post, Vec<Media>, Vec<Comment>, bool, More), AppError> {
    let (offset, lang) = (app.site().utc_offset, app.site().lang.clone());
    app.db
        .run(move |c| {
            let post = models::post_by_slug(c, kind, &slug, offset)?.ok_or(AppError::NotFound)?;
            let live = post.is_published() && post.published_at.is_some_and(|t| t <= util::now());
            // A draft shows only to the owner and to the author who wrote it.
            if !live && !viewer.is_some_and(|v| v.owner || v.id == post.author_id) {
                return Err(AppError::NotFound);
            }
            let media = models::post_media(c, post.id)?;
            let comments = if kind == "blog" { models::approved_comments(c, post.id, offset)? } else { Vec::new() };
            let (posts, by_tag) = if live { models::related(c, &post, &lang, offset)? } else { (Vec::new(), false) };
            Ok((post, media, comments, !live, More { posts, by_tag }))
        })
        .await
}

fn form_signature(app: &AppState, post_id: i64, ts: i64) -> String {
    let site = app.site();
    util::sha256_hex(&[site.secret.as_bytes(), post_id.to_string().as_bytes(), ts.to_string().as_bytes()])[..32].to_string()
}

#[derive(Debug, PartialEq)]
enum FormAge {
    Fresh,
    Stale,
    Suspect,
}

/// A form sent within three seconds of loading, or one we didn't sign, is a script's.
/// One we did sign that is more than a day old is a person who left the tab open.
fn form_age(ours: bool, age: i64) -> FormAge {
    match age {
        _ if !ours => FormAge::Suspect,
        3..86_400 => FormAge::Fresh,
        86_400.. => FormAge::Stale,
        _ => FormAge::Suspect,
    }
}

fn post_page(
    app: &AppState,
    p: Post,
    (media, comments, more): (Vec<Media>, Vec<Comment>, More),
    mut form: CommentForm,
    sent: bool,
    draft: bool,
) -> PostPage {
    form.ts = util::now();
    form.sig = form_signature(app, p.id, form.ts);
    let accepting = app.site().comments_enabled && p.comments_open && !draft;
    let c = article_chrome(app, "blog", &p, comments.len(), draft);
    PostPage { c, p, media, comments, more, form, accepting, sent, draft, turnstile: turnstile::site_key(app) }
}

async fn blog_post(
    State(app): State<AppState>,
    Path(slug): Path<String>,
    Query(q): Query<PostQuery>,
    MaybeAdmin(owner): MaybeAdmin,
) -> Result<Response, AppError> {
    if let Some(slug) = slug.strip_suffix(".md") {
        return as_markdown(&app, "blog", slug.to_string()).await;
    }
    let (p, media, comments, draft, more) = load_post(&app, "blog", slug, owner).await?;
    view::page(post_page(&app, p, (media, comments, more), CommentForm::default(), q.sent.is_some(), draft))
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
    let (p, media, comments, draft, more) = load_post(&app, "blog", slug, None).await?;
    let site = app.site();
    if !site.comments_enabled || !p.comments_open || draft {
        return Err(AppError::BadRequest("Comments are closed on this post.".into()));
    }
    let done = Redirect::to(&format!("{}?sent=1#comments", p.url())).into_response();

    let age = util::now() - input.ts;
    let genuine = util::ct_eq(&input.sig, &form_signature(&app, p.id, input.ts));
    match form_age(input.website.is_empty() && genuine, age) {
        // Looks automated. Answer as if it worked so the script learns nothing.
        FormAge::Suspect => return Ok(done),
        // A reader who left the tab open overnight gets their words back with a fresh form.
        FormAge::Stale => {
            let form = CommentForm {
                name: input.name.trim().to_string(),
                email: input.email.trim().to_string(),
                body: input.body.trim().replace("\r\n", "\n"),
                check_error: Some("This page had been open for over a day, so the comment wasn't sent. It's still here: send it again."),
                ..Default::default()
            };
            return view::page_with_status(
                StatusCode::UNPROCESSABLE_ENTITY,
                post_page(&app, p, (media, comments, more), form, false, false),
            );
        }
        FormAge::Fresh => {}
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
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, post_page(&app, p, (media, comments, more), form, false, false));
    }
    if !turnstile::passed(&app, &input.check).await {
        form.check_error = Some("The check above the button didn't finish. Wait for its tick, then send again.");
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, post_page(&app, p, (media, comments, more), form, false, false));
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
    let (offset, lang) = (app.site().utc_offset, app.site().lang.clone());
    let items = app.db.run(move |c| Ok(models::published(c, "work", &lang, 200, 0, offset)?)).await?;
    let c =
        Chrome::new(&app, "work", "Work", "/work").describe(&format!("Projects by {}.", app.site().name)).with_trail(&[("Work", "/work")]);
    view::page(WorkIndex { c, items })
}

#[derive(Template)]
#[template(path = "work.html")]
struct WorkPage {
    c: Chrome,
    p: Post,
    media: Vec<Media>,
    more: More,
    draft: bool,
}

async fn work_post(State(app): State<AppState>, Path(slug): Path<String>, MaybeAdmin(owner): MaybeAdmin) -> Result<Response, AppError> {
    if let Some(slug) = slug.strip_suffix(".md") {
        return as_markdown(&app, "work", slug.to_string()).await;
    }
    let (p, media, _, draft, more) = load_post(&app, "work", slug, owner).await?;
    let c = article_chrome(&app, "work", &p, 0, draft);
    view::page(WorkPage { c, p, media, more, draft })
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
    let c = Chrome::new(&app, "gallery", "Gallery", "/gallery")
        .describe(&format!("Photos by {}.", app.site().name))
        .with_trail(&[("Gallery", "/gallery")]);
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
    let site = app.site();
    let mut c = Chrome::new(&app, "about", "About", "/about").with_trail(&[("About", "/about")]);
    c.og_type = "profile";
    let page = serde_json::json!({
        "@context": "https://schema.org",
        "@type": "AboutPage",
        "url": c.absolute("/about"),
        "name": format!("About {}", site.name),
        "mainEntity": c.publisher(),
    });
    view::page(AboutPage { c: c.with_data(page) })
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
    let c =
        Chrome::new(&app, "", "Search", "").describe(&format!("Search posts and projects by {}.", app.site().name)).hidden_from_search();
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
    let path = format!("/tag/{slug}");
    let c =
        Chrome::new(&app, "", &name, &path).describe(&format!("Everything tagged {name}.")).with_trail(&[(name.as_str(), path.as_str())]);
    view::page(TagPage { c, name, posts })
}

#[derive(Template)]
#[template(path = "author.html")]
struct AuthorPage {
    c: Chrome,
    a: Author,
    posts: Vec<Post>,
}

async fn author(State(app): State<AppState>, Path(slug): Path<String>) -> Result<Response, AppError> {
    let offset = app.site().utc_offset;
    let (a, posts) = app
        .db
        .run(move |c| {
            // An invited author who never signed in has no page yet.
            let a = models::author_by_slug(c, &slug)?.filter(|a| a.joined).ok_or(AppError::NotFound)?;
            let posts = models::published_by(c, a.id, offset)?;
            Ok((a, posts))
        })
        .await?;
    let about = a.bio_paragraphs().first().map_or_else(|| format!("Posts by {}.", a.name), |line| line.to_string());
    let mut c = Chrome::new(&app, "", &a.name, &a.url())
        .describe(&about)
        .with_image(a.avatar.as_ref().map(Media::url))
        .with_trail(&[(a.name.as_str(), a.url().as_str())]);
    c.og_type = "profile";
    let mut person = serde_json::json!({ "@type": "Person", "name": a.name, "url": c.absolute(&a.url()) });
    if !a.bio.is_empty() {
        person["description"] = a.bio.clone().into();
    }
    if let Some(m) = &a.avatar {
        person["image"] = c.absolute(&m.url()).into();
    }
    let page = serde_json::json!({
        "@context": "https://schema.org",
        "@type": "ProfilePage",
        "url": c.absolute(&a.url()),
        "mainEntity": person,
    });
    view::page(AuthorPage { c: c.with_data(page), a, posts })
}

/// Page metadata for a post: preview tags, article times, the byline and structured data.
fn article_chrome(app: &AppState, kind: &'static str, p: &Post, comments: usize, draft: bool) -> Chrome {
    let site = app.site();
    let (section, index) = if kind == "work" { ("Work", "/work") } else { ("Blog", "/blog") };
    let mut c = Chrome::new(app, kind, &p.title, &p.url())
        .describe(&p.summary)
        .with_image(p.thumb.as_ref().map(Media::url))
        .with_trail(&[(section, index), (p.title.as_str(), p.url().as_str())]);
    if draft {
        return c.hidden_from_search();
    }
    c.og_type = "article";
    c.times = Some((p.date_iso.clone(), p.updated_iso()));
    c.tags = p.tags.iter().map(|t| t.name.clone()).collect();
    c.markdown = Some(format!("{}.md", p.url()));
    let lang = p.language(&site.lang);
    if let Some(twin) = p.live_twin() {
        let (here, there) = (c.absolute(&p.url()), c.absolute(&twin.url()));
        // Whichever version is in the site's own language is the one for readers of neither.
        let fallback = if twin.lang == models::lang_code(&site.lang) { there.clone() } else { here.clone() };
        c.alternates = vec![(lang.clone(), here), (twin.lang.clone(), there), ("x-default".into(), fallback)];
    }
    c.lang = lang.clone();
    let author = if p.author_slug.is_empty() {
        c.publisher()
    } else {
        c.author = Some((p.author_name.clone(), c.absolute(&p.author_url())));
        serde_json::json!({ "@type": "Person", "name": p.author_name, "url": c.absolute(&p.author_url()) })
    };
    let mut data = serde_json::json!({
        "@context": "https://schema.org",
        "@type": if kind == "work" { "CreativeWork" } else { "BlogPosting" },
        "headline": p.title,
        "url": c.absolute(&p.url()),
        "mainEntityOfPage": c.absolute(&p.url()),
        "datePublished": p.date_iso,
        "dateModified": p.updated_iso(),
        "inLanguage": lang,
        "author": author,
        "publisher": c.publisher(),
    });
    if !p.summary.is_empty() {
        data["description"] = p.summary.clone().into();
    }
    if let Some(image) = &c.image {
        data["image"] = image.clone().into();
    }
    if !c.tags.is_empty() {
        data["keywords"] = c.tags.join(", ").into();
    }
    if kind == "blog" {
        data["wordCount"] = p.body_md.split_whitespace().count().into();
        data["commentCount"] = comments.into();
    }
    c.with_data(data)
}

fn markdown_reply(body: String, canonical: Option<String>) -> Response {
    let mut res =
        ([(header::CONTENT_TYPE, "text/markdown; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=600")], body).into_response();
    // The HTML page is the one to index; this copy is for tools that read plain text.
    res.headers_mut().insert("x-robots-tag", axum::http::HeaderValue::from_static("noindex"));
    if let Some(link) = canonical.and_then(|url| axum::http::HeaderValue::from_str(&format!("<{url}>; rel=\"canonical\"")).ok()) {
        res.headers_mut().insert(header::LINK, link);
    }
    res
}

fn post_markdown(base: &str, p: &Post) -> String {
    let mut out = format!("# {}\n\n", p.title);
    if !p.summary.is_empty() {
        out.push_str(&format!("> {}\n\n", p.summary));
    }
    let by = if p.author_name.is_empty() { String::new() } else { format!("By {} · ", p.author_name) };
    out.push_str(&format!("{by}{} · {base}{}\n\n", p.date, p.url()));
    // Media addresses are written out in full so the text stands on its own.
    out.push_str(&p.body_md.replace("](/media/", &format!("]({base}/media/")));
    out.push('\n');
    out
}

/// A published post as its Markdown source, at the post's address with `.md` on the end.
async fn as_markdown(app: &AppState, kind: &'static str, slug: String) -> Result<Response, AppError> {
    let (p, ..) = load_post(app, kind, slug, None).await?;
    let base = &app.cfg.base_url;
    Ok(markdown_reply(post_markdown(base, &p), Some(format!("{base}{}", p.url()))))
}

/// A short map of the site for language models, in the llms.txt layout.
async fn llms(State(app): State<AppState>) -> Result<Response, AppError> {
    let (site, base, offset) = (app.site(), app.cfg.base_url.clone(), app.site().utc_offset);
    let lang = site.lang.clone();
    let (posts, work) = app
        .db
        .run(move |c| Ok((models::published(c, "blog", &lang, 100, 0, offset)?, models::published(c, "work", &lang, 100, 0, offset)?)))
        .await?;
    let mut out = format!("# {}\n\n", site.name);
    let about = if site.description.is_empty() { &site.intro } else { &site.description };
    if !about.is_empty() {
        out.push_str(&format!("> {about}\n\n"));
    }
    let list = |title: &str, items: &[Post]| {
        let mut part = String::new();
        if !items.is_empty() {
            part.push_str(&format!("## {title}\n\n"));
            for p in items {
                let note = if p.summary.is_empty() { String::new() } else { format!(": {}", p.summary) };
                part.push_str(&format!("- [{}]({base}{}.md){note}\n", p.title, p.url()));
            }
            part.push('\n');
        }
        part
    };
    out.push_str(&list("Blog", &posts));
    out.push_str(&list("Work", &work));
    out.push_str("## Optional\n\n");
    if site.has_about() {
        out.push_str(&format!("- [About]({base}/about)\n"));
    }
    out.push_str(&format!("- [Every post in one file]({base}/llms-full.txt)\n- [RSS feed]({base}/feed.xml)\n"));
    Ok(markdown_reply(out, None))
}

/// Every published post in one Markdown file, newest first, cut off near half a megabyte.
async fn llms_full(State(app): State<AppState>) -> Result<Response, AppError> {
    let (site, base, offset) = (app.site(), app.cfg.base_url.clone(), app.site().utc_offset);
    let lang = site.lang.clone();
    let posts = app
        .db
        .run(move |c| {
            let mut full = Vec::new();
            for kind in ["blog", "work"] {
                for p in models::published(c, kind, &lang, 100, 0, offset)? {
                    full.extend(models::post_by_id(c, p.id, offset)?);
                }
            }
            Ok(full)
        })
        .await?;
    let mut out = format!("# {}\n\n", site.name);
    for p in &posts {
        if out.len() > 500_000 {
            out.push_str(&format!("The rest is listed at {base}/llms.txt\n"));
            break;
        }
        out.push_str(&post_markdown(&base, p));
        out.push_str("\n---\n\n");
    }
    Ok(markdown_reply(out, None))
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
    let lang = models::lang_code(&site.lang);
    let rows = app
        .db
        .run(move |c| {
            let mut stmt = c.prepare_cached(&format!(
                "SELECT p.slug, p.title, p.summary, p.body_html, p.published_at, coalesce(u.name, '') FROM posts p \
                 LEFT JOIN users u ON u.id = p.author_id \
                 WHERE p.kind = 'blog' AND p.status = 'published' AND p.published_at <= ?1 AND NOT {} \
                 ORDER BY p.published_at DESC LIMIT 20",
                models::SECOND_HALF
            ))?;
            let rows = stmt.query_map(params![util::now(), lang], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, String>(5)?,
                ))
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await?;

    let esc = util::xml_escape;
    let mut xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<rss version=\"2.0\" xmlns:content=\"http://purl.org/rss/1.0/modules/content/\" \
         xmlns:dc=\"http://purl.org/dc/elements/1.1/\" xmlns:atom=\"http://www.w3.org/2005/Atom\">\n<channel>\n\
         <title>{}</title>\n<link>{base}/blog</link>\n<atom:link href=\"{base}/feed.xml\" rel=\"self\" type=\"application/rss+xml\"/>\n\
         <description>{}</description>\n<language>{}</language>\n",
        esc(&site.name),
        esc(&site.description),
        esc(&site.lang)
    );
    for (slug, title, summary, html, ts, by) in rows {
        let by = if by.is_empty() { site.name.clone() } else { by };
        // Relative media links mean nothing inside a feed reader.
        let html = html.replace("=\"/media/", &format!("=\"{base}/media/")).replace("]]>", "]]&gt;");
        xml.push_str(&format!(
            "<item>\n<title>{}</title>\n<link>{base}/blog/{slug}</link>\n<guid>{base}/blog/{slug}</guid>\n<pubDate>{}</pubDate>\n\
             <dc:creator>{}</dc:creator>\n<description>{}</description>\n<content:encoded><![CDATA[{html}]]></content:encoded>\n</item>\n",
            esc(&title),
            util::rfc822(ts),
            esc(&by),
            esc(&summary),
        ));
    }
    xml.push_str("</channel>\n</rss>\n");
    Ok(([(header::CONTENT_TYPE, "application/rss+xml; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=600")], xml)
        .into_response())
}

async fn sitemap(State(app): State<AppState>) -> Result<Response, AppError> {
    let base = app.cfg.base_url.clone();
    let bylines = app.site().bylines;
    let site_lang = models::lang_code(&app.site().lang);
    let rows = app
        .db
        .run(move |c| {
            // Each row carries the other language's version, when that one is live too.
            let mut stmt = c.prepare_cached(
                "SELECT p.kind, p.slug, p.updated_at, CASE p.lang WHEN '' THEN ?2 ELSE p.lang END, t.slug, CASE t.lang WHEN '' THEN ?2 ELSE t.lang END \
                 FROM posts p LEFT JOIN posts t ON t.id = p.twin_id AND t.status = 'published' AND t.published_at <= ?1 \
                 WHERE p.status = 'published' AND p.published_at <= ?1 ORDER BY p.published_at DESC",
            )?;
            let rows = stmt.query_map(params![util::now(), site_lang], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, String>(3)?, r.get::<_, Option<String>>(4)?, r.get::<_, Option<String>>(5)?))
            })?;
            let posts = rows.collect::<Result<Vec<_>, _>>()?;
            let mut extra: Vec<String> = c
                .prepare_cached(
                    "SELECT DISTINCT '/tag/' || t.slug FROM post_tags t JOIN posts p ON p.id = t.post_id \
                     WHERE p.status = 'published' AND p.published_at <= ?1 ORDER BY 1",
                )?
                .query_map([util::now()], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            extra.extend(models::authors(c)?.iter().filter(|a| a.joined && (a.posts > 0 || bylines)).map(Author::url));
            Ok((posts, extra))
        })
        .await?;
    let (rows, extra) = rows;
    let mut xml = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\" xmlns:xhtml=\"http://www.w3.org/1999/xhtml\">\n",
    );
    let mut fixed = vec!["/", "/blog", "/work"];
    if app.site().has_gallery {
        fixed.push("/gallery");
    }
    if app.site().has_about() {
        fixed.push("/about");
    }
    for path in fixed.into_iter().map(str::to_string).chain(extra) {
        xml.push_str(&format!("<url><loc>{base}{}</loc></url>\n", util::xml_escape(&path)));
    }
    for (kind, slug, updated, lang, twin_slug, twin_lang) in rows {
        let mut links = String::new();
        if let (Some(twin_slug), Some(twin_lang)) = (twin_slug, twin_lang) {
            for (lang, slug) in [(&lang, &slug), (&twin_lang, &twin_slug)] {
                links.push_str(&format!("<xhtml:link rel=\"alternate\" hreflang=\"{lang}\" href=\"{base}/{kind}/{slug}\"/>"));
            }
        }
        xml.push_str(&format!("<url><loc>{base}/{kind}/{slug}</loc><lastmod>{}</lastmod>{links}</url>\n", util::rfc3339(updated)));
    }
    xml.push_str("</urlset>\n");
    Ok(([(header::CONTENT_TYPE, "application/xml; charset=utf-8"), (header::CACHE_CONTROL, "public, max-age=600")], xml).into_response())
}

async fn robots(State(app): State<AppState>) -> impl IntoResponse {
    // Every crawler is welcome, AI ones included; /llms.txt is the short map made for them.
    format!("User-agent: *\nDisallow: /admin\nDisallow: /mcp\nDisallow: /search\n\nSitemap: {}/sitemap.xml\n", app.cfg.base_url)
}

#[cfg(test)]
mod tests {
    use super::{FormAge, form_age};

    #[test]
    fn an_old_form_is_stale_and_a_hasty_or_forged_one_is_suspect() {
        assert_eq!(form_age(true, 3), FormAge::Fresh);
        assert_eq!(form_age(true, 86_399), FormAge::Fresh);
        assert_eq!(form_age(true, 86_400), FormAge::Stale);
        assert_eq!(form_age(true, 0), FormAge::Suspect);
        assert_eq!(form_age(true, -5), FormAge::Suspect);
        assert_eq!(form_age(false, 86_400), FormAge::Suspect);
        assert_eq!(form_age(false, 60), FormAge::Suspect);
    }
}
