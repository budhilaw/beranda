use crate::{
    media::{MID_EDGE, THUMB_EDGE},
    util,
};
use r2d2_sqlite::rusqlite::{self, Connection, OptionalExtension, Row};

pub(super) const MEDIA_COLS: &str = "m.id, m.kind, m.file, m.thumb, m.width, m.height, m.bytes, m.alt, m.original_name, m.mid, m.poster_id, \
     (SELECT poster.file FROM media poster WHERE poster.id = m.poster_id)";
pub(super) const MEDIA_WIDTH: usize = 12;

#[derive(Clone)]
pub struct Media {
    pub id: i64,
    pub kind: String,
    pub file: String,
    pub thumb: Option<String>,
    pub width: i64,
    pub height: i64,
    pub bytes: i64,
    pub alt: String,
    pub original_name: String,
    pub mid: Option<String>,
    pub poster_id: Option<i64>,
    pub poster: Option<String>,
}

impl Media {
    /// Reads a media row starting at `at`; `None` when the join found nothing.
    pub(super) fn from_row(row: &Row, at: usize) -> rusqlite::Result<Option<Self>> {
        let Some(id) = row.get::<_, Option<i64>>(at)? else { return Ok(None) };
        Ok(Some(Self {
            id,
            kind: row.get(at + 1)?,
            file: row.get(at + 2)?,
            thumb: row.get(at + 3)?,
            width: row.get::<_, Option<i64>>(at + 4)?.unwrap_or(0),
            height: row.get::<_, Option<i64>>(at + 5)?.unwrap_or(0),
            bytes: row.get(at + 6)?,
            alt: row.get(at + 7)?,
            original_name: row.get(at + 8)?,
            mid: row.get(at + 9)?,
            poster_id: row.get(at + 10)?,
            poster: row.get(at + 11)?,
        }))
    }

    pub fn is_video(&self) -> bool {
        self.kind == "video"
    }

    pub fn url(&self) -> String {
        format!("/media/{}", self.file)
    }

    /// Photos without transparency are stored as JPEG, so anything else may have a see-through background.
    pub fn is_cutout(&self) -> bool {
        !self.is_video() && !self.file.ends_with(".jpg")
    }

    pub fn thumb_url(&self) -> String {
        format!("/media/{}", self.thumb.as_deref().unwrap_or(&self.file))
    }

    pub fn poster_url(&self) -> Option<String> {
        self.poster.as_ref().map(|file| format!("/media/{file}"))
    }

    /// Thumbnails keep the aspect ratio, so their box follows the full image.
    pub fn thumb_width(&self) -> i64 {
        scaled(self.width, self.height, THUMB_EDGE).0
    }

    pub fn thumb_height(&self) -> i64 {
        scaled(self.width, self.height, THUMB_EDGE).1
    }

    /// Every stored size with its real width, for the browser to pick from.
    pub fn srcset(&self) -> String {
        srcset(&self.file, self.thumb.as_deref(), self.mid.as_deref(), self.width, self.height)
    }

    pub fn size_label(&self) -> String {
        util::human_bytes(self.bytes)
    }

    pub fn mime(&self) -> &'static str {
        crate::media::mime_for(&self.file)
    }
}

fn srcset(file: &str, thumb: Option<&str>, mid: Option<&str>, width: i64, height: i64) -> String {
    let Some(thumb) = thumb else { return String::new() };
    let mut out = format!("/media/{thumb} {}w", scaled(width, height, THUMB_EDGE).0);
    if let Some(mid) = mid {
        out.push_str(&format!(", /media/{mid} {}w", scaled(width, height, MID_EDGE).0));
    }
    if width > scaled(width, height, THUMB_EDGE).0 {
        out.push_str(&format!(", /media/{file} {width}w"));
    }
    out
}

pub fn scaled(w: i64, h: i64, edge: u32) -> (i64, i64) {
    let edge = i64::from(edge);
    let long = w.max(h);
    if long <= edge || long == 0 {
        return (w, h);
    }
    ((w * edge + long / 2) / long, (h * edge + long / 2) / long)
}

pub fn media_by_id(conn: &Connection, id: i64) -> rusqlite::Result<Option<Media>> {
    let sql = format!("SELECT {MEDIA_COLS} FROM media m WHERE m.id = ?1");
    Ok(conn.prepare_cached(&sql)?.query_row([id], |r| Media::from_row(r, 0)).optional()?.flatten())
}

pub fn media_library(conn: &Connection, limit: i64) -> rusqlite::Result<Vec<Media>> {
    let sql = format!("SELECT {MEDIA_COLS} FROM media m ORDER BY m.id DESC LIMIT ?1");
    let mut stmt = conn.prepare_cached(&sql)?;
    let rows = stmt.query_map([limit], |r| Media::from_row(r, 0))?;
    Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?.into_iter().flatten().collect())
}

pub struct ImageInfo {
    pub width: i64,
    pub height: i64,
    pub srcset: String,
}

/// What the Markdown renderer needs to know about an uploaded image, looked up by any of its file names.
pub fn image_info(conn: &Connection, name: &str) -> Option<ImageInfo> {
    let (file, thumb, mid, w, h): (String, Option<String>, Option<String>, i64, i64) = conn
        .prepare_cached("SELECT file, thumb, mid, width, height FROM media WHERE (file = ?1 OR thumb = ?1 OR mid = ?1) AND kind = 'image'")
        .ok()?
        .query_row([name], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)))
        .ok()?;
    if file == name {
        return Some(ImageInfo { width: w, height: h, srcset: srcset(&file, thumb.as_deref(), mid.as_deref(), w, h) });
    }
    let edge = if mid.as_deref() == Some(name) { MID_EDGE } else { THUMB_EDGE };
    let (width, height) = scaled(w, h, edge);
    Some(ImageInfo { width, height, srcset: String::new() })
}
