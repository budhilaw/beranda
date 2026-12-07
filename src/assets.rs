use crate::{AppState, error::AppError, util};
use axum::{
    body::Bytes,
    extract::{Path, State},
    http::header,
    response::{IntoResponse, Response},
};

macro_rules! font {
    ($name:literal) => {
        (concat!("fonts/", $name), "font/woff2", Bytes::from_static(include_bytes!(concat!("../assets/fonts/", $name))))
    };
}

/// CSS, JS and fonts compiled into the binary. The URL carries a hash of their contents,
/// so browsers can cache them forever and still pick up a new build at once.
pub struct Assets {
    pub base: String,
    files: Vec<(&'static str, &'static str, Bytes)>,
}

impl Assets {
    pub fn load() -> Self {
        let base_css = include_str!("../assets/base.css");
        let css = |extra: &str| Bytes::from(format!("{base_css}\n{extra}"));
        let files = vec![
            ("site.css", "text/css; charset=utf-8", css(include_str!("../assets/site.css"))),
            ("admin.css", "text/css; charset=utf-8", css(include_str!("../assets/admin.css"))),
            ("theme.js", "text/javascript; charset=utf-8", Bytes::from_static(include_bytes!("../assets/theme.js"))),
            ("site.js", "text/javascript; charset=utf-8", Bytes::from_static(include_bytes!("../assets/site.js"))),
            ("icons.svg", "image/svg+xml", Bytes::from_static(include_bytes!("../assets/icons.svg"))),
            ("turnstile.js", "text/javascript; charset=utf-8", Bytes::from_static(include_bytes!("../assets/turnstile.js"))),
            ("analytics.js", "text/javascript; charset=utf-8", Bytes::from_static(include_bytes!("../assets/analytics.js"))),
            ("admin.js", "text/javascript; charset=utf-8", Bytes::from_static(include_bytes!("../assets/admin.js"))),
            font!("literata-latin-500-normal.woff2"),
            font!("barlow-latin-400-normal.woff2"),
            font!("barlow-latin-400-italic.woff2"),
            font!("barlow-latin-600-normal.woff2"),
            font!("barlow-latin-700-normal.woff2"),
        ];
        let parts: Vec<&[u8]> = files.iter().map(|f| f.2.as_ref()).collect();
        let hash = util::sha256_hex(&parts);
        Self { base: format!("/assets/{}", &hash[..10]), files }
    }
}

pub async fn serve(State(app): State<AppState>, Path((_version, name)): Path<(String, String)>) -> Result<Response, AppError> {
    let (_, mime, body) = app.assets.files.iter().find(|f| f.0 == name).ok_or(AppError::NotFound)?;
    Ok(([(header::CONTENT_TYPE, *mime), (header::CACHE_CONTROL, "public, max-age=31536000, immutable")], body.clone()).into_response())
}
