use crate::error::AppError;
use r2d2_sqlite::{SqliteConnectionManager, rusqlite};
use rusqlite::Connection;
use std::path::Path;

const MIGRATIONS: &[&str] = &[
    include_str!("../migrations/001_init.sql"),
    include_str!("../migrations/002_more.sql"),
    include_str!("../migrations/003_activity.sql"),
    include_str!("../migrations/004_wib.sql"),
    include_str!("../migrations/005_storage.sql"),
    include_str!("../migrations/006_api_keys.sql"),
    include_str!("../migrations/007_authors.sql"),
    include_str!("../migrations/008_readers.sql"),
];

#[derive(Clone)]
pub struct Db(r2d2::Pool<SqliteConnectionManager>);

impl Db {
    pub fn open(path: &Path) -> anyhow::Result<Self> {
        // Small page cache per connection and no mmap: the whole pool stays within a few MB.
        let manager = SqliteConnectionManager::file(path).with_init(|c| {
            c.execute_batch(
                "PRAGMA journal_mode = WAL;
                 PRAGMA synchronous = NORMAL;
                 PRAGMA foreign_keys = ON;
                 PRAGMA busy_timeout = 5000;
                 PRAGMA cache_size = -1024;
                 PRAGMA temp_store = MEMORY;",
            )
        });
        let pool = r2d2::Pool::builder().max_size(4).min_idle(Some(1)).build(manager)?;
        migrate(&mut *pool.get()?)?;
        Ok(Self(pool))
    }

    pub async fn run<T, F>(&self, f: F) -> Result<T, AppError>
    where
        F: FnOnce(&mut Connection) -> Result<T, AppError> + Send + 'static,
        T: Send + 'static,
    {
        let pool = self.0.clone();
        tokio::task::spawn_blocking(move || {
            let mut conn = pool.get().map_err(|e| AppError::Internal(e.into()))?;
            f(&mut conn)
        })
        .await
        .map_err(|e| AppError::Internal(e.into()))?
    }
}

pub(crate) fn migrate(conn: &mut Connection) -> anyhow::Result<()> {
    let done: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(done as usize) {
        let tx = conn.transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", i as i64 + 1)?;
        tx.commit()?;
    }
    Ok(())
}
