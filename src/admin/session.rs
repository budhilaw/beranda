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
            c.execute("INSERT INTO admin (id, username, password_hash) VALUES (1, ?1, ?2)", params![username, hash])?;
            site::set(c, "name", &name)?;
            Ok(())
        })
        .await?;
    *app.setup_token.lock().unwrap() = None;
    app.reload_site().await?;
    let cookie = auth::start_session(&app, ip, &headers).await?;
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to("/admin")).into_response())
}

#[derive(Template)]
#[template(path = "admin/login.html")]
struct LoginPage {
    c: Chrome,
    username: String,
    error: Option<&'static str>,
    no_owner: bool,
    turnstile: Option<String>,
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
    view::page(LoginPage { c: bare_chrome(&app), username: String::new(), error, no_owner, turnstile: turnstile::site_key(&app) })
}

#[derive(Deserialize)]
struct LoginInput {
    username: String,
    password: String,
    #[serde(default, rename = "cf-turnstile-response")]
    check: String,
}

async fn two_step_on(app: &AppState) -> Result<bool, AppError> {
    app.db.run(|c| Ok(c.query_row("SELECT totp_on FROM admin", [], |r| r.get(0)).optional()?.unwrap_or(false))).await
}

/// Accepts the current authenticator code, or one unused recovery code, which is then spent.
async fn second_factor_ok(app: &AppState, code: String) -> Result<bool, AppError> {
    app.db
        .run(move |c| {
            let (secret, last): (Option<String>, i64) =
                c.query_row("SELECT totp_secret, totp_step FROM admin", [], |r| Ok((r.get(0)?, r.get(1)?)))?;
            if let Some(step) = secret.and_then(|s| totp::verify(&s, &code, util::now(), last)) {
                c.execute("UPDATE admin SET totp_step = ?1", [step])?;
                return Ok(true);
            }
            Ok(c.execute("DELETE FROM recovery_codes WHERE code_hash = ?1", [totp::recovery_hash(&code)])? == 1)
        })
        .await
}

async fn refuse_if_locked(app: &AppState, who: &Actor) -> Result<(), AppError> {
    if app.limiter.blocked("login", who.ip, TRIES, WINDOW) {
        auth::log_event("login_locked", who.ip, "");
        auth::record(app, who, "login_locked", "").await?;
        return Err(AppError::TooMany);
    }
    Ok(())
}

/// Counts a wrong try. The one that uses up the allowance also e-mails the owner.
async fn wrong_try(app: &AppState, who: &Actor, username: &str, detail: &str) -> Result<(), AppError> {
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

/// Proof that the password step was passed, for the code step that follows. It dies after
/// five minutes or when the password changes.
fn step_proof(app: &AppState, password_hash: &str, ts: i64) -> String {
    util::sha256_hex(&[app.site().secret.as_bytes(), b"login-step", ts.to_string().as_bytes(), password_hash.as_bytes()])[..40].to_string()
}

fn step_cookie(app: &AppState, value: &str, max_age: i64) -> String {
    let secure = if app.cfg.secure_cookies() { "; Secure" } else { "" };
    format!("{STEP_COOKIE}={value}; Path=/admin/login; Max-Age={max_age}; HttpOnly; SameSite=Strict{secure}")
}

async fn step_open(app: &AppState, headers: &HeaderMap) -> Result<bool, AppError> {
    let Some((ts, proof)) = auth::read_cookie(headers, STEP_COOKIE).and_then(|v| v.split_once('.')) else { return Ok(false) };
    let Ok(ts) = ts.parse::<i64>() else { return Ok(false) };
    if !(0..STEP_SECONDS).contains(&(util::now() - ts)) {
        return Ok(false);
    }
    let hash: Option<String> = app.db.run(|c| Ok(c.query_row("SELECT password_hash FROM admin", [], |r| r.get(0)).optional()?)).await?;
    Ok(hash.is_some_and(|hash| util::ct_eq(proof, &step_proof(app, &hash, ts))))
}

async fn finish(app: &AppState, who: &Actor, headers: &HeaderMap, two_step: bool) -> Result<Response, AppError> {
    app.limiter.clear("login", who.ip);
    auth::log_event("login_ok", who.ip, "");
    auth::record(app, who, "login_ok", if two_step { "With a two-step code" } else { "" }).await?;
    mail::signed_in(app, who.ip, &who.device);
    let session = auth::start_session(app, who.ip, headers).await?;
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
    let again = |error, status| {
        let page = LoginPage {
            c: bare_chrome(&app),
            username: username.clone(),
            error: Some(error),
            no_owner: false,
            turnstile: turnstile::site_key(&app),
        };
        view::page_with_status(status, page)
    };
    if !turnstile::passed(&app, &input.check).await {
        return again(
            "The check under the password didn't finish. Wait for its tick, then sign in again.",
            StatusCode::UNPROCESSABLE_ENTITY,
        );
    }

    let stored: Option<(String, String)> = app
        .db
        .run(|c| Ok(c.query_row("SELECT username, password_hash FROM admin", [], |r| Ok((r.get(0)?, r.get(1)?))).optional()?))
        .await?;
    let email = app.site().email.to_lowercase();
    let mut proof_hash = String::new();
    let ok = match stored {
        Some((name, hash)) => {
            let name_ok = util::ct_eq(&name, &username) || (!email.is_empty() && util::ct_eq(&email, &username.to_lowercase()));
            proof_hash = hash.clone();
            let pass_ok = tokio::task::spawn_blocking(move || auth::verify_password(&password, &hash)).await.unwrap_or(false);
            name_ok && pass_ok
        }
        None => false,
    };
    if !ok {
        wrong_try(&app, &who, &username, &format!("Tried the username {username:?}")).await?;
        return again("Those details don't match. Check both and try again.", StatusCode::UNAUTHORIZED);
    }
    if !two_step_on(&app).await? {
        return finish(&app, &who, &headers, false).await;
    }
    let now = util::now();
    let cookie = step_cookie(&app, &format!("{now}.{}", step_proof(&app, &proof_hash, now)), STEP_SECONDS);
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to("/admin/login/code")).into_response())
}

async fn code_form(State(app): State<AppState>, headers: HeaderMap) -> Result<Response, AppError> {
    if !step_open(&app, &headers).await? {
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
    if !step_open(&app, &headers).await? {
        return Ok(Redirect::to("/admin/login?e=expired").into_response());
    }
    if !second_factor_ok(&app, input.code.trim().to_string()).await? {
        wrong_try(&app, &who, "", "Right password, wrong two-step code").await?;
        let error = "That code didn't match. Wait for the app to show a new one, or use a recovery code.";
        return view::page_with_status(StatusCode::UNAUTHORIZED, CodePage { c: bare_chrome(&app), error: Some(error) });
    }
    finish(&app, &who, &headers, true).await
}

async fn logout(State(app): State<AppState>, ClientIp(ip): ClientIp, headers: HeaderMap) -> Result<Response, AppError> {
    auth::record(&app, &Actor::new(ip, &headers), "logout", "").await?;
    let cookie = auth::end_session(&app, &headers).await?;
    Ok(([(header::SET_COOKIE, cookie)], Redirect::to("/admin/login")).into_response())
}
