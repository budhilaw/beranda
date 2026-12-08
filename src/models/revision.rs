use crate::util;
use r2d2_sqlite::rusqlite::{self, Connection, OptionalExtension, params};

/// Older versions kept for each post.
const KEPT: i64 = 50;

/// The words of a post at one moment.
#[derive(Clone, PartialEq, Default)]
pub struct Text {
    pub title: String,
    pub summary: String,
    pub body_md: String,
}

pub struct Revision {
    pub id: i64,
    pub when: String,
    pub when_iso: String,
    /// Who saved it; empty for an API key or an account since removed.
    pub who: String,
    pub words: usize,
    pub text: Text,
}

/// Keeps `text` as an older version of a post and drops the oldest past the limit.
pub fn keep_revision(conn: &Connection, post: i64, user: i64, saved_at: i64, text: &Text) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO revisions (post_id, user_id, saved_at, title, summary, body_md) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![post, user, saved_at, text.title, text.summary, text.body_md],
    )?;
    conn.execute(
        "DELETE FROM revisions WHERE post_id = ?1 AND id NOT IN (SELECT id FROM revisions WHERE post_id = ?1 ORDER BY id DESC LIMIT ?2)",
        params![post, KEPT],
    )?;
    Ok(())
}

fn revision_from(r: &rusqlite::Row, offset: i64) -> rusqlite::Result<Revision> {
    let at: i64 = r.get(1)?;
    let body_md: String = r.get(5)?;
    Ok(Revision {
        id: r.get(0)?,
        when: util::date_time(at, offset),
        when_iso: util::rfc3339(at),
        who: r.get(2)?,
        words: body_md.split_whitespace().count(),
        text: Text { title: r.get(3)?, summary: r.get(4)?, body_md },
    })
}

const REVISION_COLS: &str = "r.id, r.saved_at, coalesce(u.name, ''), r.title, r.summary, r.body_md FROM revisions r \
     LEFT JOIN users u ON u.id = r.user_id";

/// A post's older versions, newest first.
pub fn revisions(conn: &Connection, post: i64, offset: i64) -> rusqlite::Result<Vec<Revision>> {
    let mut stmt = conn.prepare_cached(&format!("SELECT {REVISION_COLS} WHERE r.post_id = ?1 ORDER BY r.id DESC"))?;
    let rows = stmt.query_map([post], |r| revision_from(r, offset))?;
    rows.collect()
}

pub fn revision(conn: &Connection, post: i64, id: i64, offset: i64) -> rusqlite::Result<Option<Revision>> {
    conn.prepare_cached(&format!("SELECT {REVISION_COLS} WHERE r.post_id = ?1 AND r.id = ?2"))?
        .query_row([post, id], |r| revision_from(r, offset))
        .optional()
}

pub fn revision_count(conn: &Connection, post: i64) -> rusqlite::Result<i64> {
    conn.query_row("SELECT count(*) FROM revisions WHERE post_id = ?1", [post], |r| r.get(0))
}

/// What the editor kept for one person on one post, with when. `post` is 0 for a post not saved yet.
pub fn autosave(conn: &Connection, user: i64, post: i64, kind: &str) -> rusqlite::Result<Option<(i64, Text)>> {
    conn.query_row(
        "SELECT saved_at, title, summary, body_md FROM autosaves WHERE user_id = ?1 AND post_id = ?2 AND kind = ?3",
        params![user, post, kind],
        |r| Ok((r.get(0)?, Text { title: r.get(1)?, summary: r.get(2)?, body_md: r.get(3)? })),
    )
    .optional()
}

pub fn keep_autosave(conn: &Connection, user: i64, post: i64, kind: &str, text: &Text) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO autosaves (user_id, post_id, kind, saved_at, title, summary, body_md) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
         ON CONFLICT (user_id, post_id, kind) DO UPDATE SET saved_at = excluded.saved_at, title = excluded.title, \
         summary = excluded.summary, body_md = excluded.body_md",
        params![user, post, kind, util::now(), text.title, text.summary, text.body_md],
    )?;
    Ok(())
}

pub fn drop_autosave(conn: &Connection, user: i64, post: i64, kind: &str) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM autosaves WHERE user_id = ?1 AND post_id = ?2 AND kind = ?3", params![user, post, kind])?;
    Ok(())
}

/// One line of a comparison: kept, added or removed.
#[derive(Debug, PartialEq)]
pub struct DiffLine {
    /// ' ' for a line both versions have, '+' for one only the newer has, '-' for one only the older has.
    pub kind: char,
    pub text: String,
}

/// Compares two texts line by line. `None` when either is too long to compare quickly.
pub fn diff_lines(old: &str, new: &str) -> Option<Vec<DiffLine>> {
    let (a, b): (Vec<&str>, Vec<&str>) = (old.lines().collect(), new.lines().collect());
    if a.len() > 1500 || b.len() > 1500 {
        return None;
    }
    // lcs[i][j] is the longest run of shared lines in a[i..] and b[j..].
    let width = b.len() + 1;
    let mut lcs = vec![0u16; (a.len() + 1) * width];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i * width + j] =
                if a[i] == b[j] { lcs[(i + 1) * width + j + 1] + 1 } else { lcs[(i + 1) * width + j].max(lcs[i * width + j + 1]) };
        }
    }
    let mut out = Vec::with_capacity(a.len().max(b.len()));
    let (mut i, mut j) = (0, 0);
    let line = |kind, text: &str| DiffLine { kind, text: text.to_string() };
    while i < a.len() && j < b.len() {
        if a[i] == b[j] {
            out.push(line(' ', a[i]));
            i += 1;
            j += 1;
        } else if lcs[(i + 1) * width + j] >= lcs[i * width + j + 1] {
            out.push(line('-', a[i]));
            i += 1;
        } else {
            out.push(line('+', b[j]));
            j += 1;
        }
    }
    out.extend(a[i..].iter().map(|t| line('-', t)));
    out.extend(b[j..].iter().map(|t| line('+', t)));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marks(old: &str, new: &str) -> String {
        diff_lines(old, new).unwrap().iter().map(|l| format!("{}{}", l.kind, l.text)).collect::<Vec<_>>().join("|")
    }

    #[test]
    fn a_comparison_marks_what_was_added_and_removed() {
        assert_eq!(marks("one\ntwo\nthree", "one\n2\nthree\nfour"), " one|-two|+2| three|+four");
        assert_eq!(marks("", "new"), "+new");
        assert_eq!(marks("gone", ""), "-gone");
        assert_eq!(marks("same", "same"), " same");
    }

    #[test]
    fn a_very_long_text_is_not_compared() {
        let long = "x\n".repeat(1501);
        assert!(diff_lines(&long, "x").is_none());
        assert!(diff_lines("x", &long).is_none());
    }
}
