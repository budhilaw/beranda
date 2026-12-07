//! Keys that let a program work on the site without a browser session. A key is shown once and
//! only its hash is kept; each one carries a short list of permissions and always expires.

use crate::{
    AppState,
    auth::{self, Actor},
    error::AppError,
    mail, util,
};
use axum::http::{HeaderMap, header};
use r2d2_sqlite::rusqlite::{OptionalExtension, params};
use std::{collections::HashMap, net::IpAddr, sync::Mutex};

const PREFIX: &str = "brd_";
const KEY_LEN: usize = PREFIX.len() + 64;
pub const MAX_KEYS: i64 = 10;

/// Wrong keys from one address before it is shut out, and for how long.
const WRONG_TRIES: u32 = 10;
const WRONG_WINDOW: i64 = 900;
/// Requests one key may make each minute.
const PER_MINUTE: u32 = 120;

/// (id, label, what it allows), in the order the form lists them.
pub const SCOPES: &[(&str, &str, &str)] = &[
    ("read", "Read", "List and read posts, projects, drafts and the media library."),
    ("write", "Write drafts", "Create drafts and edit them. Published posts stay untouched."),
    ("upload", "Upload photos", "Add images to the media library and set their alt text."),
    ("publish", "Publish", "Publish, unpublish, edit what is already live, and add photos to the gallery."),
    ("comments", "Moderate comments", "Read comments with their e-mail addresses, approve, reject and delete them."),
];

pub const LIFETIMES: &[(i64, &str)] = &[(1, "1 day"), (7, "7 days"), (30, "30 days"), (90, "90 days"), (365, "1 year")];

/// A key that passed every check on this request.
pub struct Key {
    pub name: String,
    scopes: Vec<String>,
}

impl Key {
    pub fn can(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
    }

    pub fn actor(&self, ip: IpAddr) -> Actor {
        Actor { ip, device: format!("API key: {}", self.name) }
    }
}

pub enum Refusal {
    /// No key was sent at all.
    Missing,
    Wrong,
    /// This address sent too many wrong keys.
    Blocked,
    /// The key is fine but has made too many requests this minute.
    Busy,
}

/// Requests per key in the current minute.
#[derive(Default)]
pub struct Rate(Mutex<HashMap<i64, (u32, i64)>>);

impl Rate {
    fn allow(&self, id: i64) -> bool {
        let now = util::now();
        let mut map = self.0.lock().unwrap();
        map.retain(|_, (_, start)| now - *start < 60);
        let entry = map.entry(id).or_insert((0, now));
        entry.0 += 1;
        entry.0 <= PER_MINUTE
    }
}

fn hash(key: &str) -> String {
    util::sha256_hex(&[b"apikey:", key.as_bytes()])
}

fn bearer(headers: &HeaderMap) -> Option<&str> {
    let value = headers.get(header::AUTHORIZATION)?.to_str().ok()?;
    let (scheme, token) = value.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then_some(token.trim())
}

fn well_formed(key: &str) -> bool {
    key.len() == KEY_LEN && key.strip_prefix(PREFIX).is_some_and(|rest| rest.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Checks the `Authorization: Bearer` header. Cookies are never looked at, so a browser
/// that happens to be signed in can't be tricked into acting through this door.
pub async fn authenticate(app: &AppState, headers: &HeaderMap, ip: IpAddr) -> Result<Key, Refusal> {
    if app.limiter.blocked("apikey", ip, WRONG_TRIES, WRONG_WINDOW) {
        return Err(Refusal::Blocked);
    }
    let Some(given) = bearer(headers) else { return Err(Refusal::Missing) };
    let found = if well_formed(given) {
        let (key_hash, seen_ip) = (hash(given), ip.to_string());
        app.db
            .run(move |c| {
                let now = util::now();
                let row: Option<(i64, String, String, i64)> = c
                    .prepare_cached(
                        "SELECT id, name, scopes, last_used_at FROM api_keys WHERE key_hash = ?1 AND revoked_at = 0 AND expires_at > ?2",
                    )?
                    .query_row(params![key_hash, now], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                    .optional()?;
                if let Some((id, _, _, used)) = &row
                    && now - used >= 60
                {
                    c.execute("UPDATE api_keys SET last_used_at = ?1, last_used_ip = ?2 WHERE id = ?3", params![now, seen_ip, id])?;
                }
                Ok(row)
            })
            .await
            .map_err(|_| Refusal::Wrong)?
    } else {
        None
    };
    let Some((id, name, scopes, _)) = found else {
        wrong_key(app, ip).await;
        return Err(Refusal::Wrong);
    };
    if !app.key_rate.allow(id) {
        return Err(Refusal::Busy);
    }
    Ok(Key { name, scopes: scopes.split(' ').map(str::to_string).collect() })
}

/// Counts a wrong key. The one that uses up the allowance is logged and e-mailed.
async fn wrong_key(app: &AppState, ip: IpAddr) {
    let tries = app.limiter.record("apikey", ip, WRONG_WINDOW);
    auth::log_event("key_refused", ip, "");
    if tries == WRONG_TRIES {
        auth::log_event("key_locked", ip, "");
        let who = Actor { ip, device: "API".into() };
        let _ = auth::record(app, &who, "key_locked", "Ten wrong keys, blocked for 15 minutes").await;
        mail::keys_blocked(app, ip);
    }
}

pub struct Made {
    pub name: String,
    /// The key itself. This is the only time it exists outside the caller's hands.
    pub key: String,
}

pub fn clean_name(name: &str) -> String {
    name.trim().chars().filter(|c| !c.is_control()).take(40).collect()
}

/// The permission ids from `picked` that exist, in the standard order.
pub fn clean_scopes(picked: &[String]) -> Vec<&'static str> {
    SCOPES.iter().map(|s| s.0).filter(|id| picked.iter().any(|p| p == id)).collect()
}

pub fn scope_labels(scopes: &str) -> String {
    let labels: Vec<&str> = SCOPES.iter().filter(|s| scopes.split(' ').any(|have| have == s.0)).map(|s| s.1).collect();
    labels.join(", ")
}

pub async fn create(app: &AppState, name: String, scopes: Vec<&'static str>, days: i64) -> Result<Made, AppError> {
    let key = format!("{PREFIX}{}", util::random_token());
    let (key_hash, hint) = (hash(&key), key[key.len() - 4..].to_string());
    let (stored_name, joined) = (name.clone(), scopes.join(" "));
    app.db
        .run(move |c| {
            let now = util::now();
            c.execute(
                "INSERT INTO api_keys (name, hint, key_hash, scopes, created_at, expires_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![stored_name, hint, key_hash, joined, now, now + days * 86_400],
            )?;
            Ok(())
        })
        .await?;
    Ok(Made { name, key })
}

pub struct Listed {
    pub id: i64,
    pub name: String,
    pub hint: String,
    pub scopes: String,
    pub created: String,
    pub expires: String,
    pub used: String,
    pub used_ip: String,
    /// `active`, `expired` or `revoked`.
    pub state: &'static str,
}

impl Listed {
    pub fn is_active(&self) -> bool {
        self.state == "active"
    }
}

pub async fn active_count(app: &AppState) -> Result<i64, AppError> {
    app.db
        .run(|c| Ok(c.query_row("SELECT count(*) FROM api_keys WHERE revoked_at = 0 AND expires_at > ?1", [util::now()], |r| r.get(0))?))
        .await
}

/// Every key, working ones first. Dead keys drop off the list a month after they stopped working.
pub async fn list(app: &AppState) -> Result<Vec<Listed>, AppError> {
    let offset = app.site().utc_offset;
    app.db
        .run(move |c| {
            let now = util::now();
            c.execute("DELETE FROM api_keys WHERE (revoked_at > 0 AND revoked_at < ?1) OR expires_at < ?1", [now - 30 * 86_400])?;
            let mut stmt = c.prepare_cached(
                "SELECT id, name, hint, scopes, created_at, expires_at, last_used_at, last_used_ip, revoked_at FROM api_keys \
                 ORDER BY (revoked_at = 0 AND expires_at > ?1) DESC, created_at DESC, id DESC",
            )?;
            let rows = stmt.query_map([now], |r| {
                let scopes: String = r.get(3)?;
                let (expires, used, revoked): (i64, i64, i64) = (r.get(5)?, r.get(6)?, r.get(8)?);
                Ok(Listed {
                    id: r.get(0)?,
                    name: r.get(1)?,
                    hint: r.get(2)?,
                    scopes: scope_labels(&scopes),
                    created: util::date_long(r.get(4)?, offset),
                    expires: util::date_long(expires, offset),
                    used: if used == 0 { "Never".into() } else { util::ago(used, now, offset) },
                    used_ip: r.get(7)?,
                    state: if revoked > 0 {
                        "revoked"
                    } else if expires <= now {
                        "expired"
                    } else {
                        "active"
                    },
                })
            })?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
}

/// Stops one key working and returns its name, or `None` when it wasn't a working key.
pub async fn revoke(app: &AppState, id: i64) -> Result<Option<String>, AppError> {
    app.db
        .run(move |c| {
            let name: Option<String> =
                c.query_row("SELECT name FROM api_keys WHERE id = ?1 AND revoked_at = 0", [id], |r| r.get(0)).optional()?;
            c.execute("UPDATE api_keys SET revoked_at = ?1 WHERE id = ?2 AND revoked_at = 0", params![util::now(), id])?;
            Ok(name)
        })
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_right_shape_reaches_the_database() {
        assert!(well_formed(&format!("brd_{}", "a".repeat(64))));
        assert!(!well_formed(&format!("brd_{}", "a".repeat(63))));
        assert!(!well_formed(&format!("brd_{}", "g".repeat(64))));
        assert!(!well_formed(&"a".repeat(68)));
    }

    #[test]
    fn unknown_permissions_are_dropped() {
        let picked = vec!["publish".to_string(), "settings".to_string(), "read".to_string()];
        assert_eq!(clean_scopes(&picked), ["read", "publish"]);
        assert_eq!(scope_labels("read publish"), "Read, Publish");
    }

    #[test]
    fn a_key_is_slowed_after_its_minute_is_used_up() {
        let rate = Rate::default();
        assert!((0..PER_MINUTE).all(|_| rate.allow(7)));
        assert!(!rate.allow(7));
        assert!(rate.allow(8));
    }
}
