//! New posts by e-mail: readers ask, confirm from their inbox, and can leave from any message.

use crate::{
    AppState,
    auth::{self, Actor, ClientIp},
    error::AppError,
    mail, models, util,
    view::{self, Chrome},
};
use askama::Template;
use axum::{
    Form, Router,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use r2d2_sqlite::rusqlite::{Connection, OptionalExtension, params};
use serde::Deserialize;

/// Sign-ups from one address, and how long the count lasts.
const ASKS: u32 = 5;
const ASK_WINDOW: i64 = 900;
/// A second confirmation e-mail to the same address waits this long.
const ASK_AGAIN: i64 = 3600;
/// Addresses that may sit unconfirmed at once.
const WAITING_MAX: i64 = 2000;
/// An unconfirmed address is dropped after a week.
const WAITING_SECONDS: i64 = 7 * 86_400;
/// A post is announced this long after it goes live, which leaves time to fix a typo or take it back.
pub const GRACE: i64 = 600;
/// A post that went live longer ago than this is never announced: it was imported or backdated.
const STALE: i64 = 2 * 86_400;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/subscribe", get(form).post(ask))
        .route("/subscribe/confirm", get(confirm))
        .route("/unsubscribe", get(leave_form).post(leave))
}

/// True when readers can sign up: the owner switched it on and there is a mail server.
pub fn open(app: &AppState) -> bool {
    app.site().subscribe_on && mail::ready(app)
}

/// The hidden fields that tell a person's form from a script's.
pub struct Stamp {
    pub ts: i64,
    pub sig: String,
}

fn signature(app: &AppState, ts: i64) -> String {
    util::sha256_hex(&[app.site().secret.as_bytes(), b"subscribe", ts.to_string().as_bytes()])[..32].to_string()
}

pub fn stamp(app: &AppState) -> Option<Stamp> {
    let ts = util::now();
    open(app).then(|| Stamp { ts, sig: signature(app, ts) })
}

/// What proves a link came from an e-mail this site sent to that address.
fn token(secret: &str, id: i64, email: &str) -> String {
    util::sha256_hex(&[secret.as_bytes(), b"subscriber", id.to_string().as_bytes(), b".", email.to_ascii_lowercase().as_bytes()])[..40]
        .to_string()
}

fn email_ok(email: &str) -> bool {
    let Some((name, host)) = email.split_once('@') else { return false };
    email.len() <= 120
        && !name.is_empty()
        && host.contains('.')
        && !host.starts_with('.')
        && !host.ends_with('.')
        && email.chars().all(|c| !c.is_whitespace() && !c.is_control() && !matches!(c, '<' | '>' | ',' | ';' | '"'))
        && !host.contains('@')
}

enum State_ {
    Form,
    /// The answer after the form, the same whatever the address was.
    Sent,
    Confirmed,
    /// Asks before removing, so a mail scanner that opens every link removes nobody.
    Leaving {
        id: i64,
        t: String,
    },
    Left,
    BadLink,
}

#[derive(Template)]
#[template(path = "subscribe.html")]
struct SubscribePage {
    c: Chrome,
    state: State_,
    email: String,
    error: Option<&'static str>,
}

fn page(app: &AppState, state: State_, email: String, error: Option<&'static str>) -> SubscribePage {
    let path = if matches!(state, State_::Form) && error.is_none() { "/subscribe" } else { "" };
    let mut c = Chrome::new(app, "", "Subscribe", path).describe(&format!("Get new posts from {} by e-mail.", app.site().name));
    if path.is_empty() {
        c = c.hidden_from_search();
    }
    SubscribePage { c, state, email, error }
}

#[derive(Deserialize)]
struct FormQuery {
    sent: Option<String>,
}

async fn form(State(app): State<AppState>, Query(q): Query<FormQuery>) -> Result<Response, AppError> {
    if !open(&app) {
        return Err(AppError::NotFound);
    }
    let state = if q.sent.is_some() { State_::Sent } else { State_::Form };
    view::page(page(&app, state, String::new(), None))
}

#[derive(Deserialize)]
struct AskInput {
    email: String,
    /// Hidden from people; bots fill it in.
    #[serde(default)]
    website: String,
    ts: i64,
    sig: String,
}

async fn ask(State(app): State<AppState>, ClientIp(ip): ClientIp, Form(input): Form<AskInput>) -> Result<Response, AppError> {
    if !open(&app) {
        return Err(AppError::NotFound);
    }
    let done = Redirect::to("/subscribe?sent=1").into_response();
    let age = util::now() - input.ts;
    let genuine = util::ct_eq(&input.sig, &signature(&app, input.ts));
    if !input.website.is_empty() || !genuine || !(2..86_400).contains(&age) {
        // Looks automated. Answer as if it worked so the script learns nothing.
        return Ok(done);
    }
    if app.limiter.blocked("subscribe", ip, ASKS, ASK_WINDOW) {
        auth::log_event("subscribe_limited", ip, "");
        return Err(AppError::TooMany);
    }
    let email = input.email.trim().to_string();
    if !email_ok(&email) {
        let error = "That doesn't look like an e-mail address. Check it and try again.";
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page(&app, State_::Form, email, Some(error)));
    }
    app.limiter.record("subscribe", ip, ASK_WINDOW);

    let address = email.clone();
    // The id to confirm, when a message should go out. Someone already subscribed, or asked a moment ago, gets none.
    let to_confirm: Option<i64> = app
        .db
        .run(move |c| {
            let now = util::now();
            c.execute("DELETE FROM subscribers WHERE confirmed_at = 0 AND created_at < ?1", [now - WAITING_SECONDS])?;
            let known: Option<(i64, i64, i64)> = c
                .query_row("SELECT id, confirmed_at, asked_at FROM subscribers WHERE email = ?1", [&address], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                })
                .optional()?;
            match known {
                Some((_, confirmed, asked)) if confirmed > 0 || now - asked < ASK_AGAIN => Ok(None),
                Some((id, ..)) => {
                    c.execute("UPDATE subscribers SET asked_at = ?2 WHERE id = ?1", params![id, now])?;
                    Ok(Some(id))
                }
                None => {
                    let waiting: i64 = c.query_row("SELECT count(*) FROM subscribers WHERE confirmed_at = 0", [], |r| r.get(0))?;
                    if waiting >= WAITING_MAX {
                        return Err(AppError::TooMany);
                    }
                    c.execute("INSERT INTO subscribers (email, created_at, asked_at) VALUES (?1, ?2, ?2)", params![address, now])?;
                    Ok(Some(c.last_insert_rowid()))
                }
            }
        })
        .await?;
    if let Some(id) = to_confirm {
        let site = app.site();
        let link = format!("{}/subscribe/confirm?id={id}&t={}", app.cfg.base_url, token(&site.secret, id, &email));
        let body = format!(
            "Someone asked to get new posts from {} ({}) at this address.\n\n\
             Open this link to confirm it was you:\n{link}\n\n\
             If it wasn't, ignore this e-mail. Nothing more will be sent, and the address is forgotten in a week.\n",
            site.name, app.cfg.base_url
        );
        mail::post(&app, email, format!("Confirm your subscription to {}", site.name), body);
    }
    Ok(done)
}

#[derive(Deserialize)]
struct LinkQuery {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    t: String,
}

/// The address a link names, when its token is the one this site made for it.
fn holder(conn: &Connection, secret: &str, id: i64, given: &str) -> Result<Option<String>, AppError> {
    let email: Option<String> = conn.query_row("SELECT email FROM subscribers WHERE id = ?1", [id], |r| r.get(0)).optional()?;
    Ok(email.filter(|email| util::ct_eq(given, &token(secret, id, email))))
}

async fn confirm(State(app): State<AppState>, Query(q): Query<LinkQuery>) -> Result<Response, AppError> {
    let secret = app.site().secret.clone();
    let found = app
        .db
        .run(move |c| {
            let found = holder(c, &secret, q.id, &q.t)?.is_some();
            if found {
                c.execute("UPDATE subscribers SET confirmed_at = ?2 WHERE id = ?1 AND confirmed_at = 0", params![q.id, util::now()])?;
            }
            Ok(found)
        })
        .await?;
    if found {
        view::page(page(&app, State_::Confirmed, String::new(), None))
    } else {
        view::page_with_status(StatusCode::NOT_FOUND, page(&app, State_::BadLink, String::new(), None))
    }
}

async fn leave_form(State(app): State<AppState>, Query(q): Query<LinkQuery>) -> Result<Response, AppError> {
    let secret = app.site().secret.clone();
    let (id, t) = (q.id, q.t.clone());
    let email = app.db.run(move |c| holder(c, &secret, id, &t)).await?;
    match email {
        Some(email) => view::page(page(&app, State_::Leaving { id: q.id, t: q.t }, email, None)),
        // Already gone counts as done: the link did what it was for.
        None => view::page(page(&app, State_::Left, String::new(), None)),
    }
}

/// Removes an address. Mail programs post here straight from their own "unsubscribe" button,
/// with the link's id and token in the address; the page's own button sends them as fields.
async fn leave(State(app): State<AppState>, Query(q): Query<LinkQuery>, Form(input): Form<LinkQuery>) -> Result<Response, AppError> {
    let (id, t) = if input.t.is_empty() { (q.id, q.t) } else { (input.id, input.t) };
    let secret = app.site().secret.clone();
    app.db
        .run(move |c| {
            if holder(c, &secret, id, &t)?.is_some() {
                c.execute("DELETE FROM subscribers WHERE id = ?1", [id])?;
            }
            Ok(())
        })
        .await?;
    view::page(page(&app, State_::Left, String::new(), None))
}

pub struct Subscriber {
    pub id: i64,
    pub email: String,
    pub since: String,
}

/// Confirmed addresses, newest first, with how many more are waiting to confirm.
pub fn listed(conn: &Connection, offset: i64) -> Result<(Vec<Subscriber>, i64), AppError> {
    let mut stmt =
        conn.prepare_cached("SELECT id, email, confirmed_at FROM subscribers WHERE confirmed_at > 0 ORDER BY confirmed_at DESC, id DESC")?;
    let rows = stmt.query_map([], |r| Ok(Subscriber { id: r.get(0)?, email: r.get(1)?, since: util::date_long(r.get(2)?, offset) }))?;
    let list = rows.collect::<Result<Vec<_>, _>>()?;
    let waiting = conn.query_row("SELECT count(*) FROM subscribers WHERE confirmed_at = 0", [], |r| r.get(0))?;
    Ok((list, waiting))
}

struct Due {
    id: i64,
    title: String,
    summary: String,
    slug: String,
    lang: String,
    published_at: i64,
    /// The other language's version: its id, its address when live, and whether readers were already told about it.
    twin: Option<(i64, String, bool, bool)>,
}

/// Tells subscribers about blog posts that went live a little while ago. Each post is marked
/// before anything is sent, so a crash halfway never sends one twice.
pub async fn announce_due(app: &AppState) -> Result<(), AppError> {
    let site = app.site();
    let site_lang = models::lang_code(&site.lang);
    let due: Vec<Due> = app
        .db
        .run(move |c| {
            let now = util::now();
            let mut stmt = c.prepare_cached(
                "SELECT p.id, p.title, p.summary, p.slug, CASE p.lang WHEN '' THEN ?2 ELSE p.lang END, p.published_at, t.slug, \
                 t.status = 'published' AND t.published_at <= ?1, t.announced_at > 0, t.id \
                 FROM posts p LEFT JOIN posts t ON t.id = p.twin_id \
                 WHERE p.kind = 'blog' AND p.status = 'published' AND p.announced_at = 0 AND p.published_at <= ?1 - ?3 ORDER BY p.published_at",
            )?;
            let rows = stmt.query_map(params![now, site_lang, GRACE], |r| {
                let twin: Option<String> = r.get(6)?;
                Ok(Due {
                    id: r.get(0)?,
                    title: r.get(1)?,
                    summary: r.get(2)?,
                    slug: r.get(3)?,
                    lang: r.get(4)?,
                    published_at: r.get(5)?,
                    twin: match twin {
                        Some(slug) => Some((r.get(9)?, slug, r.get(7)?, r.get(8)?)),
                        None => None,
                    },
                })
            })?;
            let due = rows.collect::<Result<Vec<_>, _>>()?;
            for post in &due {
                c.execute("UPDATE posts SET announced_at = ?2 WHERE id = ?1", params![post.id, now])?;
            }
            Ok(due)
        })
        .await?;
    if due.is_empty() || !open(app) {
        return Ok(());
    }
    let now = util::now();
    let mut told_now = Vec::new();
    for post in due {
        // One message for a translated pair: whichever half is announced first carries both links.
        let told = post.twin.as_ref().is_some_and(|t| t.3 || told_now.contains(&t.0));
        if told || now - post.published_at > STALE {
            continue;
        }
        told_now.push(post.id);
        let readers: Vec<(i64, String)> = app
            .db
            .run(|c| {
                let mut stmt = c.prepare_cached("SELECT id, email FROM subscribers WHERE confirmed_at > 0 ORDER BY id")?;
                let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
                Ok(rows.collect::<Result<Vec<_>, _>>()?)
            })
            .await?;
        if readers.is_empty() {
            continue;
        }
        let (app2, title) = (app.clone(), post.title.clone());
        let (sent, failed) =
            tokio::task::spawn_blocking(move || send_all(&app2, &post, readers)).await.map_err(|e| AppError::Internal(e.into()))?;
        let mut detail = format!("{title}: sent to {sent} reader{}", if sent == 1 { "" } else { "s" });
        if failed > 0 {
            detail.push_str(&format!(", {failed} failed"));
        }
        let who = Actor::unsigned(std::net::IpAddr::from([0, 0, 0, 0]), "The site itself".into());
        auth::record(app, &who, "post_announced", &detail).await?;
    }
    Ok(())
}

fn send_all(app: &AppState, post: &Due, readers: Vec<(i64, String)>) -> (usize, usize) {
    let site = app.site();
    let base = &app.cfg.base_url;
    let indonesian = post.lang == "id";
    let mut text = format!("{}\n\n", post.title);
    if !post.summary.is_empty() {
        text.push_str(&format!("{}\n\n", post.summary));
    }
    text.push_str(&format!("{}\n{base}/blog/{}\n", if indonesian { "Baca selengkapnya:" } else { "Read it here:" }, post.slug));
    if let Some((_, slug, true, _)) = &post.twin {
        let also = if indonesian { "Juga dalam bahasa Inggris:" } else { "Also in Bahasa Indonesia:" };
        text.push_str(&format!("\n{also}\n{base}/blog/{slug}\n"));
    }
    let mailer = match mail::transport(app) {
        Ok(mailer) => mailer,
        Err(why) => {
            eprintln!("could not announce a post: {why}");
            return (0, readers.len());
        }
    };
    let (mut sent, mut failed) = (0, 0);
    for (id, email) in readers {
        let leave = format!("{base}/unsubscribe?id={id}&t={}", token(&site.secret, id, &email));
        let foot = if indonesian {
            format!("Anda menerima e-mail ini karena berlangganan {}. Berhenti berlangganan:\n{leave}\n", site.name)
        } else {
            format!("You get this because you subscribed to {}. To stop:\n{leave}\n", site.name)
        };
        let body = format!("{text}\n-- \n{foot}");
        match mail::deliver(app, &mailer, &email, &post.title, body, Some(&leave)) {
            Ok(()) => sent += 1,
            Err(why) => {
                failed += 1;
                // The address stays out of the log; the id is enough to find it.
                eprintln!("e-mail to subscriber {id} failed: {why}");
            }
        }
    }
    (sent, failed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_has_to_look_like_one() {
        for good in ["a@example.com", "first.last+tag@mail.example.co.id"] {
            assert!(email_ok(good), "{good}");
        }
        for bad in
            ["", "a", "a@b", "@example.com", "a b@example.com", "a@example.com, c@example.com", "a@@example.com", "a@.com", "a@example."]
        {
            assert!(!email_ok(bad), "{bad}");
        }
        assert!(!email_ok(&format!("{}@example.com", "a".repeat(120))));
    }

    #[test]
    fn a_link_only_fits_the_address_it_was_made_for() {
        let one = token("secret", 1, "A@Example.com");
        assert_eq!(one, token("secret", 1, "a@example.com"));
        assert_ne!(one, token("secret", 2, "a@example.com"));
        assert_ne!(one, token("other", 1, "a@example.com"));
        assert_ne!(one, token("secret", 1, "b@example.com"));
    }
}
