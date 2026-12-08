use super::{
    TONES,
    media::{MEDIA_COLS, MEDIA_WIDTH, Media},
};
use crate::util;
use r2d2_sqlite::rusqlite::{self, Connection, OptionalExtension, Row, params};

const POST_COLS: &str = "p.id, p.kind, p.slug, p.title, p.summary, p.status, p.published_at, p.role, p.client, p.year, p.link, \
     p.comments_open, p.updated_at, (SELECT group_concat(t.name, char(31) ORDER BY t.name) FROM post_tags t WHERE t.post_id = p.id), \
     p.author_id, coalesce(u.name, ''), coalesce(u.slug, ''), p.lang, \
     (SELECT t.id || char(31) || t.lang || char(31) || t.kind || char(31) || t.slug || char(31) || \
      (t.status = 'published' AND t.published_at <= CAST(strftime('%s', 'now') AS INTEGER)) || char(31) || t.title \
      FROM posts t WHERE t.id = p.twin_id)";
const POST_WIDTH: usize = 19;
const POST_FROM: &str = "posts p LEFT JOIN users u ON u.id = p.author_id LEFT JOIN media m ON m.id = p.thumb_id";
const LIVE: &str = "p.status = 'published' AND p.published_at <= ?1";
/// True for the half of a translated pair that lists leave out: the one not in the site's
/// language, or the newer one when neither is. `?1` is now and `?2` the site's language.
pub const SECOND_HALF: &str = "EXISTS (SELECT 1 FROM posts t WHERE t.id = p.twin_id AND t.status = 'published' AND t.published_at <= ?1 \
     AND p.lang NOT IN ('', ?2) AND (t.lang IN ('', ?2) OR t.id < p.id))";

/// The languages a post can be written in.
pub const LANGS: [(&str, &str); 2] = [("en", "English"), ("id", "Bahasa Indonesia")];

pub fn lang_name(code: &str) -> &'static str {
    LANGS.iter().find(|l| l.0 == code).map_or("English", |l| l.1)
}

/// The two-letter code posts are compared by: "en-GB" and "EN" both count as "en".
pub fn lang_code(tag: &str) -> String {
    tag.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase()
}

/// The same post in the other language.
#[derive(Clone)]
pub struct Twin {
    pub id: i64,
    pub lang: String,
    pub kind: String,
    pub slug: String,
    pub title: String,
    pub live: bool,
}

impl Twin {
    pub fn url(&self) -> String {
        format!("/{}/{}", self.kind, self.slug)
    }

    /// The link to this version, written in its own language.
    pub fn invitation(&self) -> &'static str {
        if self.lang == "id" { "Baca dalam Bahasa Indonesia" } else { "Read in English" }
    }
}

#[derive(Clone)]
pub struct Tag {
    pub name: String,
    pub slug: String,
}

/// Tags as typed, comma separated. Duplicates and blanks are dropped; at most 12 are kept.
pub fn parse_tags(input: &str) -> Vec<Tag> {
    let mut tags: Vec<Tag> = Vec::new();
    for name in input.split(',').map(str::trim).filter(|n| !n.is_empty()) {
        let name: String = name.chars().take(40).collect();
        let slug = util::slugify(&name);
        if !tags.iter().any(|t| t.slug == slug) && tags.len() < 12 {
            tags.push(Tag { name, slug });
        }
    }
    tags
}

#[derive(Clone)]
pub struct Post {
    pub id: i64,
    pub kind: String,
    pub slug: String,
    pub title: String,
    pub summary: String,
    pub body_md: String,
    pub body_html: String,
    pub status: String,
    pub published_at: Option<i64>,
    pub role: String,
    pub client: String,
    pub year: String,
    pub link: String,
    pub comments_open: bool,
    pub updated_at: i64,
    pub tags: Vec<Tag>,
    pub author_id: i64,
    pub author_name: String,
    pub author_slug: String,
    /// "en" or "id"; empty on posts written before languages were kept, which follow the site.
    pub lang: String,
    pub twin: Option<Twin>,
    pub thumb: Option<Media>,
    pub date: String,
    pub date_iso: String,
    pub minutes: usize,
}

impl Post {
    fn from_row(row: &Row, with_body: bool) -> rusqlite::Result<Self> {
        let media_at = if with_body { POST_WIDTH + 2 } else { POST_WIDTH };
        let tags: Option<String> = row.get(13)?;
        Ok(Self {
            id: row.get(0)?,
            kind: row.get(1)?,
            slug: row.get(2)?,
            title: row.get(3)?,
            summary: row.get(4)?,
            status: row.get(5)?,
            published_at: row.get(6)?,
            role: row.get(7)?,
            client: row.get(8)?,
            year: row.get(9)?,
            link: row.get(10)?,
            comments_open: row.get(11)?,
            updated_at: row.get(12)?,
            tags: tags
                .map(|t| t.split('\u{1f}').map(|name| Tag { slug: util::slugify(name), name: name.to_string() }).collect())
                .unwrap_or_default(),
            author_id: row.get(14)?,
            author_name: row.get(15)?,
            author_slug: row.get(16)?,
            lang: row.get(17)?,
            twin: row.get::<_, Option<String>>(18)?.and_then(|t| {
                let mut f = t.splitn(6, '\u{1f}');
                Some(Twin {
                    id: f.next()?.parse().ok()?,
                    lang: f.next()?.to_string(),
                    kind: f.next()?.to_string(),
                    slug: f.next()?.to_string(),
                    live: f.next()? == "1",
                    title: f.next()?.to_string(),
                })
            }),
            body_md: if with_body { row.get(POST_WIDTH)? } else { String::new() },
            body_html: if with_body { row.get(POST_WIDTH + 1)? } else { String::new() },
            thumb: Media::from_row(row, media_at)?,
            date: String::new(),
            date_iso: String::new(),
            minutes: 0,
        })
    }

    fn dated(mut self, offset: i64) -> Self {
        let ts = self.published_at.unwrap_or(self.updated_at);
        self.date = util::date_long(ts, offset);
        self.date_iso = util::rfc3339(ts);
        self.minutes = (self.body_md.split_whitespace().count() / 220).max(1);
        self
    }

    pub fn is_blog(&self) -> bool {
        self.kind == "blog"
    }

    pub fn is_published(&self) -> bool {
        self.status == "published"
    }

    pub fn url(&self) -> String {
        format!("/{}/{}", self.kind, self.slug)
    }

    pub fn author_url(&self) -> String {
        format!("/author/{}", self.author_slug)
    }

    pub fn updated_iso(&self) -> String {
        util::rfc3339(self.updated_at.max(self.published_at.unwrap_or(0)))
    }

    pub fn is_scheduled(&self) -> bool {
        self.is_published() && self.published_at.is_some_and(|t| t > util::now())
    }

    pub fn status_label(&self) -> &'static str {
        match (self.is_published(), self.is_scheduled()) {
            (true, true) => "Scheduled",
            (true, false) => "Published",
            _ => "Draft",
        }
    }

    /// The language this post is in, given the site's.
    pub fn language(&self, site: &str) -> String {
        if self.lang.is_empty() { lang_code(site) } else { self.lang.clone() }
    }

    /// The other language's version, once readers can open it.
    pub fn live_twin(&self) -> Option<&Twin> {
        self.twin.as_ref().filter(|t| t.live)
    }

    pub fn tone(&self) -> &'static str {
        TONES[self.id.rem_euclid(5) as usize]
    }

    pub fn kind_label(&self) -> &'static str {
        kind_label(&self.kind)
    }

    pub fn work_meta(&self) -> String {
        [self.year.as_str(), self.role.as_str()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" · ")
    }

    pub fn tags_text(&self) -> String {
        self.tags.iter().map(|t| t.name.as_str()).collect::<Vec<_>>().join(", ")
    }
}

pub fn kind_label(kind: &str) -> &'static str {
    if kind == "work" { "Work" } else { "Blog" }
}

fn listing(conn: &Connection, tail: &str, args: &[&dyn rusqlite::ToSql], offset: i64) -> rusqlite::Result<Vec<Post>> {
    let sql = format!("SELECT {POST_COLS}, {MEDIA_COLS} FROM {POST_FROM} {tail}");
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(args, |r| Post::from_row(r, false))?;
    rows.map(|p| p.map(|p| p.dated(offset))).collect()
}

/// Live posts of one kind, newest first. A translated pair is listed once, in the site's language.
pub fn published(conn: &Connection, kind: &str, lang: &str, limit: i64, skip: i64, offset: i64) -> rusqlite::Result<Vec<Post>> {
    let tail = format!("WHERE {LIVE} AND NOT {SECOND_HALF} AND p.kind = ?3 ORDER BY p.published_at DESC, p.id DESC LIMIT ?4 OFFSET ?5");
    listing(conn, &tail, params![util::now(), lang_code(lang), kind, limit, skip], offset)
}

pub fn published_count(conn: &Connection, kind: &str, lang: &str) -> rusqlite::Result<i64> {
    conn.query_row(
        &format!("SELECT count(*) FROM posts p WHERE {LIVE} AND NOT {SECOND_HALF} AND p.kind = ?3"),
        params![util::now(), lang_code(lang), kind],
        |r| r.get(0),
    )
}

/// Up to three live posts to read next: those sharing the most tags, in the same language.
/// The flag is false when nothing shares a tag and the newest posts stand in.
pub fn related(conn: &Connection, post: &Post, lang: &str, offset: i64) -> rusqlite::Result<(Vec<Post>, bool)> {
    const SHARED: &str = "(SELECT count(*) FROM post_tags a JOIN post_tags b ON b.slug = a.slug WHERE a.post_id = p.id AND b.post_id = ?3)";
    let same = "p.kind = ?2 AND p.id <> ?3 AND p.id IS NOT ?4 AND CASE p.lang WHEN '' THEN ?5 ELSE p.lang END = ?6";
    let twin = post.twin.as_ref().map(|t| t.id);
    let args = params![util::now(), post.kind, post.id, twin, lang_code(lang), post.language(lang)];
    let tail = format!("WHERE {LIVE} AND {same} AND {SHARED} > 0 ORDER BY {SHARED} DESC, p.published_at DESC, p.id DESC LIMIT 3");
    let by_tag = listing(conn, &tail, args, offset)?;
    if !by_tag.is_empty() {
        return Ok((by_tag, true));
    }
    let tail = format!("WHERE {LIVE} AND {same} ORDER BY p.published_at DESC, p.id DESC LIMIT 3");
    Ok((listing(conn, &tail, args, offset)?, false))
}

pub fn published_tagged(conn: &Connection, tag: &str, offset: i64) -> rusqlite::Result<Vec<Post>> {
    let tail = format!(
        "WHERE {LIVE} AND EXISTS (SELECT 1 FROM post_tags t WHERE t.post_id = p.id AND t.slug = ?2) \
         ORDER BY p.published_at DESC, p.id DESC LIMIT 200"
    );
    listing(conn, &tail, params![util::now(), tag], offset)
}

pub fn published_by(conn: &Connection, author: i64, offset: i64) -> rusqlite::Result<Vec<Post>> {
    let tail = format!("WHERE {LIVE} AND p.author_id = ?2 ORDER BY p.published_at DESC, p.id DESC LIMIT 200");
    listing(conn, &tail, params![util::now(), author], offset)
}

/// Every post of one kind for the admin list. `only` narrows it to one author's own.
pub fn all_posts(conn: &Connection, kind: &str, only: Option<i64>, offset: i64) -> rusqlite::Result<Vec<Post>> {
    let tail = "WHERE p.kind = ?1 AND (?2 IS NULL OR p.author_id = ?2) \
                ORDER BY p.status = 'published', coalesce(p.published_at, p.updated_at) DESC, p.id DESC";
    listing(conn, tail, params![kind, only], offset)
}

pub fn drafts(conn: &Connection, only: Option<i64>, offset: i64) -> rusqlite::Result<Vec<Post>> {
    let tail = "WHERE p.status = 'draft' AND (?1 IS NULL OR p.author_id = ?1) ORDER BY p.updated_at DESC LIMIT 8";
    listing(conn, tail, params![only], offset)
}

/// Posts set to go live later, soonest first.
pub fn scheduled(conn: &Connection, only: Option<i64>, offset: i64) -> rusqlite::Result<Vec<Post>> {
    let tail = "WHERE p.status = 'published' AND p.published_at > ?1 AND (?2 IS NULL OR p.author_id = ?2) ORDER BY p.published_at LIMIT 8";
    listing(conn, tail, params![util::now(), only], offset)
}

fn one(conn: &Connection, filter: &str, args: &[&dyn rusqlite::ToSql], offset: i64) -> rusqlite::Result<Option<Post>> {
    let sql = format!("SELECT {POST_COLS}, p.body_md, p.body_html, {MEDIA_COLS} FROM {POST_FROM} WHERE {filter}");
    let post = conn.prepare_cached(&sql)?.query_row(args, |r| Post::from_row(r, true)).optional()?;
    Ok(post.map(|p| p.dated(offset)))
}

pub fn post_by_slug(conn: &Connection, kind: &str, slug: &str, offset: i64) -> rusqlite::Result<Option<Post>> {
    one(conn, "p.kind = ?1 AND p.slug = ?2", params![kind, slug], offset)
}

pub fn post_by_id(conn: &Connection, id: i64, offset: i64) -> rusqlite::Result<Option<Post>> {
    one(conn, "p.id = ?1", params![id], offset)
}

pub fn post_media(conn: &Connection, post_id: i64) -> rusqlite::Result<Vec<Media>> {
    let sql =
        format!("SELECT {MEDIA_COLS} FROM post_media pm JOIN media m ON m.id = pm.media_id WHERE pm.post_id = ?1 ORDER BY pm.position");
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([post_id], |r| Media::from_row(r, 0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().flatten().collect())
}

pub fn set_tags(conn: &Connection, post_id: i64, tags: &[Tag]) -> rusqlite::Result<()> {
    conn.execute("DELETE FROM post_tags WHERE post_id = ?1", [post_id])?;
    for tag in tags {
        conn.execute("INSERT OR IGNORE INTO post_tags (post_id, slug, name) VALUES (?1, ?2, ?3)", params![post_id, tag.slug, tag.name])?;
    }
    Ok(())
}

/// The name a tag is shown under, taken from its most recent live post.
pub fn tag_name(conn: &Connection, slug: &str) -> rusqlite::Result<Option<String>> {
    conn.query_row(
        &format!("SELECT t.name FROM post_tags t JOIN posts p ON p.id = t.post_id WHERE t.slug = ?2 AND {LIVE} ORDER BY p.published_at DESC LIMIT 1"),
        params![util::now(), slug],
        |r| r.get(0),
    )
    .optional()
}

pub struct Hit {
    pub post: Post,
    /// Matching text with the hits wrapped in `<mark>`, already escaped.
    pub snippet: String,
}

/// Turns what a visitor typed into an FTS5 query: every word must match, the last as a prefix.
/// Punctuation is dropped so nothing typed can reach the query syntax.
pub fn fts_query(input: &str) -> Option<String> {
    let words: Vec<String> = input
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(8)
        .map(|w| format!("\"{}\"", w.chars().take(40).collect::<String>()))
        .collect();
    if words.is_empty() {
        return None;
    }
    Some(format!("{}*", words.join(" ")))
}

pub fn search(conn: &Connection, query: &str, offset: i64) -> rusqlite::Result<Vec<Hit>> {
    let sql = format!(
        "SELECT {POST_COLS}, {MEDIA_COLS}, snippet(posts_fts, -1, char(2), char(3), ' … ', 26) \
         FROM posts_fts JOIN posts p ON p.id = posts_fts.rowid LEFT JOIN users u ON u.id = p.author_id \
         LEFT JOIN media m ON m.id = p.thumb_id \
         WHERE posts_fts MATCH ?2 AND {LIVE} ORDER BY rank LIMIT 30"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map(params![util::now(), query], |r| {
        let raw: String = r.get(POST_WIDTH + MEDIA_WIDTH)?;
        // The index holds raw Markdown; its punctuation is noise in a result line.
        let snippet = util::xml_escape(&raw.replace(['`', '*', '#'], "")).replace('\u{2}', "<mark>").replace('\u{3}', "</mark>");
        Ok(Hit { post: Post::from_row(r, false)?, snippet })
    })?;
    rows.map(|h| h.map(|h| Hit { post: h.post.dated(offset), snippet: h.snippet })).collect()
}

/// A slug not used by another post of the same kind: `base`, then `base-2`, `base-3`.
pub fn free_slug(conn: &Connection, kind: &str, base: &str, own_id: i64) -> rusqlite::Result<String> {
    let mut candidate = base.to_string();
    let mut n = 1;
    loop {
        let taken: bool = conn.query_row(
            "SELECT EXISTS (SELECT 1 FROM posts WHERE kind = ?1 AND slug = ?2 AND id <> ?3)",
            params![kind, candidate, own_id],
            |r| r.get(0),
        )?;
        if !taken {
            return Ok(candidate);
        }
        n += 1;
        candidate = format!("{base}-{n}");
    }
}
