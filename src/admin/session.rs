use super::{Chrome, bare_chrome, has_owner};
use crate::{
    AppState,
    auth::{self, Actor, ClientIp},
    error::AppError,
    mail, site, totp, turnstile, util, view,
};
use askama::Template;
use axum::{
    Form, Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{AppendHeaders, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use r2d2_sqlite::rusqlite::{OptionalExtension, params};
use serde::Deserialize;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/setup", get(setup_form).post(setup))
        .route("/admin/login", get(login_form).post(login))
        .route("/admin/login/code", get(code_form).post(code))
        .route("/admin/logout", post(logout))
}

#[derive(Template)]
#[template(path = "admin/setup.html")]
struct SetupPage {
    c: Chrome,
    token: String,
    name: String,
    username: String,
    error: Option<String>,
}

#[derive(Deserialize)]
struct TokenQuery {
    #[serde(default)]
    token: String,
}

fn token_matches(app: &AppState, given: &str) -> bool {
    app.setup_token.lock().unwrap().as_deref().is_some_and(|t| util::ct_eq(t, given))
}

async fn setup_form(State(app): State<AppState>, Query(q): Query<TokenQuery>) -> Result<Response, AppError> {
    if has_owner(&app).await? {
        return Ok(Redirect::to("/admin/login").into_response());
    }
    if !token_matches(&app, &q.token) {
        return Err(AppError::BadRequest(
            "Setup needs the link printed in the server log when beranda started. Open that link instead.".into(),
        ));
    }
    view::page(SetupPage { c: bare_chrome(&app), token: q.token, name: String::new(), username: String::new(), error: None })
}

#[derive(Deserialize)]
struct SetupInput {
    token: String,
    name: String,
    username: String,
    password: String,
    confirm: String,
}

async fn setup(
    State(app): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Form(input): Form<SetupInput>,
) -> Result<Response, AppError> {
    if has_owner(&app).await? || !token_matches(&app, &input.token) {
        auth::log_event("setup_refused", ip, "");
        return Err(AppError::Forbidden);
    }
    let (name, username) = (input.name.trim().to_string(), input.username.trim().to_string());
    let error = if name.is_empty() {
        Some("Add your name. It becomes the site's title.")
    } else if username.is_empty() {
        Some("Choose a username to sign in with.")
    } else if input.password.chars().count() < 10 {
        Some("Use a password of at least 10 characters.")
    } else if input.password != input.confirm {
        Some("The two passwords don't match. Type them again.")
    } else {
        None
    };
    if let Some(error) = error {
        let page = SetupPage { c: bare_chrome(&app), token: input.token, name, username, error: Some(error.into()) };
        return view::page_with_status(StatusCode::UNPROCESSABLE_ENTITY, page);
    }

    let password = input.password;
    let hash = tokio::task::spawn_blocking(move || auth::hash_password(&password)).await.map_err(|e| AppError::Internal(e.into()))??;
    app.db
        .run(move |c| {
            let slug = auth::free_user_slug(c, &name, 1)?;
            c.execute(
                "INSERT INTO users (id, role, username, name, slug, password_hash, created_at) VALUES (1, 'owner', ?1, ?2, ?3, ?4, ?5)",
                params![username, name, slug, hash, util::now()],
            )?;
            site::set(c, "name", &name)?;
            Ok(())
        })
        .await?;
    *app.setup_token.lock().unwrap() = None;
    app.reload_site().await?;
    let cookie = auth::start_session(&app, ip, &headers, 1).await?;
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to("/admin")).into_response())
}

#[derive(Template)]
#[template(path = "admin/login.html")]
struct LoginPage {
    c: Chrome,
    username: String,
    error: Option<&'static str>,
    notice: Option<&'static str>,
    no_owner: bool,
    turnstile: Option<String>,
    /// Whether any account has a passkey, so the button only shows where it can work.
    passkeys: bool,
}

async fn any_passkey(app: &AppState) -> Result<bool, AppError> {
    app.db.run(|c| Ok(c.query_row("SELECT EXISTS (SELECT 1 FROM passkeys)", [], |r| r.get(0))?)).await
}

#[derive(Template)]
#[template(path = "admin/login_code.html")]
struct CodePage {
    c: Chrome,
    error: Option<&'static str>,
}

/// Wrong tries allowed from one address, and how long the count lasts.
const TRIES: u32 = 5;
const WINDOW: i64 = 900;
/// How long the code step stays open after the password was right.
const STEP_SECONDS: i64 = 300;
const STEP_COOKIE: &str = "beranda_step";

#[derive(Deserialize, Default)]
struct LoginQuery {
    e: Option<String>,
}

async fn login_form(State(app): State<AppState>, Query(q): Query<LoginQuery>) -> Result<Response, AppError> {
    let no_owner = !has_owner(&app).await?;
    let error = (q.e.as_deref() == Some("expired")).then_some("That took longer than five minutes. Sign in again.");
    let notice = match q.e.as_deref() {
        Some("reset") => Some("Password changed. Sign in with the new one."),
        Some("welcome") => Some("Password saved. Sign in to start writing."),
        _ => None,
    };
    let passkeys = any_passkey(&app).await?;
    let page = LoginPage {
        c: bare_chrome(&app),
        username: String::new(),
        error,
        notice,
        no_owner,
        turnstile: turnstile::site_key(&app),
        passkeys,
    };
    view::page(page)
}

#[derive(Deserialize)]
struct LoginInput {
    username: String,
    password: String,
    #[serde(default, rename = "cf-turnstile-response")]
    check: String,
}

/// Accepts the current authenticator code, or one unused recovery code, which is then spent.
async fn second_factor_ok(app: &AppState, user: i64, code: String) -> Result<bool, AppError> {
    app.db
        .run(move |c| {
            let (secret, last): (Option<String>, i64) =
                c.query_row("SELECT totp_secret, totp_step FROM users WHERE id = ?1", [user], |r| Ok((r.get(0)?, r.get(1)?)))?;
            if let Some(step) = secret.and_then(|s| totp::verify(&s, &code, util::now(), last)) {
                c.execute("UPDATE users SET totp_step = ?1 WHERE id = ?2", params![step, user])?;
                return Ok(true);
            }
            Ok(c.execute("DELETE FROM recovery_codes WHERE user_id = ?1 AND code_hash = ?2", params![user, totp::recovery_hash(&code)])?
                == 1)
        })
        .await
}

pub(super) async fn refuse_if_locked(app: &AppState, who: &Actor) -> Result<(), AppError> {
    if app.limiter.blocked("login", who.ip, TRIES, WINDOW) {
        auth::log_event("login_locked", who.ip, "");
        auth::record(app, who, "login_locked", "").await?;
        return Err(AppError::TooMany);
    }
    Ok(())
}

/// Counts a wrong try. The one that uses up the allowance also e-mails the owner.
pub(super) async fn wrong_try(app: &AppState, who: &Actor, username: &str, detail: &str) -> Result<(), AppError> {
    let tries = app.limiter.record("login", who.ip, WINDOW);
    // What was typed stays out of the server log: people paste passwords into the wrong box.
    auth::log_event("login_failed", who.ip, "");
    auth::record(app, who, "login_failed", detail).await?;
    if tries == TRIES {
        auth::log_event("login_locked", who.ip, "");
        auth::record(app, who, "login_locked", "Blocked for 15 minutes").await?;
        mail::locked_out(app, who.ip, &who.device, username);
    }
    Ok(())
}

/// Proof that one account's password step was passed, for the code step that follows. It dies
/// after five minutes or when the password changes.
fn step_proof(app: &AppState, user: i64, password_hash: &str, ts: i64) -> String {
    let (user, ts) = (user.to_string(), ts.to_string());
    util::sha256_hex(&[app.site().secret.as_bytes(), b"login-step", user.as_bytes(), b".", ts.as_bytes(), password_hash.as_bytes()])[..40]
        .to_string()
}

fn step_cookie(app: &AppState, value: &str, max_age: i64) -> String {
    let secure = if app.cfg.secure_cookies() { "; Secure" } else { "" };
    format!("{STEP_COOKIE}={value}; Path=/admin/login; Max-Age={max_age}; HttpOnly; SameSite=Strict{secure}")
}

/// The account waiting at the code step, if its cookie is still good.
async fn step_open(app: &AppState, headers: &HeaderMap) -> Result<Option<i64>, AppError> {
    let mut parts = auth::read_cookie(headers, STEP_COOKIE).unwrap_or("").splitn(3, '.');
    let (Some(user), Some(ts), Some(proof)) = (parts.next(), parts.next(), parts.next()) else { return Ok(None) };
    let (Ok(user), Ok(ts)) = (user.parse::<i64>(), ts.parse::<i64>()) else { return Ok(None) };
    if !(0..STEP_SECONDS).contains(&(util::now() - ts)) {
        return Ok(None);
    }
    let hash: Option<String> =
        app.db.run(move |c| Ok(c.query_row("SELECT password_hash FROM users WHERE id = ?1", [user], |r| r.get(0)).optional()?)).await?;
    Ok(hash.filter(|hash| util::ct_eq(proof, &step_proof(app, user, hash, ts))).map(|_| user))
}

/// Notes the sign-in, tells the owner by e-mail and returns the new session's cookie.
pub(super) async fn signed_in(app: &AppState, mut who: Actor, headers: &HeaderMap, user: i64, how: &str) -> Result<String, AppError> {
    app.limiter.clear("login", who.ip);
    who.user = user;
    let who = &who;
    auth::log_event("login_ok", who.ip, "");
    auth::record(app, who, "login_ok", how).await?;
    let account: String = app.db.run(move |c| Ok(c.query_row("SELECT username FROM users WHERE id = ?1", [user], |r| r.get(0))?)).await?;
    mail::signed_in(app, who.ip, &who.device, &account);
    auth::start_session(app, who.ip, headers, user).await
}

async fn finish(app: &AppState, who: Actor, headers: &HeaderMap, user: i64, two_step: bool) -> Result<Response, AppError> {
    let session = signed_in(app, who, headers, user, if two_step { "With a two-step code" } else { "" }).await?;
    let cookies = AppendHeaders([(header::SET_COOKIE, session), (header::SET_COOKIE, step_cookie(app, "", 0))]);
    Ok((cookies, Redirect::to("/admin")).into_response())
}

async fn login(
    State(app): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Form(input): Form<LoginInput>,
) -> Result<Response, AppError> {
    let who = Actor::new(ip, &headers);
    refuse_if_locked(&app, &who).await?;
    let (username, password) = (input.username.trim().to_string(), input.password);
    let passkeys = any_passkey(&app).await?;
    let again = |error, status| {
        let page = LoginPage {
            c: bare_chrome(&app),
            username: username.clone(),
            error: Some(error),
            notice: None,
            no_owner: false,
            turnstile: turnstile::site_key(&app),
            passkeys,
        };
        view::page_with_status(status, page)
    };
    if !turnstile::passed(&app, &input.check).await {
        return again(
            "The check under the password didn't finish. Wait for its tick, then sign in again.",
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }

    let typed = username.clone();
    let stored: Option<(i64, String, bool)> = app
        .db
        .run(move |c| {
            Ok(c.query_row(
                "SELECT id, password_hash, totp_on FROM users WHERE username = ?1 OR (email <> '' AND email = ?1) ORDER BY username = ?1 DESC LIMIT 1",
                [typed],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()?)
        })
        .await?;
    // An account that was invited but has no password yet can't be signed in to.
    let stored = stored.filter(|s| !s.1.is_empty());
    let hash = stored.as_ref().map_or_else(|| auth::decoy_hash().to_string(), |s| s.1.clone());
    let check = hash.clone();
    let pass_ok = tokio::task::spawn_blocking(move || auth::verify_password(&password, &check)).await.unwrap_or(false);
    let Some((user, _, two_step)) = stored.filter(|_| pass_ok) else {
        wrong_try(&app, &who, &username, &format!("Tried the username {username:?}")).await?;
        return again("Those details don't match. Check both and try again.", StatusCode::UNAUTHORIZED);
    };
    if !two_step {
        return finish(&app, who, &headers, user, false).await;
    }
    let now = util::now();
    let cookie = step_cookie(&app, &format!("{user}.{now}.{}", step_proof(&app, user, &hash, now)), STEP_SECONDS);
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to("/admin/login/code")).into_response())
}

async fn code_form(State(app): State<AppState>, headers: HeaderMap) -> Result<Response, AppError> {
    if step_open(&app, &headers).await?.is_none() {
        return Ok(Redirect::to("/admin/login").into_response());
    }
    view::page(CodePage { c: bare_chrome(&app), error: None })
}

#[derive(Deserialize)]
struct CodeInput {
    // Password managers find the field by this name; "code" is the older one.
    #[serde(rename = "totp", alias = "code")]
    code: String,
}

async fn code(
    State(app): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Form(input): Form<CodeInput>,
) -> Result<Response, AppError> {
    let who = Actor::new(ip, &headers);
    refuse_if_locked(&app, &who).await?;
    let Some(user) = step_open(&app, &headers).await? else {
        return Ok(Redirect::to("/admin/login?e=expired").into_response());
    };
    if !second_factor_ok(&app, user, input.code.trim().to_string()).await? {
        wrong_try(&app, &who, "", "Right password, wrong two-step code").await?;
        let error = "That code didn't match. Wait for the app to show a new one, or use a recovery code.";
        return view::page_with_status(StatusCode::UNAUTHORIZED, CodePage { c: bare_chrome(&app), error: Some(error) });
    }
    finish(&app, who, &headers, user, true).await
}

async fn logout(State(app): State<AppState>, ClientIp(ip): ClientIp, headers: HeaderMap) -> Result<Response, AppError> {
    let who = match auth::current_user(&app, &headers).await {
        Some(user) => Actor::new(ip, &headers).signed(&user),
        None => Actor::new(ip, &headers),
    };
    auth::record(&app, &who, "logout", "").await?;
    let cookie = auth::end_session(&app, &headers).await?;
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to("/admin/login")).into_response())
}
