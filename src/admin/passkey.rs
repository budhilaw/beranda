use super::{session, settings};
use crate::{
    AppState,
    auth::{self, Actor, Admin, ClientIp},
    error::AppError,
    mail, util, webauthn,
};
use axum::{
    Form, Json, Router,
    extract::{Path, State},
    http::{HeaderMap, header},
    response::{IntoResponse, Redirect, Response},
    routing::post,
};
use r2d2_sqlite::rusqlite::{OptionalExtension, params};
use serde::Deserialize;
use serde_json::json;

/// How long a browser has to answer a challenge.
const CHALLENGE_SECONDS: i64 = 300;
const PER_ACCOUNT: i64 = 10;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/admin/passkey/login/options", post(login_options))
        .route("/admin/passkey/login", post(login))
        .route("/admin/passkey/register/options", post(register_options))
        .route("/admin/passkey/register", post(register))
        .route("/admin/passkey/{id}/remove", post(remove))
}

/// The name passkeys are bound to: this site's host, without scheme or port.
fn rp_id(app: &AppState) -> String {
    let host = app.cfg.base_url.split_once("://").map_or(app.cfg.base_url.as_str(), |(_, rest)| rest);
    host.split(['/', ':']).next().unwrap_or("").to_string()
}

/// Makes a challenge that works once, for `user` or, with 0, for whoever signs in.
fn new_challenge(app: &AppState, user: i64) -> Result<String, AppError> {
    let now = util::now();
    let mut open = app.challenges.lock().unwrap();
    open.retain(|_, (expires, _)| *expires > now);
    if open.len() >= 2000 {
        return Err(AppError::TooMany);
    }
    let challenge = util::base64url(&util::random_bytes::<32>());
    open.insert(challenge.clone(), (now + CHALLENGE_SECONDS, user));
    Ok(challenge)
}

/// Uses up the challenge inside a browser's answer and returns it, when it was made for `user` and is still fresh.
fn spend_challenge(app: &AppState, client_data: &[u8], user: i64) -> Option<String> {
    let challenge = webauthn::challenge_of(client_data)?;
    let (expires, made_for) = app.challenges.lock().unwrap().remove(&challenge)?;
    (expires > util::now() && made_for == user).then_some(challenge)
}

fn bytes(field: &str) -> Result<Vec<u8>, AppError> {
    util::unbase64(field).ok_or_else(|| AppError::BadRequest("The browser's answer couldn't be read.".into()))
}

async fn login_options(State(app): State<AppState>, ClientIp(ip): ClientIp, headers: HeaderMap) -> Result<Response, AppError> {
    session::refuse_if_locked(&app, &Actor::new(ip, &headers)).await?;
    let challenge = new_challenge(&app, 0)?;
    Ok(Json(json!({ "challenge": challenge, "rpId": rp_id(&app), "userVerification": "required", "timeout": CHALLENGE_SECONDS * 1000 }))
        .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Assertion {
    id: String,
    #[serde(rename = "clientDataJSON")]
    client_data: String,
    authenticator_data: String,
    signature: String,
}

async fn login(
    State(app): State<AppState>,
    ClientIp(ip): ClientIp,
    headers: HeaderMap,
    Json(input): Json<Assertion>,
) -> Result<Response, AppError> {
    let who = Actor::new(ip, &headers);
    session::refuse_if_locked(&app, &who).await?;
    let (client_data, authenticator_data, signature) =
        (bytes(&input.client_data)?, bytes(&input.authenticator_data)?, bytes(&input.signature)?);
    let id: String = input.id.chars().take(1400).collect();
    let looked_up = id.clone();
    let stored: Option<(i64, i64, Vec<u8>, u32)> = app
        .db
        .run(move |c| {
            Ok(c.query_row("SELECT id, user_id, public_key, sign_count FROM passkeys WHERE credential_id = ?1", [looked_up], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
            })
            .optional()?)
        })
        .await?;
    let challenge = spend_challenge(&app, &client_data, 0);
    let checked = match (&stored, &challenge) {
        (Some((_, _, key, count)), Some(challenge)) => {
            let (origin, rp) = (app.cfg.base_url.clone(), rp_id(&app));
            let expect = webauthn::Expect { origin: &origin, rp_id: &rp, challenge };
            webauthn::asserted(&expect, key, *count, &client_data, &authenticator_data, &signature)
        }
        (None, _) => Err("This site doesn't know that passkey. Sign in with your password instead."),
        (_, None) => Err("That took too long. Try the passkey again."),
    };
    let (Some((passkey, user, ..)), Ok(count)) = (stored, checked) else {
        session::wrong_try(&app, &who, "", "A passkey that didn't check out").await?;
        return Err(AppError::BadRequest(checked.err().unwrap_or("That passkey didn't match.").into()));
    };
    app.db
        .run(move |c| {
            Ok(c.execute("UPDATE passkeys SET sign_count = ?2, used_at = ?3 WHERE id = ?1", params![passkey, count, util::now()])?)
        })
        .await?;
    let cookie = session::signed_in(&app, who, &headers, user, "With a passkey").await?;
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({ "to": "/admin" }))).into_response())
}

#[derive(Deserialize)]
struct Confirm {
    #[serde(default)]
    password: String,
    #[serde(default)]
    code: String,
}

/// Adding a way to sign in asks for the password again, and the code when two-step sign-in is on.
async fn register_options(Admin(who): Admin, State(app): State<AppState>, Json(input): Json<Confirm>) -> Result<Response, AppError> {
    if !settings::confirmed(&app, &who, input.password, input.code.trim().to_string(), "Adding a passkey").await? {
        return Err(AppError::BadRequest("The password or the code isn't right.".into()));
    }
    let user = who.user;
    let (username, name, have): (String, String, Vec<String>) = app
        .db
        .run(move |c| {
            let (username, name) = c.query_row("SELECT username, name FROM users WHERE id = ?1", [user], |r| Ok((r.get(0)?, r.get(1)?)))?;
            let have = c
                .prepare_cached("SELECT credential_id FROM passkeys WHERE user_id = ?1")?
                .query_map([user], |r| r.get(0))?
                .collect::<Result<_, _>>()?;
            Ok((username, name, have))
        })
        .await?;
    if have.len() as i64 >= PER_ACCOUNT {
        return Err(AppError::BadRequest("This account already has ten passkeys. Remove one first.".into()));
    }
    let challenge = new_challenge(&app, user)?;
    Ok(Json(json!({
        "challenge": challenge,
        "rp": { "id": rp_id(&app), "name": app.site().name },
        "user": { "id": util::base64url(format!("beranda-{user}").as_bytes()), "name": username, "displayName": name },
        "pubKeyCredParams": [{ "type": "public-key", "alg": -7 }],
        "authenticatorSelection": { "residentKey": "required", "userVerification": "required" },
        "excludeCredentials": have.iter().map(|id| json!({ "type": "public-key", "id": id })).collect::<Vec<_>>(),
        "attestation": "none",
        "timeout": CHALLENGE_SECONDS * 1000,
    }))
    .into_response())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Attestation {
    #[serde(default)]
    name: String,
    #[serde(rename = "clientDataJSON")]
    client_data: String,
    authenticator_data: String,
}

async fn register(Admin(who): Admin, State(app): State<AppState>, Json(input): Json<Attestation>) -> Result<Response, AppError> {
    let (client_data, authenticator_data) = (bytes(&input.client_data)?, bytes(&input.authenticator_data)?);
    let challenge = spend_challenge(&app, &client_data, who.user)
        .ok_or_else(|| AppError::BadRequest("That took too long. Enter your password and try again.".into()))?;
    let (origin, rp) = (app.cfg.base_url.clone(), rp_id(&app));
    let expect = webauthn::Expect { origin: &origin, rp_id: &rp, challenge: &challenge };
    let made = webauthn::registered(&expect, &client_data, &authenticator_data).map_err(|why| AppError::BadRequest(why.into()))?;
    let name: String = input.name.trim().chars().filter(|c| !c.is_control()).take(60).collect();
    let name = if name.is_empty() { who.device.clone() } else { name };
    let (user, label) = (who.user, name.clone());
    let added = app
        .db
        .run(move |c| {
            let have: i64 = c.query_row("SELECT count(*) FROM passkeys WHERE user_id = ?1", [user], |r| r.get(0))?;
            if have >= PER_ACCOUNT {
                return Ok(false);
            }
            Ok(c.execute(
                "INSERT OR IGNORE INTO passkeys (user_id, credential_id, public_key, sign_count, name, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![user, made.credential_id, made.public_key, made.sign_count, label, util::now()],
            )? == 1)
        })
        .await?;
    if !added {
        return Err(AppError::BadRequest("That passkey is already on an account, or this account has ten already.".into()));
    }
    auth::log_event("passkey_added", who.ip, "");
    auth::record(&app, &who, "passkey_added", &name).await?;
    mail::passkey_added(&app, who.ip, &who.device, &who.name, &name);
    Ok(Json(json!({ "to": "/admin/settings?tab=security&n=passkey_added#passkeys" })).into_response())
}

async fn remove(Admin(who): Admin, State(app): State<AppState>, Path(id): Path<i64>, Form(_): Form<Confirm>) -> Result<Response, AppError> {
    let user = who.user;
    let name: Option<String> = app
        .db
        .run(move |c| {
            let name = c.query_row("SELECT name FROM passkeys WHERE id = ?1 AND user_id = ?2", [id, user], |r| r.get(0)).optional()?;
            c.execute("DELETE FROM passkeys WHERE id = ?1 AND user_id = ?2", [id, user])?;
            Ok(name)
        })
        .await?;
    let name = name.ok_or(AppError::NotFound)?;
    auth::log_event("passkey_removed", who.ip, "");
    auth::record(&app, &who, "passkey_removed", &name).await?;
    Ok(Redirect::to("/admin/settings?tab=security&n=passkey_removed#passkeys").into_response())
}

pub struct Passkey {
    pub id: i64,
    pub name: String,
    pub added: String,
    /// Empty until it has signed in once.
    pub used: String,
}

pub(super) async fn listed(app: &AppState, user: i64) -> Result<Vec<Passkey>, AppError> {
    let offset = app.site().utc_offset;
    app.db
        .run(move |c| {
            let now = util::now();
            let mut stmt = c.prepare_cached("SELECT id, name, created_at, used_at FROM passkeys WHERE user_id = ?1 ORDER BY id")?;
            let rows = stmt.query_map([user], |r| {
                let used: i64 = r.get(3)?;
                Ok(Passkey {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    added: util::date_long(r.get(2)?, offset),
                    used: if used == 0 { String::new() } else { util::ago(used, now, offset).replace("Just now", "just now") },
                })
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
}
