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
    pub footer_html: String,
    /// "article" on a post, "profile" on an author page, "website" elsewhere.
    pub og_type: &'static str,
    /// Structured data for search engines and answer engines, one JSON-LD object per entry.
    pub json_ld: Vec<String>,
    /// Published and changed times, on posts.
    pub times: Option<(String, String)>,
    pub author: Option<(String, String)>,
    pub tags: Vec<String>,
    /// A plain-text copy of this page, for tools that read Markdown.
    pub markdown: Option<String>,
    /// Keeps search engines away from thin or duplicate pages.
    pub noindex: bool,
    /// The analytics id for this page; empty on admin pages and when none is set.
    pub ga: String,
    pub prev: Option<String>,
    pub next: Option<String>,
    /// The page's language: the site's, or a post's own.
    pub lang: String,
    /// The same page in each language it exists in, for `hreflang`. Empty when there is one version.
    pub alternates: Vec<(String, String)>,
    /// The sign-up form's hidden fields, when readers can subscribe by e-mail.
    pub subscribe: Option<crate::subscribe::Stamp>,
}

impl Chrome {
    pub fn new(app: &AppState, nav: &'static str, title: &str, path: &str) -> Self {
        let site = app.site();
        let full_title = if title.is_empty() { site.name.clone() } else { format!("{title} | {}", site.name) };
        let year = util::year_of(util::now(), site.utc_offset);
        Self {
            description: site.description.clone(),
            footer_html: crate::site::footer_html(&site.footer, year, &site.name),
            og_type: "website",
            json_ld: Vec::new(),
            times: None,
            author: None,
            tags: Vec::new(),
            markdown: None,
            noindex: false,
            ga: site.ga_id.clone(),
            prev: None,
            next: None,
            lang: site.lang.clone(),
            alternates: Vec::new(),
            subscribe: crate::subscribe::stamp(app),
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

    /// Adds one structured-data object. `<` is escaped so the text can't close its script tag.
    pub fn with_data(mut self, value: serde_json::Value) -> Self {
        self.json_ld.push(value.to_string().replace('<', "\\u003c"));
        self
    }

    pub fn hidden_from_search(mut self) -> Self {
        self.noindex = true;
        self
    }

    pub fn absolute(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    /// The site itself as structured data, shared by every object that names a publisher.
    pub fn publisher(&self) -> serde_json::Value {
        serde_json::json!({ "@type": "Person", "name": self.site.name, "url": self.absolute("/") })
    }

    /// The trail from the home page to this one.
    pub fn with_trail(self, steps: &[(&str, &str)]) -> Self {
        let items: Vec<serde_json::Value> = std::iter::once(("Home", "/"))
            .chain(steps.iter().copied())
            .enumerate()
            .map(|(i, (name, path))| serde_json::json!({ "@type": "ListItem", "position": i + 1, "name": name, "item": self.absolute(path) }))
            .collect();
        self.with_data(serde_json::json!({ "@context": "https://schema.org", "@type": "BreadcrumbList", "itemListElement": items }))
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
    let public = !req.uri().path().starts_with("/admin") && !req.uri().path().starts_with("/mcp");
    let wants_json = req.headers().get(header::ACCEPT).and_then(|v| v.to_str().ok()).is_some_and(|a| a.starts_with("application/json"));
    let mut res = next.run(req).await;

    if let Some(note) = res.extensions_mut().remove::<ErrorNote>() {
        let status = res.status();
        res = if wants_json {
            (status, axum::Json(serde_json::json!({ "error": note.detail }))).into_response()
        } else {
            let mut c = Chrome::new(&app, "", note.title, "").hidden_from_search();
            if !public {
                c.ga.clear();
            }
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
    if !h.contains_key(header::REFERRER_POLICY) {
        h.insert(header::REFERRER_POLICY, HeaderValue::from_static("strict-origin-when-cross-origin"));
    }
    h.insert("permissions-policy", HeaderValue::from_static("camera=(), microphone=(), geolocation=()"));
    let analytics = public && !app.site().ga_id.is_empty();
    h.insert(header::CONTENT_SECURITY_POLICY, if analytics { app.csp_analytics.clone() } else { app.csp.clone() });
    if app.cfg.secure_cookies() {
        h.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000"));
    }
    res
}
