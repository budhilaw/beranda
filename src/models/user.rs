use super::media::{Media, media_by_id};
use crate::util;
use r2d2_sqlite::rusqlite::{self, Connection, OptionalExtension, Row};

/// An account that can sign in and write: the owner or an author.
#[derive(Clone)]
pub struct Author {
    pub id: i64,
    pub owner: bool,
    pub username: String,
    pub email: String,
    pub name: String,
    pub slug: String,
    pub bio: String,
    pub avatar: Option<Media>,
    /// False until an invited author opens their link and picks a password.
    pub joined: bool,
    pub two_step: bool,
    pub posts: i64,
}

const AUTHOR_SELECT: &str = "SELECT u.id, u.role, u.username, u.email, u.name, u.slug, u.bio, u.avatar_id, u.password_hash <> '', u.totp_on, \
     (SELECT count(*) FROM posts p WHERE p.author_id = u.id AND p.status = 'published' AND p.published_at <= ?1) FROM users u";

impl Author {
    fn from_row(conn: &Connection, row: &Row) -> rusqlite::Result<Self> {
        let avatar = match row.get::<_, Option<i64>>(7)? {
            Some(id) => media_by_id(conn, id)?.filter(|m| !m.is_video()),
            None => None,
        };
        Ok(Self {
            id: row.get(0)?,
            owner: row.get::<_, String>(1)? == "owner",
            username: row.get(2)?,
            email: row.get(3)?,
            name: row.get(4)?,
            slug: row.get(5)?,
            bio: row.get(6)?,
            avatar,
            joined: row.get(8)?,
            two_step: row.get(9)?,
            posts: row.get(10)?,
        })
    }

    pub fn url(&self) -> String {
        format!("/author/{}", self.slug)
    }

    pub fn initial(&self) -> String {
        self.name.chars().find(|c| c.is_alphanumeric()).map(|c| c.to_uppercase().to_string()).unwrap_or_default()
    }

    pub fn role_label(&self) -> &'static str {
        if self.owner { "Owner" } else { "Author" }
    }

    pub fn bio_paragraphs(&self) -> Vec<&str> {
        self.bio.split('\n').map(str::trim).filter(|l| !l.is_empty()).collect()
    }
}

pub fn authors(conn: &Connection) -> rusqlite::Result<Vec<Author>> {
    let mut stmt = conn.prepare_cached(&format!("{AUTHOR_SELECT} ORDER BY u.role = 'owner' DESC, u.name COLLATE NOCASE"))?;
    let mut rows = stmt.query([util::now()])?;
    let mut list = Vec::new();
    while let Some(row) = rows.next()? {
        list.push(Author::from_row(conn, row)?);
    }
    Ok(list)
}

fn one(conn: &Connection, filter: &str, arg: &dyn rusqlite::ToSql) -> rusqlite::Result<Option<Author>> {
    let mut stmt = conn.prepare_cached(&format!("{AUTHOR_SELECT} WHERE {filter}"))?;
    let now = util::now();
    let mut rows = stmt.query(rusqlite::params![now, arg])?;
    match rows.next()? {
        Some(row) => Ok(Some(Author::from_row(conn, row)?)),
        None => Ok(None),
    }
}

pub fn author_by_id(conn: &Connection, id: i64) -> rusqlite::Result<Option<Author>> {
    one(conn, "u.id = ?2", &id)
}

pub fn author_by_slug(conn: &Connection, slug: &str) -> rusqlite::Result<Option<Author>> {
    one(conn, "u.slug = ?2 AND u.slug <> ''", &slug)
}

/// More than one account means posts carry a byline.
pub fn author_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT count(*) FROM users", [], |r| r.get(0))
}

pub fn username_taken(conn: &Connection, username: &str, own_id: i64) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS (SELECT 1 FROM users WHERE username = ?1 AND id <> ?2)", rusqlite::params![username, own_id], |r| {
        r.get(0)
    })
}

pub fn email_taken(conn: &Connection, email: &str, own_id: i64) -> rusqlite::Result<bool> {
    if email.is_empty() {
        return Ok(false);
    }
    conn.query_row("SELECT EXISTS (SELECT 1 FROM users WHERE email = ?1 AND id <> ?2)", rusqlite::params![email, own_id], |r| r.get(0))
}

pub fn user_id_by_login(conn: &Connection, typed: &str) -> rusqlite::Result<Option<i64>> {
    conn.query_row(
        "SELECT id FROM users WHERE username = ?1 OR (email <> '' AND email = ?1) ORDER BY username = ?1 DESC LIMIT 1",
        [typed],
        |r| r.get(0),
    )
    .optional()
}
