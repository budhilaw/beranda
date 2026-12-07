use crate::{App, error::AppError, models, util};
use axum::extract::multipart::Field;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::jpeg::JpegEncoder, imageops::FilterType};
use r2d2_sqlite::rusqlite::params;
use std::{
    fs::File,
    io::BufWriter,
    path::{Path, PathBuf},
};
use tokio::io::AsyncWriteExt;

pub const LARGE_EDGE: u32 = 2000;
pub const MID_EDGE: u32 = 1200;
pub const THUMB_EDGE: u32 = 640;
const ICON_EDGE: u32 = 192;
const MAX_IMAGE_BYTES: u64 = 30 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq)]
enum Sniffed {
    Jpeg,
    Png,
    Webp,
    Mp4,
    Webm,
}

/// File type from the first bytes. The name and the browser's content type are not trusted.
fn sniff(head: &[u8]) -> Option<Sniffed> {
    match head {
        [0xff, 0xd8, 0xff, ..] => Some(Sniffed::Jpeg),
        [0x89, b'P', b'N', b'G', ..] => Some(Sniffed::Png),
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Some(Sniffed::Webp),
        [0x1a, 0x45, 0xdf, 0xa3, ..] => Some(Sniffed::Webm),
        // QuickTime (.mov) shares the container but most browsers won't play it.
        [_, _, _, _, b'f', b't', b'y', b'p', b, ..] if *b != b'q' => Some(Sniffed::Mp4),
        _ => None,
    }
}

pub fn mime_for(file: &str) -> &'static str {
    match file.rsplit('.').next() {
        Some("jpg") => "image/jpeg",
        Some("png") => "image/png",
        Some("webp") => "image/webp",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        _ => "application/octet-stream",
    }
}

pub async fn store(app: &App, mut field: Field<'_>) -> Result<models::Media, AppError> {
    let original_name: String = field.file_name().unwrap_or("").chars().take(200).collect();
    let stem = util::hex(&util::random_bytes::<8>());
    let tmp = app.cfg.tmp_dir().join(&stem);
    let _cleanup = RemoveOnDrop(tmp.clone());

    let mut out = tokio::fs::File::create(&tmp).await?;
    let mut head = Vec::with_capacity(16);
    let mut written: u64 = 0;
    while let Some(chunk) = field.chunk().await.map_err(|e| AppError::BadRequest(format!("The upload was cut off: {e}")))? {
        if head.len() < 16 {
            head.extend(chunk.iter().take(16 - head.len()));
        }
        written += chunk.len() as u64;
        if written > app.cfg.max_upload_bytes {
            return Err(too_large(app, &original_name));
        }
        out.write_all(&chunk).await?;
    }
    out.flush().await?;
    drop(out);
    keep(app, stem, tmp, original_name, &head, written).await
}

/// The same as `store`, for a file that arrived whole instead of as a form field.
pub async fn store_bytes(app: &App, name: &str, bytes: Vec<u8>) -> Result<models::Media, AppError> {
    let original_name: String = name.chars().filter(|c| !c.is_control()).take(200).collect();
    if bytes.len() as u64 > app.cfg.max_upload_bytes {
        return Err(too_large(app, &original_name));
    }
    let stem = util::hex(&util::random_bytes::<8>());
    let tmp = app.cfg.tmp_dir().join(&stem);
    let _cleanup = RemoveOnDrop(tmp.clone());
    tokio::fs::write(&tmp, &bytes).await?;
    let head = &bytes[..bytes.len().min(16)];
    keep(app, stem, tmp, original_name, head, bytes.len() as u64).await
}

fn too_large(app: &App, name: &str) -> AppError {
    AppError::BadRequest(format!("“{name}” is larger than the {} limit.", util::human_bytes(app.cfg.max_upload_bytes as i64)))
}

/// Checks what the temporary file really is, makes its sizes and adds it to the library.
async fn keep(app: &App, stem: String, tmp: PathBuf, original_name: String, head: &[u8], written: u64) -> Result<models::Media, AppError> {
    let kind = sniff(head).ok_or_else(|| {
        AppError::BadRequest(format!("“{original_name}” isn't a JPEG, PNG, WebP, MP4 or WebM file. Convert .mov and .heic first."))
    })?;

    let media_dir = app.cfg.media_dir();
    let (db_kind, file, thumb, mid, width, height) = match kind {
        Sniffed::Mp4 | Sniffed::Webm if !app.cfg.video_uploads => {
            return Err(AppError::BadRequest(format!(
                "“{original_name}” is a video, and video uploads are off. Put it on YouTube and paste the link on its own line in the post."
            )));
        }
        Sniffed::Mp4 | Sniffed::Webm => {
            let file = format!("{stem}.{}", if kind == Sniffed::Mp4 { "mp4" } else { "webm" });
            tokio::fs::rename(&tmp, media_dir.join(&file)).await?;
            ("video", file, None, None, None, None)
        }
        _ => {
            if written > MAX_IMAGE_BYTES {
                return Err(AppError::BadRequest(format!("“{original_name}” is over 30 MB, too large for an image.")));
            }
            // One image at a time: decoding is the only moment this server uses real memory.
            let _permit = app.image_gate.acquire().await.map_err(|e| AppError::Internal(e.into()))?;
            let (src, dir, stem2) = (tmp.clone(), media_dir.clone(), stem.clone());
            let done = tokio::task::spawn_blocking(move || process_image(&src, &dir, &stem2))
                .await
                .map_err(|e| AppError::Internal(e.into()))?
                .map_err(|e| AppError::BadRequest(format!("“{original_name}” couldn't be read as an image: {e}")))?;
            ("image", done.file, Some(done.thumb), done.mid, Some(done.width), Some(done.height))
        }
    };

    let bytes = tokio::fs::metadata(media_dir.join(&file)).await?.len() as i64;
    let made: Vec<String> = [Some(file.clone()), thumb.clone(), mid.clone()].into_iter().flatten().collect();
    push(app, made).await?;
    let row = (db_kind, file, thumb, mid, width, height, bytes, original_name);
    app.db
        .run(move |c| {
            c.execute(
                "INSERT INTO media (kind, file, thumb, mid, width, height, bytes, original_name, created_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![row.0, row.1, row.2, row.3, row.4, row.5, row.6, row.7, util::now()],
            )?;
            let id = c.last_insert_rowid();
            models::media_by_id(c, id)?.ok_or(AppError::NotFound)
        })
        .await
}

struct Processed {
    file: String,
    thumb: String,
    mid: Option<String>,
    width: u32,
    height: u32,
}

/// Re-encodes the upload at up to three sizes and drops the original, EXIF and GPS with it.
/// The full size stays JPEG so link previews can read it; the rest, and anything transparent, is WebP.
fn process_image(src: &Path, dir: &Path, stem: &str) -> anyhow::Result<Processed> {
    let mut img = decode(src)?;
    let alpha = img.color().has_alpha();
    if img.width().max(img.height()) > LARGE_EDGE {
        img = img.resize(LARGE_EDGE, LARGE_EDGE, FilterType::Lanczos3);
    }
    let long = img.width().max(img.height());

    let file = format!("{stem}.{}", if alpha { "webp" } else { "jpg" });
    if alpha {
        write_webp(&img, &dir.join(&file), 86.0)?;
    } else {
        let mut out = BufWriter::new(File::create(dir.join(&file))?);
        JpegEncoder::new_with_quality(&mut out, 84).encode_image(&img.to_rgb8())?;
    }

    let mid = if long > MID_EDGE {
        let name = format!("{stem}-m.webp");
        write_webp(&img.resize(MID_EDGE, MID_EDGE, FilterType::Lanczos3), &dir.join(&name), 80.0)?;
        Some(name)
    } else {
        None
    };
    let thumb = format!("{stem}-s.webp");
    let small = if long > THUMB_EDGE { img.resize(THUMB_EDGE, THUMB_EDGE, FilterType::Lanczos3) } else { img.clone() };
    write_webp(&small, &dir.join(&thumb), 78.0)?;
    Ok(Processed { file, thumb, mid, width: img.width(), height: img.height() })
}

fn decode(src: &Path) -> anyhow::Result<DynamicImage> {
    let mut reader = ImageReader::open(src)?.with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(12_000);
    limits.max_image_height = Some(12_000);
    limits.max_alloc = Some(256 * 1024 * 1024);
    reader.limits(limits);

    let mut decoder = reader.into_decoder()?;
    let orientation = decoder.orientation()?;
    let mut img = DynamicImage::from_decoder(decoder)?;
    img.apply_orientation(orientation);
    Ok(img)
}

fn write_webp(img: &DynamicImage, path: &Path, quality: f32) -> anyhow::Result<()> {
    let (w, h) = (img.width(), img.height());
    let bytes = if img.color().has_alpha() {
        webp::Encoder::from_rgba(&img.to_rgba8(), w, h).encode(quality).to_vec()
    } else {
        webp::Encoder::from_rgb(&img.to_rgb8(), w, h).encode(quality).to_vec()
    };
    Ok(std::fs::write(path, bytes)?)
}

/// A small square PNG of an uploaded image, for the browser tab and home-screen icon.
pub fn write_icon(src: &Path, dest: &Path) -> anyhow::Result<()> {
    let icon = decode(src)?.resize_to_fill(ICON_EDGE, ICON_EDGE, FilterType::Lanczos3);
    Ok(icon.save_with_format(dest, ImageFormat::Png)?)
}

/// Hands finished files to the photo bucket and takes them off the disk. Without a bucket they stay where they are.
pub async fn push(app: &App, names: Vec<String>) -> Result<(), AppError> {
    let (Some(s3), Some((bucket, _))) = (app.cfg.s3(), app.cfg.media_bucket().cloned()) else { return Ok(()) };
    let dir = app.cfg.media_dir();
    let sent = tokio::task::spawn_blocking(move || {
        let result = names.iter().try_for_each(|name| {
            let bytes = std::fs::read(dir.join(name)).map_err(|e| e.to_string())?;
            s3.put(&bucket, name, &bytes, mime_for(name), true)
        });
        for name in &names {
            let _ = std::fs::remove_file(dir.join(name));
        }
        result
    })
    .await
    .map_err(|e| AppError::Internal(e.into()))?;
    sent.map_err(|why| AppError::BadRequest(format!("The file couldn't be saved to storage, so nothing was added. Storage said: {why}")))
}

/// A local copy of a stored file to work on. In the tmp folder when it had to be fetched; the caller removes that one.
pub async fn local_copy(app: &App, name: &str) -> Result<(PathBuf, bool), AppError> {
    let (Some(s3), Some((bucket, _))) = (app.cfg.s3(), app.cfg.media_bucket().cloned()) else {
        return Ok((app.cfg.media_dir().join(name), false));
    };
    let to = app.cfg.tmp_dir().join(format!("fetch-{}", util::hex(&util::random_bytes::<8>())));
    let (key, path) = (name.to_string(), to.clone());
    tokio::task::spawn_blocking(move || s3.get(&bucket, &key).and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string())))
        .await
        .map_err(|e| AppError::Internal(e.into()))?
        .map_err(|why| AppError::Internal(anyhow::anyhow!("could not fetch {name} from storage: {why}")))?;
    Ok((to, true))
}

/// Removes stored files. From a bucket they first move to the private backup bucket, where
/// `backup::purge_trash` deletes them after 30 days, so a slip can still be undone.
pub async fn delete_names(app: &App, names: Vec<String>, keep_for_a_while: bool) {
    let (Some(s3), Some((bucket, _))) = (app.cfg.s3(), app.cfg.media_bucket().cloned()) else {
        for name in names {
            let _ = tokio::fs::remove_file(app.cfg.media_dir().join(name)).await;
        }
        return;
    };
    let holding = app.cfg.backup_bucket().filter(|_| keep_for_a_while).map(str::to_string);
    let (list, kept) = (names.clone(), holding.is_some());
    let _ = tokio::task::spawn_blocking(move || {
        for name in &list {
            let moved = match &holding {
                Some(to) => s3.copy(&bucket, name, to, &format!("deleted/{name}")),
                None => Ok(()),
            };
            if let Err(why) = moved.and_then(|()| s3.delete(&bucket, name)) {
                eprintln!("could not remove {name} from storage: {why}");
            }
        }
    })
    .await;
    if kept {
        let now = util::now();
        let _ = app
            .db
            .run(move |c| {
                for name in names {
                    c.execute("INSERT OR REPLACE INTO trash (file, deleted_at) VALUES (?1, ?2)", params![name, now])?;
                }
                Ok(())
            })
            .await;
    }
}

pub async fn delete_files(app: &App, media: &models::Media) {
    let names = [Some(media.file.clone()), media.thumb.clone(), media.mid.clone()].into_iter().flatten().collect();
    delete_names(app, names, true).await;
}

struct RemoveOnDrop(PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffing() {
        assert!(sniff(&[0xff, 0xd8, 0xff, 0xe0]) == Some(Sniffed::Jpeg));
        assert!(sniff(b"RIFF\0\0\0\0WEBPVP8 ") == Some(Sniffed::Webp));
        assert!(sniff(b"\0\0\0\x20ftypisom") == Some(Sniffed::Mp4));
        assert!(sniff(b"\0\0\0\x14ftypqt  ").is_none());
        assert!(sniff(b"<svg xmlns").is_none());
        assert!(sniff(b"GIF89a").is_none());
    }
}
