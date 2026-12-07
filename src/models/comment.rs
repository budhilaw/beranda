use super::TONES;
use crate::util;
use r2d2_sqlite::rusqlite::{self, Connection, Row, params};

pub struct Comment {
    pub id: i64,
    pub author: String,
    pub email: String,
    pub body: String,
    pub status: String,
    pub ip_hash: String,
    pub date: String,
    pub date_iso: String,
    pub post_title: String,
    pub post_slug: String,
    /// The author page of the account this comment's e-mail belongs to, if any.
    pub author_slug: Option<String>,
}

impl Comment {
    pub fn paragraphs(&self) -> Vec<&str> {
        self.body.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect()
    }

    pub fn initial(&self) -> String {
        self.author.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()
    }

    pub fn tone(&self) -> &'static str {
        TONES[self.id.rem_euclid(5) as usize]
    }
}

fn comment_from_row(row: &Row, offset: i64) -> rusqlite::Result<Comment> {
    let ts: i64 = row.get(6)?;
    Ok(Comment {
        id: row.get(0)?,
        author: row.get(1)?,
        email: row.get(2)?,
        body: row.get(3)?,
        status: row.get(4)?,
        ip_hash: row.get(5)?,
        date: util::date_long(ts, offset),
        date_iso: util::rfc3339(ts),
        post_title: row.get(7)?,
        post_slug: row.get(8)?,
        author_slug: row.get(9)?,
    })
}

const COMMENT_SELECT: &str = "SELECT c.id, c.author, c.email, c.body, c.status, c.ip_hash, c.created_at, p.title, p.slug, \
     (SELECT u.slug FROM users u WHERE c.email <> '' AND u.email = c.email AND u.slug <> '' LIMIT 1) \
     FROM comments c JOIN posts p ON p.id = c.post_id";

pub fn approved_comments(conn: &Connection, post_id: i64, offset: i64) -> rusqlite::Result<Vec<Comment>> {
    let sql = format!("{COMMENT_SELECT} WHERE c.post_id = ?1 AND c.status = 'approved' ORDER BY c.created_at, c.id");
    let mut stmt = conn.prepare_cached(&sql)?;
    stmt.query_map([post_id], |r| comment_from_row(r, offset))?.collect()
}

pub fn comments_with_status(conn: &Connection, status: &str, limit: i64, offset: i64) -> rusqlite::Result<Vec<Comment>> {
    let sql = format!("{COMMENT_SELECT} WHERE c.status = ?1 ORDER BY c.created_at DESC, c.id DESC LIMIT ?2");
    let mut stmt = conn.prepare_cached(&sql)?;
    stmt.query_map(params![status, limit], |r| comment_from_row(r, offset))?.collect()
}

#[derive(Default, Clone, Copy)]
pub struct CommentCounts {
    pub pending: i64,
    pub approved: i64,
    pub rejected: i64,
}

pub fn comment_counts(conn: &Connection) -> rusqlite::Result<CommentCounts> {
    let mut counts = CommentCounts::default();
    let mut stmt = conn.prepare_cached("SELECT status, count(*) FROM comments GROUP BY status")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?;
    for row in rows {
        match row? {
            (s, n) if s == "pending" => counts.pending = n,
            (s, n) if s == "approved" => counts.approved = n,
            (_, n) => counts.rejected = n,
        }
    }
    Ok(counts)
}
