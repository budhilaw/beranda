use crate::{
    AppState,
    error::{AppError, ErrorNote},
    site::Site,
    util,
};
use askama::Template;
use axum::{
    extract::{Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::Next,
    response::{Html, IntoResponse, Response},
};
use std::sync::Arc;

pub struct Chrome {
    pub site: Arc<Site>,
    pub assets: String,
    pub base_url: String,
    pub nav: &'static str,
    pub title: String,
    pub description: String,
    pub path: String,
    pub image: Option<String>,
    pub year: i64,
}

impl Chrome {
    pub fn new(app: &AppState, nav: &'static str, title: &str, path: &str) -> Self {
        let site = app.site();
        let full_title = if title.is_empty() { site.name.clone() } else { format!("{title} | {}", site.name) };
        Self {
            description: site.description.clone(),
            year: util::year_of(util::now(), site.utc_offset),
            assets: app.assets.base.clone(),
            base_url: app.cfg.base_url.clone(),
            nav,
            title: full_title,
            path: path.to_string(),
            image: Some(
                site.share
                    .as_ref()
                    .map_or_else(|| format!("{}/share.png", app.cfg.base_url), |m| format!("{}{}", app.cfg.base_url, m.url())),
            ),
            site,
        }
    }

    pub fn describe(mut self, text: &str) -> Self {
        if !text.trim().is_empty() {
            self.description = text.trim().to_string();
        }
        self
    }

    /// A page's own image for link previews. Without one, the site-wide image stays.
    pub fn with_image(mut self, url: Option<String>) -> Self {
        if let Some(url) = url {
            self.image = Some(format!("{}{url}", self.base_url));
        }
        self
    }
}

pub fn page<T: Template>(template: T) -> Result<Response, AppError> {
    Ok(([(header::CACHE_CONTROL, "no-cache")], Html(template.render()?)).into_response())
}

pub fn page_with_status<T: Template>(status: StatusCode, template: T) -> Result<Response, AppError> {
    let mut res = page(template)?;
    *res.status_mut() = status;
    Ok(res)
}

#[derive(Template)]
#[template(path = "error.html")]
struct ErrorPage {
    c: Chrome,
    code: u16,
    heading: &'static str,
    detail: String,
}

pub async fn finish(State(app): State<AppState>, req: Request, next: Next) -> Response {
    let wants_json = req.headers().get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.starts_with("application/json"));
    let mut res = next.run(req).await;

    if let Some(note) = res.extensions_mut().remove::<ErrorNote>() {
        let status = res.status();
        res = if wants_json {
            (status, axum::Json(serde_json::json!({ "error": note.detail }))).into_response()
        } else {
            let c = Chrome::new(&app, "", note.title, "");
            let template = ErrorPage { c, code: status.as_u16(), heading: note.title, detail: note.detail };
            match template.render() {
                Ok(html) => (status, Html(html)).into_response(),
                Err(_) => (status, note.title).into_response(),
            }
        };
    }

    let h = res.headers_mut();
    h.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(header::REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    h.insert("permissions-policy", HeaderValue::from_static("camera=(), microphone=(), geolocation=()"));
    h.insert(header::CONTENT_SECURITY_POLICY, app.csp.clone());
    if app.cfg.secure_cookies() {
        h.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000"));
    }
    res
}
