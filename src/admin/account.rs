use super::{Chrome, bare_chrome};
use crate::{
    AppState,
    auth::{self, Actor, ClientIp},
    error::AppError,
    mail, models, turnstile, util, view,
};
use askama::Template;
use axum::{
    Form, Router,
    extract::{Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use r2d2_sqlite::rusqlite::params;
use serde::Deserialize;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route("/admin/forgot", get(forgot_form).post(forgot)).route("/admin/reset", get(reset_form).post(reset))
}

#[derive(Template)]
#[template(path = "admin/forgot.html")]
struct ForgotPage {
    c: Chrome,
    /// Without a mail server there is nothing to send, and the page says how to get back in instead.
    mail_ready: bool,
    sent: bool,
    error: Option<&'static str>,
    turnstile: Option<String>,
}

fn forgot_page(app: &AppState, sent: bool, error: Option<&'static str>) -> ForgotPage {
    ForgotPage { c: bare_chrome(app), mail_ready: mail::ready(app), sent, error, turnstile: turnstile::site_key(app) }
}

async fn forgot_form(State(app): State<AppState>) -> Result<Response, AppError> {
    view::page(forgot_page(&app, false, None))
}

#[derive(Deserialize)]
struct ForgotInput {
    username: String,
    #[serde(default, rename = "cf-turnstile-response")]
    check: String,
}

/// Requests from one address, and how long the count lasts.
const ASKS: u32 = 3;
const ASK_WINDOW: i64 = 900;

/// The answer is the same whether or not the account exists, so the form can't be used to find usernames.
async fn forgot(
    State(app): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Form(input): Form<ForgotInput>,
) -> Result<Response, AppError> {
    if !mail::ready(&app) {
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, forgot_page(&app, false, None));
    }
    if app.limiter.blocked("forgot", ip, ASKS, ASK_WINDOW) {
        return Err(AppError::TooMany);
    }
    if !turnstile::passed(&app, &input.check).await {
        let error = "The check above the button didn't finish. Wait for its tick, then send again.";
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, forgot_page(&app, false, Some(error)));
    }
    app.limiter.record("forgot", ip, ASK_WINDOW);
    let typed = input.username.trim().to_string();
    let found: Option<(i64, String, String)> = app
        .db
        .run(move |c| {
            let Some(id) = models::user_id_by_login(c, &typed)? else { return Ok(None) };
            let Some(author) = models::author_by_id(c, id)?.filter(|a| a.joined && !a.email.is_empty()) else { return Ok(None) };
            // A link asked for moments ago is still in the inbox; a second one would only cancel it.
            let recent: bool = c.query_row(
                "SELECT EXISTS (SELECT 1 FROM tokens WHERE user_id = ?1 AND kind = 'reset' AND expires_at > ?2)",
                params![id, util::now() + auth::RESET_SECONDS - 120],
                |r| r.get(0),
            )?;
            if recent {
                return Ok(None);
            }
            Ok(Some((id, author.email, auth::new_token(c, id, "reset", auth::RESET_SECONDS)?)))
        })
        .await?;
    auth::log_event("reset_asked", ip, "");
    if let Some((user, email, token)) = found {
        let mut who = Actor::new(ip, &headers);
        who.user = user;
        auth::record(&app, &who, "reset_asked", "").await?;
        mail::reset_link(&app, email, &format!("{}/admin/reset?token={token}", app.cfg.base_url));
    }
    view::page(forgot_page(&app, true, None))
}

#[derive(Template)]
#[template(path = "admin/reset.html")]
struct ResetPage {
    c: Chrome,
    token: String,
    /// The first password of an invited author, not a replacement.
    invite: bool,
    name: String,
    error: Option<&'static str>,
}

#[derive(Deserialize)]
struct TokenQuery {
    #[serde(default)]
    token: String,
}

/// A page that carries a sign-in link must not be cached or leak its address to another site.
fn private(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("same-origin"));
    res
}

async fn link_owner(app: &AppState, token: &str) -> Result<Option<(i64, bool, String)>, AppError> {
    if token.len() > 128 || token.is_empty() {
        return Ok(None);
    }
    let token = token.to_string();
    app.db
        .run(move |c| {
            let Some((user, invite)) = auth::token_owner(c, &token)? else { return Ok(None) };
            Ok(models::author_by_id(c, user)?.map(|a| (user, invite, a.name)))
        })
        .await
}

const DEAD_LINK: &str = "That link has expired or was already used. Ask for a new one.";

async fn reset_form(State(app): State<AppState>, Query(q): Query<TokenQuery>) -> Result<Response, AppError> {
    let Some((_, invite, name)) = link_owner(&app, &q.token).await? else {
        return Ok(private(view::page_with_status(StatusCode::GONE, forgot_page(&app, false, Some(DEAD_LINK)))?));
    };
    Ok(private(view::page(ResetPage { c: bare_chrome(&app), token: q.token, invite, name, error: None })?))
}

#[derive(Deserialize)]
struct ResetInput {
    token: String,
    new: String,
    confirm: String,
}

/// Sets the password and signs every device out. Two-step sign-in stays as it was, so a stolen
/// inbox alone still doesn't open an account that has it on.
async fn reset(
    State(app): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Form(input): Form<ResetInput>,
) -> Result<Response, AppError> {
    if app.limiter.blocked("reset", ip, 10, ASK_WINDOW) {
        return Err(AppError::TooMany);
    }
    let Some((user, invite, name)) = link_owner(&app, &input.token).await? else {
        app.limiter.record("reset", ip, ASK_WINDOW);
        return Ok(private(view::page_with_status(StatusCode::GONE, forgot_page(&app, false, Some(DEAD_LINK)))?));
    };
    let error = if input.new.chars().count() < 10 {
        Some("Use a password of at least 10 characters.")
    } else if input.new != input.confirm {
        Some("The two passwords don't match. Type them again.")
    } else {
        None
    };
    if error.is_some() {
        let page = ResetPage { c: bare_chrome(&app), token: input.token, invite, name, error };
        return Ok(private(view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page)?));
    }
    let new = input.new;
    let hash = tokio::task::spawn_blocking(move || auth::hash_password(&new)).await.map_err(|e| AppError::Internal(e.into()))??;
    let token_hash = util::sha256_hex(&[input.token.as_bytes()]);
    let email: Option<String> = app
        .db
        .run(move |c| {
            let tx = c.transaction()?;
            // Deleting the link first makes it single-use even when two requests race.
            if tx.execute("DELETE FROM tokens WHERE token_hash = ?1 AND user_id = ?2", params![token_hash, user])? != 1 {
                return Ok(None);
            }
            tx.execute("UPDATE users SET password_hash = ?1 WHERE id = ?2", params![hash, user])?;
            tx.execute("DELETE FROM sessions WHERE user_id = ?1", [user])?;
            tx.execute("DELETE FROM tokens WHERE user_id = ?1", [user])?;
            let (email, owner): (String, bool) =
                tx.query_row("SELECT email, role = 'owner' FROM users WHERE id = ?1", [user], |r| Ok((r.get(0)?, r.get(1)?)))?;
            if owner {
                tx.execute("UPDATE api_keys SET revoked_at = ?1 WHERE revoked_at = 0", [util::now()])?;
            }
            tx.commit()?;
            Ok(Some(email))
        })
        .await?;
    let Some(email) = email else {
        return Ok(private(view::page_with_status(StatusCode::GONE, forgot_page(&app, false, Some(DEAD_LINK)))?));
    };
    let mut who = Actor::new(ip, &headers);
    who.user = user;
    auth::log_event("password_reset", ip, "");
    auth::record(&app, &who, "password_reset", if invite { "First password, from an invitation" } else { "Every device signed out" })
        .await?;
    if !invite && !email.is_empty() {
        mail::password_was_reset(&app, email);
    }
    Ok(private(Redirect::to(if invite { "/admin/login?e=welcome" } else { "/admin/login?e=reset" }).into_response()))
}
