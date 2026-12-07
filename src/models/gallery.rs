use super::media::{MEDIA_COLS, Media};
use r2d2_sqlite::rusqlite::{self, Connection};

pub struct GalleryItem {
    pub id: i64,
    pub caption: String,
    pub media: Media,
}

impl GalleryItem {
    /// A name for links to this photo: its caption, else its description, else its number.
    pub fn label(&self) -> String {
        [&self.caption, &self.media.alt].into_iter().find(|text| !text.is_empty()).cloned().unwrap_or_else(|| format!("Photo {}", self.id))
    }
}

pub fn gallery(conn: &Connection, limit: i64) -> rusqlite::Result<Vec<GalleryItem>> {
    let sql =
        format!("SELECT g.id, g.caption, {MEDIA_COLS} FROM gallery g JOIN media m ON m.id = g.media_id ORDER BY g.position, g.id LIMIT ?1");
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([limit], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, Media::from_row(r, 2)?)))?;
    let mut items = Vec::new();
    for row in rows {
        if let (id, caption, Some(media)) = row? {
            items.push(GalleryItem { id, caption, media });
        }
    }
    Ok(items)
}

pub fn gallery_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT count(*) FROM gallery g JOIN media m ON m.id = g.media_id", [], |r| r.get(0))
}
