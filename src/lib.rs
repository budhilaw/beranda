mod admin;
mod apikey;
mod assets;
mod auth;
mod backup;
pub mod config;
mod db;
mod error;
mod highlight;
mod jobs;
mod mail;
mod markdown;
mod mcp;
mod media;
mod models;
mod notify;
mod ops;
mod public;
mod s3;
mod site;
mod stats;
mod subscribe;
mod totp;
mod turnstile;
mod util;
mod view;
mod webauthn;

use axum::{
    Router,
    extract::DefaultBodyLimit,
    http::{HeaderValue, header},
    middleware,
    routing::get,
};
use r2d2_sqlite::rusqlite;
use std::time::Duration;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, RwLock, atomic::AtomicI64},
};
use tower_http::{compression::CompressionLayer, services::ServeDir, set_header::SetResponseHeaderLayer, timeout::RequestBodyTimeoutLayer};

/// How long an upload or form may stall between chunks. Idle time, so a slow but moving
/// video upload is fine.
const BODY_IDLE: Duration = Duration::from_secs(30);

struct App {
    cfg: config::Config,
    db: db::Db,
    assets: assets::Assets,
    limiter: auth::Limiter,
    key_rate: apikey::Rate,
    /// Present until the owner account exists; the setup page needs it.
    setup_token: Mutex<Option<String>>,
    image_gate: tokio::sync::Semaphore,
    last_notice: AtomicI64,
    last_alert: AtomicI64,
    started: i64,
    csp: HeaderValue,
    /// The same policy with Google Analytics let through, for public pages when an id is set.
    csp_analytics: HeaderValue,
    /// True while a backup started from the Settings page is still going.
    backup_busy: std::sync::atomic::AtomicBool,
    stats: stats::Stats,
    /// Passkey challenges handed out and not yet answered: when each expires and the account it was made for.
    challenges: Mutex<std::collections::HashMap<String, (i64, i64)>>,
    site: RwLock<Arc<site::Site>>,
}

type AppState = Arc<App>;

impl App {
    fn site(&self) -> Arc<site::Site> {
        self.site.read().unwrap().clone()
    }

    async fn reload_site(&self) -> Result<(), error::AppError> {
        let fresh = self.db.run(|c| Ok(site::Site::load(c)?)).await?;
        *self.site.write().unwrap() = Arc::new(fresh);
        Ok(())
    }
}

/// Opens the data folder and builds the whole site. The returned token is the one-time
/// setup secret, present only while there is no owner account.
pub async fn build(cfg: config::Config) -> anyhow::Result<(Router, Option<String>)> {
    std::fs::create_dir_all(cfg.media_dir())?;
    let _ = std::fs::remove_dir_all(cfg.tmp_dir());
    std::fs::create_dir_all(cfg.tmp_dir())?;

    let db = db::Db::open(&cfg.data_dir.join("beranda.db"))?;
    let (loaded, has_owner) = db
        .run(|c| {
            render_again(c)?;
            name_author_pages(c)?;
            Ok((site::Site::load(c)?, c.query_row("SELECT EXISTS (SELECT 1 FROM users)", [], |r| r.get::<_, bool>(0))?))
        })
        .await
        .map_err(|e| anyhow::anyhow!("could not read settings: {e:?}"))?;

    let setup_token = (!has_owner).then(util::random_token);

    let media_dir = cfg.media_dir();
    let upload_limit = cfg.max_upload_bytes as usize + 1024 * 1024;
    // Turnstile's script and its challenge frame are the only outside code, and only when it's switched on.
    let outside = if cfg.turnstile.is_some() { " https://challenges.cloudflare.com" } else { "" };
    // Photos served from a bucket are named outright, so they load whatever scheme that address uses.
    let photos =
        cfg.media_bucket().map(|m| m.1.splitn(4, '/').take(3).collect::<Vec<_>>().join("/")).map(|o| format!(" {o}")).unwrap_or_default();
    let policy = |scripts: &str, connect: &str| {
        format!(
            "default-src 'self'; img-src 'self' data: https:{photos}; media-src 'self' https:; style-src 'self'; \
             script-src 'self'{outside}{scripts}; {connect}\
             frame-src https://www.youtube-nocookie.com https://player.vimeo.com{outside}; object-src 'none'; base-uri 'self'; \
             form-action 'self'; frame-ancestors 'none'"
        )
    };
    let csp = policy("", "");
    let csp_analytics = policy(
        " https://www.googletagmanager.com",
        "connect-src 'self' https://*.google-analytics.com https://*.analytics.google.com https://*.googletagmanager.com https://www.google.com; ",
    );
    let app: AppState = Arc::new(App {
        csp: HeaderValue::from_str(&csp)?,
        csp_analytics: HeaderValue::from_str(&csp_analytics)?,
        backup_busy: std::sync::atomic::AtomicBool::new(false),
        stats: stats::Stats::default(),
        challenges: Mutex::default(),
        last_alert: AtomicI64::new(0),
        started: util::now(),
        cfg,
        db,
        assets: assets::Assets::load(),
        limiter: auth::Limiter::default(),
        key_rate: apikey::Rate::default(),
        setup_token: Mutex::new(setup_token.clone()),
        image_gate: tokio::sync::Semaphore::new(1),
        last_notice: AtomicI64::new(0),
        site: RwLock::new(Arc::new(loaded)),
    });

    let pages = Router::new()
        .merge(public::routes().merge(subscribe::routes()).layer(middleware::from_fn_with_state(app.clone(), stats::count)))
        .merge(admin::routes(upload_limit))
        .merge(mcp::routes())
        .merge(ops::routes())
        .route("/assets/{version}/{*name}", get(assets::serve))
        .route("/healthz", get(|| async { "ok" }))
        .fallback(|| async { error::AppError::NotFound })
        .layer(CompressionLayer::new());

    // Uploaded files are served as-is: already compressed, and video needs range requests.
    let forever =
        SetResponseHeaderLayer::overriding(header::CACHE_CONTROL, HeaderValue::from_static("public, max-age=31536000, immutable"));
    let media = match app.cfg.media_bucket().cloned() {
        // Pages keep their /media/ addresses; each one answers with a permanent hop to the bucket.
        Some((_, public)) => Router::new().route(
            "/media/{name}",
            get(move |axum::extract::Path(name): axum::extract::Path<String>| async move {
                use axum::response::IntoResponse;
                if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_')) {
                    return error::AppError::NotFound.into_response();
                }
                axum::response::Redirect::permanent(&format!("{public}/{name}")).into_response()
            }),
        ),
        None => Router::new().nest_service("/media", ServeDir::new(media_dir)),
    }
    .layer(forever);

    let router = pages
        .merge(media)
        .layer(DefaultBodyLimit::max(256 * 1024))
        .layer(RequestBodyTimeoutLayer::new(BODY_IDLE))
        .layer(middleware::from_fn_with_state(app.clone(), auth::same_origin))
        .layer(middleware::from_fn_with_state(app.clone(), view::finish))
        .with_state(app.clone());
    backup::start(app.clone());
    jobs::start(app);
    Ok((router, setup_token))
}

/// Makes a one-hour link that sets a new password, for an owner who can't get one by e-mail.
/// Whoever can run this already controls the server, so it asks for nothing else.
pub fn reset_link(cfg: &config::Config, username: &str) -> anyhow::Result<String> {
    let path = cfg.data_dir.join("beranda.db");
    anyhow::ensure!(path.exists(), "no database at {}", path.display());
    let mut conn = rusqlite::Connection::open(path)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    db::migrate(&mut conn)?;
    let user = models::user_id_by_login(&conn, username)?.ok_or_else(|| anyhow::anyhow!("no account is called {username}"))?;
    let token = auth::new_token(&conn, user, "reset", auth::RESET_SECONDS)?;
    Ok(format!("{}/admin/reset?token={token}", cfg.base_url))
}

/// Gives an account carried over from a single-owner database the address of its author page.
fn name_author_pages(conn: &rusqlite::Connection) -> Result<(), error::AppError> {
    let unnamed: Vec<(i64, String)> = conn
        .prepare("SELECT id, name FROM users WHERE slug = ''")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (id, name) in unnamed {
        let slug = auth::free_user_slug(conn, &name, id)?;
        conn.execute("UPDATE users SET slug = ?1 WHERE id = ?2", rusqlite::params![slug, id])?;
    }
    Ok(())
}

/// Rebuilds every post's stored HTML after an upgrade changed what the renderer produces.
fn render_again(conn: &mut rusqlite::Connection) -> Result<(), error::AppError> {
    let seen: Option<String> =
        rusqlite::OptionalExtension::optional(conn.query_row("SELECT value FROM settings WHERE key = 'render_version'", [], |r| r.get(0)))?;
    if seen.as_deref() == Some(markdown::VERSION) {
        return Ok(());
    }
    let tx = conn.transaction()?;
    let posts: Vec<(i64, String)> =
        tx.prepare("SELECT id, body_md FROM posts")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    for (id, body) in posts {
        let html = markdown::render(&body, &|file| models::image_info(&tx, file));
        tx.execute("UPDATE posts SET body_html = ?1 WHERE id = ?2", rusqlite::params![html, id])?;
    }
    site::set(&tx, "render_version", markdown::VERSION)?;
    Ok(tx.commit()?)
}

/// One 512-byte tar header for a regular file.
fn tar_header(name: &str, size: u64, mtime: i64) -> anyhow::Result<[u8; 512]> {
    anyhow::ensure!(name.len() <= 100, "file name too long for the archive: {name}");
    let mut h = [0u8; 512];
    h[..name.len()].copy_from_slice(name.as_bytes());
    h[100..108].copy_from_slice(b"0000600\0");
    h[108..116].copy_from_slice(b"0000000\0");
    h[116..124].copy_from_slice(b"0000000\0");
    h[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
    h[136..148].copy_from_slice(format!("{mtime:011o}\0").as_bytes());
    h[148..156].fill(b' ');
    h[156] = b'0';
    h[257..265].copy_from_slice(b"ustar\x0000");
    let sum: u32 = h.iter().map(|b| *b as u32).sum();
    h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    Ok(h)
}

/// Writes one tar file holding a consistent copy of the database and, with `with_media`,
/// every media file. Returns the name of the folder inside the archive.
pub fn archive(cfg: &config::Config, out: &Path, with_media: bool) -> anyhow::Result<String> {
    use std::io::Write;
    let now = util::now();
    let folder = format!("beranda-{}", util::stamp(now));
    let copy = out.with_extension("db");
    let _ = std::fs::remove_file(&copy);
    let conn = rusqlite::Connection::open_with_flags(cfg.data_dir.join("beranda.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(Duration::from_secs(10))?;
    conn.execute("VACUUM INTO ?1", [copy.to_string_lossy()])?;

    let mut files = vec![(format!("{folder}/beranda.db"), copy.clone())];
    if with_media {
        let mut media: Vec<_> = std::fs::read_dir(cfg.media_dir())?.filter_map(|e| e.ok()).filter(|e| e.path().is_file()).collect();
        media.sort_by_key(|e| e.file_name());
        files.extend(media.iter().map(|e| (format!("{folder}/media/{}", e.file_name().to_string_lossy()), e.path())));
    }
    let mut tar = std::io::BufWriter::new(std::fs::File::create(out)?);
    let written = (|| {
        for (name, path) in &files {
            let size = std::fs::metadata(path)?.len();
            tar.write_all(&tar_header(name, size, now)?)?;
            let copied = std::io::copy(&mut std::io::Read::take(std::fs::File::open(path)?, size), &mut tar)?;
            anyhow::ensure!(copied == size, "{name} changed while it was being copied");
            tar.write_all(&[0u8; 512][..(512 - (size % 512) as usize) % 512])?;
        }
        tar.write_all(&[0u8; 1024])?;
        Ok(tar.flush()?)
    })();
    let _ = std::fs::remove_file(&copy);
    written.map(|()| folder)
}

/// Moves every file in the media folder to the photo bucket, removing each local copy once it is up.
/// Safe to run again after a failure: what already moved is no longer on the disk.
pub fn migrate_media(cfg: &config::Config) -> anyhow::Result<usize> {
    let s3 = cfg.s3().ok_or_else(|| anyhow::anyhow!("set BERANDA_S3_ENDPOINT and its keys first"))?;
    let (bucket, _) = cfg.media_bucket().ok_or_else(|| anyhow::anyhow!("set BERANDA_MEDIA_BUCKET and BERANDA_MEDIA_URL first"))?;
    let mut moved = 0;
    for entry in std::fs::read_dir(cfg.media_dir())? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).filter(|_| path.is_file()) else { continue };
        s3.put(bucket, name, &std::fs::read(&path)?, media::mime_for(name), true).map_err(|why| anyhow::anyhow!("{name}: {why}"))?;
        std::fs::remove_file(&path)?;
        moved += 1;
    }
    Ok(moved)
}

/// Copies the database and every media file into a new dated folder under `dest`, and returns it.
/// SQLite takes the database copy, so it is consistent while the site runs. `keep` above zero trims to the newest that many.
pub fn backup(cfg: &config::Config, dest: &Path, keep: usize) -> anyhow::Result<PathBuf> {
    let source = cfg.data_dir.join("beranda.db");
    anyhow::ensure!(source.exists(), "no database at {}", source.display());
    let folder = dest.join(format!("beranda-{}", util::stamp(util::now())));
    std::fs::create_dir_all(folder.join("media"))?;

    let conn = rusqlite::Connection::open_with_flags(&source, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.busy_timeout(std::time::Duration::from_secs(10))?;
    conn.execute("VACUUM INTO ?1", [folder.join("beranda.db").to_string_lossy()])?;

    for entry in std::fs::read_dir(cfg.media_dir())? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            std::fs::copy(entry.path(), folder.join("media").join(entry.file_name()))?;
        }
    }

    if keep > 0 {
        let mut old: Vec<PathBuf> = std::fs::read_dir(dest)?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_dir() && p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("beranda-")))
            .collect();
        old.sort();
        for stale in old.iter().rev().skip(keep) {
            std::fs::remove_dir_all(stale)?;
        }
    }
    Ok(folder)
}
