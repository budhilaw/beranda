//! Database backups to the private bucket: on a schedule the owner picks in Settings, or on request.

use crate::{AppState, error::AppError, mail, s3::Object, site, util};
use r2d2_sqlite::rusqlite::{self, OptionalExtension};
use std::time::Duration;

/// Hours between backups the settings form offers. Zero is off.
pub const CHOICES: &[(i64, &str)] = &[(0, "Off"), (6, "Every 6 hours"), (12, "Every 12 hours"), (24, "Every day"), (168, "Every week")];
/// However short the retention, this many of the newest backups always stay.
const ALWAYS_KEPT: usize = 3;
const TRASH_DAYS: i64 = 30;
const PREFIX: &str = "db/";

pub struct Status {
    pub last: Option<String>,
    pub ok: bool,
    pub note: String,
    pub next: Option<String>,
}

fn setting(conn: &rusqlite::Connection, key: &str) -> rusqlite::Result<String> {
    Ok(conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0)).optional()?.unwrap_or_default())
}

pub async fn status(app: &AppState) -> Result<Status, AppError> {
    let site = app.site();
    let (at, ok, note) = app
        .db
        .run(|c| {
            Ok((setting(c, "backup_last_at")?.parse::<i64>().ok(), setting(c, "backup_last_ok")? == "1", setting(c, "backup_last_note")?))
        })
        .await?;
    let next = (site.backup_every > 0).then(|| match at {
        Some(at) if ok => util::date_time(at + site.backup_every * 3600, site.utc_offset),
        _ => "Within the hour".to_string(),
    });
    Ok(Status { last: at.map(|at| util::date_time(at, site.utc_offset)), ok, note, next })
}

/// When a backup named `db/beranda-YYYYMMDD-HHMMSS.db` was taken.
fn taken_at(key: &str) -> Option<i64> {
    let stamp = key.strip_prefix(PREFIX)?.strip_prefix("beranda-")?.strip_suffix(".db")?;
    let (day, time) = stamp.split_once('-')?;
    if day.len() != 8 || time.len() != 6 {
        return None;
    }
    let n = |text: &str| text.parse::<u32>().ok();
    let base = util::unix_from_civil(i64::from(n(&day[..4])?), n(&day[4..6])?, n(&day[6..])?, n(&time[..2])?, n(&time[2..4])?);
    Some(base + i64::from(n(&time[4..])?))
}

/// The keys retention would delete: older than `keep_days`, never the newest few.
fn expired(objects: &[Object], keep_days: i64, now: i64) -> Vec<String> {
    let mut dated: Vec<(i64, &str)> = objects.iter().filter_map(|o| Some((taken_at(&o.key)?, o.key.as_str()))).collect();
    dated.sort();
    let spare = dated.len().saturating_sub(ALWAYS_KEPT);
    dated[..spare].iter().filter(|(at, _)| now - at > keep_days * 86_400).map(|(_, key)| key.to_string()).collect()
}

pub struct Listed {
    pub when: String,
    pub size: String,
}

/// What is in the bucket now, newest first.
pub async fn listed(app: &AppState) -> Result<Vec<Listed>, String> {
    let (Some(s3), Some(bucket)) = (app.cfg.s3(), app.cfg.backup_bucket().map(str::to_string)) else { return Ok(Vec::new()) };
    let offset = app.site().utc_offset;
    let objects = tokio::task::spawn_blocking(move || s3.list(&bucket, PREFIX)).await.map_err(|e| e.to_string())??;
    let mut rows: Vec<(i64, Listed)> = objects
        .iter()
        .filter_map(|o| {
            let at = taken_at(&o.key)?;
            Some((at, Listed { when: util::date_time(at, offset), size: util::human_bytes(o.size) }))
        })
        .collect();
    rows.sort_by_key(|row| std::cmp::Reverse(row.0));
    Ok(rows.into_iter().map(|row| row.1).collect())
}

/// Copies the database to the bucket, then clears out what retention no longer wants. Returns a line for the status.
fn run_blocking(app: &AppState) -> Result<String, String> {
    let s3 = app.cfg.s3().ok_or("Storage isn't set up.")?;
    let bucket = app.cfg.backup_bucket().ok_or("There's no backup bucket.")?.to_string();
    let now = util::now();
    let copy = app.cfg.tmp_dir().join(format!("backup-{}.db", util::random_token()));
    let taken = (|| -> anyhow::Result<Vec<u8>> {
        let conn = rusqlite::Connection::open_with_flags(app.cfg.data_dir.join("beranda.db"), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        conn.execute("VACUUM INTO ?1", [copy.to_string_lossy()])?;
        Ok(std::fs::read(&copy)?)
    })();
    let _ = std::fs::remove_file(&copy);
    let bytes = taken.map_err(|e| format!("The database couldn't be copied: {e}"))?;

    let key = format!("{PREFIX}beranda-{}.db", util::stamp(now));
    s3.put(&bucket, &key, &bytes, "application/vnd.sqlite3", false)?;

    // Only after a new copy is safely up does anything old go.
    let mut removed = 0;
    for old in expired(&s3.list(&bucket, PREFIX)?, app.site().backup_keep, now) {
        s3.delete(&bucket, &old)?;
        removed += 1;
    }
    let size = util::human_bytes(bytes.len() as i64);
    Ok(if removed == 0 { size } else { format!("{size}, and {removed} old backup{} removed", if removed == 1 { "" } else { "s" }) })
}

/// Deleted photos wait in the backup bucket for 30 days, then go for good.
async fn purge_trash(app: &AppState) -> Result<(), AppError> {
    let (Some(s3), Some(bucket)) = (app.cfg.s3(), app.cfg.backup_bucket().map(str::to_string)) else { return Ok(()) };
    let before = util::now() - TRASH_DAYS * 86_400;
    let due: Vec<String> = app
        .db
        .run(move |c| {
            Ok(c.prepare("SELECT file FROM trash WHERE deleted_at < ?1")?.query_map([before], |r| r.get(0))?.collect::<Result<_, _>>()?)
        })
        .await?;
    for file in due {
        let (client_bucket, key) = (bucket.clone(), format!("deleted/{file}"));
        let s3 = s3.clone();
        match tokio::task::spawn_blocking(move || s3.delete(&client_bucket, &key)).await {
            Ok(Ok(())) => {
                app.db.run(move |c| Ok(c.execute("DELETE FROM trash WHERE file = ?1", [file])?)).await?;
            }
            Ok(Err(why)) => eprintln!("could not purge deleted/{file}: {why}"),
            Err(_) => {}
        }
    }
    Ok(())
}

/// Takes a backup now and records how it went. The error text is safe to show the owner.
pub async fn run(app: &AppState) -> Result<String, String> {
    let worker = app.clone();
    let result =
        tokio::task::spawn_blocking(move || run_blocking(&worker)).await.unwrap_or_else(|_| Err("The backup task stopped.".into()));
    let (ok, note) = match &result {
        Ok(note) => ("1", note.clone()),
        Err(why) => ("0", why.clone()),
    };
    let now = util::now().to_string();
    let saved = app
        .db
        .run(move |c| {
            let was_ok = setting(c, "backup_last_ok")? != "0";
            site::set(c, "backup_last_at", &now)?;
            site::set(c, "backup_last_ok", ok)?;
            site::set(c, "backup_last_note", &note)?;
            Ok(was_ok)
        })
        .await;
    if let (Err(why), Ok(true)) = (&result, saved) {
        // One e-mail when backups start failing, not one per retry.
        mail::backup_failed(app, why);
    }
    result
}

/// Starts a backup in the background and returns at once. False when one is already going.
pub fn spawn(app: &AppState, who: crate::auth::Actor) -> bool {
    use std::sync::atomic::Ordering;
    if app.backup_busy.swap(true, Ordering::SeqCst) {
        return false;
    }
    let app = app.clone();
    tokio::spawn(async move {
        let (event, note) = match run(&app).await {
            Ok(note) => ("backup_made", note),
            Err(why) => ("backup_failed", why),
        };
        let _ = crate::auth::record(&app, &who, event, &note).await;
        app.backup_busy.store(false, Ordering::SeqCst);
    });
    true
}

/// Seconds since the last backup that went through, if there was one.
pub async fn since_last_good(app: &AppState) -> Result<Option<i64>, AppError> {
    let (at, ok) = app.db.run(|c| Ok((setting(c, "backup_last_at")?.parse::<i64>().ok(), setting(c, "backup_last_ok")? == "1"))).await?;
    Ok(at.filter(|_| ok).map(|at| util::now() - at))
}

pub fn busy(app: &AppState) -> bool {
    app.backup_busy.load(std::sync::atomic::Ordering::SeqCst)
}

/// Checks once a minute whether a backup is due. A failed one is tried again after an hour.
pub fn start(app: AppState) {
    if app.cfg.backup_bucket().is_none() {
        return;
    }
    tokio::spawn(async move {
        let mut last_purge = 0;
        loop {
            tokio::time::sleep(Duration::from_secs(60)).await;
            let every = app.site().backup_every;
            let now = util::now();
            if every > 0 {
                let last = app
                    .db
                    .run(|c| Ok((setting(c, "backup_last_at")?.parse::<i64>().unwrap_or(0), setting(c, "backup_last_ok")? == "1")))
                    .await;
                if let Ok((at, ok)) = last {
                    let wait = if ok { every * 3600 } else { 3600 };
                    if now - at >= wait && !app.backup_busy.swap(true, std::sync::atomic::Ordering::SeqCst) {
                        if let Err(why) = run(&app).await {
                            eprintln!("scheduled backup failed: {why}");
                        }
                        app.backup_busy.store(false, std::sync::atomic::Ordering::SeqCst);
                    }
                }
            }
            if now - last_purge >= 86_400 {
                last_purge = now;
                if let Err(e) = purge_trash(&app).await {
                    eprintln!("could not clear old deleted photos: {e:?}");
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn object(key: &str) -> Object {
        Object { key: key.into(), size: 1 }
    }

    #[test]
    fn retention_keeps_recent_backups_and_always_the_newest_three() {
        let now = util::unix_from_civil(2026, 12, 31, 0, 0);
        let all: Vec<Object> = [
            "db/beranda-20261101-030000.db",
            "db/beranda-20261120-030000.db",
            "db/beranda-20261229-030000.db",
            "db/beranda-20261230-030000.db",
            "db/notes.txt",
        ]
        .iter()
        .map(|k| object(k))
        .collect();
        assert_eq!(expired(&all, 30, now), vec!["db/beranda-20261101-030000.db"]);
        assert_eq!(expired(&all, 1, now), vec!["db/beranda-20261101-030000.db"], "the newest three stay whatever the setting");
        assert!(expired(&all[..3], 1, now).is_empty());
        assert_eq!(taken_at("db/beranda-20261203-083715.db"), Some(util::unix_from_civil(2026, 12, 3, 8, 37) + 15));
    }
}
