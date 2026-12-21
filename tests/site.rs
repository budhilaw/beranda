use axum::{
    Router,
    body::Body,
    http::{Method, Request, Response, StatusCode, header},
};
use beranda::config::Config;
use http_body_util::BodyExt;
use std::{
    path::PathBuf,
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use tower::ServiceExt;

const ORIGIN: &str = "http://localhost:8080";
const PASSWORD: &str = "correct-horse-battery";

struct Site {
    router: Router,
    token: String,
    dir: PathBuf,
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Site {
    async fn new() -> Self {
        Self::with(|_| {}).await
    }

    async fn with(change: impl FnOnce(&mut Config)) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("beranda-test-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        let mut cfg = config(&dir);
        change(&mut cfg);
        let (router, token) = beranda::build(cfg).await.unwrap();
        Site { router, token: token.expect("a fresh site has a setup token"), dir }
    }

    async fn send(&self, req: Request<Body>) -> Response<Body> {
        self.router.clone().oneshot(req).await.unwrap()
    }

    async fn get(&self, path: &str, cookie: Option<&str>) -> Response<Body> {
        let mut req = Request::get(path);
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        self.send(req.body(Body::empty()).unwrap()).await
    }

    async fn post(&self, path: &str, form: &str, cookie: Option<&str>) -> Response<Body> {
        let mut req = Request::post(path).header(header::ORIGIN, ORIGIN).header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        self.send(req.body(Body::from(form.to_string())).unwrap()).await
    }

    async fn upload(&self, name: &str, bytes: &[u8], cookie: &str) -> Response<Body> {
        self.upload_to("/admin/media", name, bytes, cookie).await
    }

    async fn upload_to(&self, path: &str, name: &str, bytes: &[u8], cookie: &str) -> Response<Body> {
        let mut body = format!("--x\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\n\r\n").into_bytes();
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n--x--\r\n");
        let req = Request::post(path)
            .header(header::ORIGIN, ORIGIN)
            .header(header::COOKIE, cookie)
            .header(header::CONTENT_TYPE, "multipart/form-data; boundary=x")
            .body(Body::from(body))
            .unwrap();
        self.send(req).await
    }

    /// Creates the owner and returns the session cookie.
    async fn owner(&self) -> String {
        let form = format!("token={}&name=Test+Owner&username=owner&password={PASSWORD}&confirm={PASSWORD}", self.token);
        let res = self.post("/admin/setup", &form, None).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        cookie_of(&res)
    }

    /// Creates an API key through the settings form and returns it.
    async fn key(&self, cookie: &str, name: &str, scopes: &[&str]) -> String {
        let picked: String = scopes.iter().map(|s| format!("&scope={s}")).collect();
        let res = self.post("/admin/keys", &format!("name={name}&days=7&current={PASSWORD}{picked}"), Some(cookie)).await;
        assert_eq!(res.status(), StatusCode::OK);
        between(&text(res).await, "key-once\">", "<").to_string()
    }

    async fn mcp_with(&self, key: Option<&str>, body: serde_json::Value, extra: &[(&str, &str)]) -> Response<Body> {
        let mut req = Request::post("/mcp").header(header::CONTENT_TYPE, "application/json");
        if let Some(key) = key {
            req = req.header(header::AUTHORIZATION, format!("Bearer {key}"));
        }
        for (name, value) in extra {
            req = req.header(*name, *value);
        }
        self.send(req.body(Body::from(body.to_string())).unwrap()).await
    }

    async fn mcp(&self, key: &str, method: &str, params: serde_json::Value) -> serde_json::Value {
        let body = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
        let res = self.mcp_with(Some(key), body, &[]).await;
        assert_eq!(res.status(), StatusCode::OK, "{method}");
        serde_json::from_str(&text(res).await).unwrap()
    }

    /// Calls one tool and returns whether it failed, with what it said.
    async fn tool(&self, key: &str, name: &str, args: serde_json::Value) -> (bool, serde_json::Value) {
        let out = self.mcp(key, "tools/call", serde_json::json!({ "name": name, "arguments": args })).await;
        let said = out["result"]["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{name} gave no text: {out}"));
        let failed = out["result"]["isError"].as_bool().unwrap();
        (failed, serde_json::from_str(said).unwrap_or_else(|_| serde_json::Value::String(said.to_string())))
    }

    async fn publish(&self, cookie: &str, title: &str) {
        let form = format!("kind=blog&title={title}&body_md=Body+text&comments_open=on&action=publish");
        let res = self.post("/admin/posts/new", &form, Some(cookie)).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }
}

fn config(dir: &std::path::Path) -> Config {
    Config {
        addr: "127.0.0.1:0".parse().unwrap(),
        data_dir: dir.to_path_buf(),
        base_url: ORIGIN.into(),
        trust_proxy: false,
        max_upload_bytes: 5 * 1024 * 1024,
        notify_url: None,
        mail: None,
        turnstile: None,
        storage: None,
        video_uploads: true,
        ops_token: None,
    }
}

fn jpeg(width: u32, height: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbImage::from_pixel(width, height, image::Rgb([200, 120, 80]))
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Jpeg)
        .unwrap();
    out
}

fn encode(text: &str) -> String {
    text.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// Text between two markers, for pulling a value out of a page.
fn between<'a>(html: &'a str, before: &str, after: &str) -> &'a str {
    let start = html.find(before).unwrap_or_else(|| panic!("no {before:?} on the page")) + before.len();
    &html[start..start + html[start..].find(after).unwrap()]
}

/// An authenticator app, written separately from the server's own code so the two check each other.
fn authenticator_code(secret: &str, now: u64) -> String {
    use sha1::{Digest, Sha1};
    let mut key = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for ch in secret.bytes() {
        buffer = (buffer << 5) | b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567".iter().position(|a| *a == ch).unwrap() as u32;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            key.push((buffer >> bits) as u8);
        }
    }
    let mut block = [0u8; 64];
    block[..key.len()].copy_from_slice(&key);
    let mut inner = Sha1::new();
    inner.update(block.map(|b| b ^ 0x36));
    inner.update((now / 30).to_be_bytes());
    let mut outer = Sha1::new();
    outer.update(block.map(|b| b ^ 0x5c));
    outer.update(inner.finalize());
    let mac = outer.finalize();
    let at = (mac[19] & 15) as usize;
    let value = u32::from_be_bytes([mac[at] & 0x7f, mac[at + 1], mac[at + 2], mac[at + 3]]);
    format!("{:06}", value % 1_000_000)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

fn cookie_of(res: &Response<Body>) -> String {
    let set = res.headers().get(header::SET_COOKIE).expect("a session cookie").to_str().unwrap();
    set.split(';').next().unwrap().to_string()
}

fn location(res: &Response<Body>) -> &str {
    res.headers().get(header::LOCATION).expect("a redirect").to_str().unwrap()
}

async fn text(res: Response<Body>) -> String {
    String::from_utf8(res.into_body().collect().await.unwrap().to_bytes().to_vec()).unwrap()
}

fn hidden_field(html: &str, name: &str) -> String {
    let marker = format!("name=\"{name}\" value=\"");
    let start = html.find(&marker).unwrap_or_else(|| panic!("no hidden field {name}")) + marker.len();
    html[start..].split('"').next().unwrap().to_string()
}

#[tokio::test]
async fn setup_needs_the_token_and_works_once() {
    let site = Site::new().await;
    assert_eq!(site.get("/admin/setup", None).await.status(), StatusCode::BAD_REQUEST);

    let wrong = format!("token=nope&name=A&username=a&password={PASSWORD}&confirm={PASSWORD}");
    assert_eq!(site.post("/admin/setup", &wrong, None).await.status(), StatusCode::FORBIDDEN);

    let short = format!("token={}&name=A&username=a&password=short&confirm=short", site.token);
    assert_eq!(site.post("/admin/setup", &short, None).await.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let cookie = site.owner().await;
    assert_eq!(site.get("/admin", Some(&cookie)).await.status(), StatusCode::OK);

    let again = format!("token={}&name=B&username=b&password={PASSWORD}&confirm={PASSWORD}", site.token);
    assert_eq!(site.post("/admin/setup", &again, None).await.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn admin_is_closed_to_visitors() {
    let site = Site::new().await;
    site.owner().await;

    let res = site.get("/admin/posts", None).await;
    assert!(res.status().is_redirection());
    assert_eq!(location(&res), "/admin/login");

    let res = site.post("/admin/posts/new", "kind=blog&title=Nope", None).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(site.get("/blog/nope", None).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn posts_from_another_origin_are_refused() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    let form = "kind=blog&title=Forged&action=publish";

    let foreign = Request::post("/admin/posts/new")
        .header(header::ORIGIN, "https://evil.example")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form))
        .unwrap();
    assert_eq!(site.send(foreign).await.status(), StatusCode::FORBIDDEN);

    let no_origin = Request::post("/admin/posts/new")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(form))
        .unwrap();
    assert_eq!(site.send(no_origin).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(site.get("/blog/forged", None).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn drafts_and_scheduled_posts_stay_private() {
    let site = Site::new().await;
    let cookie = site.owner().await;

    let res = site.post("/admin/posts/new", "kind=blog&title=Quiet+draft&body_md=Hello", Some(&cookie)).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    let edit = location(&res).split('?').next().unwrap().to_string();

    assert_eq!(site.get("/blog/quiet-draft", None).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(site.get("/blog/quiet-draft", Some(&cookie)).await.status(), StatusCode::OK);

    let later = "kind=blog&title=Quiet+draft&body_md=Hello&published_at=2099-01-01T09:00&action=publish";
    assert_eq!(site.post(&edit, later, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    assert_eq!(site.get("/blog/quiet-draft", None).await.status(), StatusCode::NOT_FOUND);
    assert!(!text(site.get("/feed.xml", None).await).await.contains("Quiet draft"));

    let now = "kind=blog&title=Quiet+draft&body_md=Hello&published_at=2020-01-01T09:00&action=publish";
    assert_eq!(site.post(&edit, now, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    assert_eq!(site.get("/blog/quiet-draft", None).await.status(), StatusCode::OK);
    assert!(text(site.get("/feed.xml", None).await).await.contains("Quiet draft"));
}

#[tokio::test]
async fn comments_wait_for_approval_and_are_escaped() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    site.publish(&cookie, "Open+thread").await;

    let page = text(site.get("/blog/open-thread", None).await).await;
    let (ts, sig) = (hidden_field(&page, "ts"), hidden_field(&page, "sig"));
    let comment = |body: &str| format!("name=Reader&body={body}&ts={ts}&sig={sig}");

    // Sent faster than a person types: accepted on the surface, never stored.
    let res = site.post("/blog/open-thread", &comment("too+quick+marker"), None).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);

    tokio::time::sleep(Duration::from_millis(3200)).await;
    let res = site.post("/blog/open-thread", &comment("waiting+marker+%3Cb%3Ebold%3C%2Fb%3E"), None).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert!(!text(site.get("/blog/open-thread", None).await).await.contains("waiting marker"));

    let queue = text(site.get("/admin/comments", Some(&cookie)).await).await;
    assert!(queue.contains("waiting marker"));
    assert!(!queue.contains("too quick marker"));

    assert_eq!(site.post("/admin/comments/1", "action=approve", None).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(site.post("/admin/comments/1", "action=approve", Some(&cookie)).await.status(), StatusCode::SEE_OTHER);

    let page = text(site.get("/blog/open-thread", None).await).await;
    assert!(page.contains("waiting marker"));
    assert!(!page.contains("<b>bold</b>"));

    assert_eq!(site.post("/admin/comments/1", "action=reject", Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    assert!(!text(site.get("/blog/open-thread", None).await).await.contains("waiting marker"));
}

#[tokio::test]
async fn sign_in_locks_after_five_wrong_passwords() {
    let site = Site::new().await;
    site.owner().await;

    for _ in 0..5 {
        let res = site.post("/admin/login", "username=owner&password=wrong-password", None).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    let right = format!("username=owner&password={PASSWORD}");
    assert_eq!(site.post("/admin/login", &right, None).await.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn uploads_are_judged_by_content() {
    let site = Site::new().await;
    let cookie = site.owner().await;

    let res = site.upload("photo.jpg", b"<svg xmlns='http://www.w3.org/2000/svg'/>", &cookie).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = site.upload("holiday.txt", &jpeg(900, 600), &cookie).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);

    let library = text(site.get("/admin/media.json", Some(&cookie)).await).await;
    assert!(library.contains("\"kind\":\"image\""));
    assert!(library.contains("\"width\":900"));
    let stored: Vec<_> = std::fs::read_dir(site.dir.join("media")).unwrap().collect();
    assert_eq!(stored.len(), 2, "the photo and its thumbnail");
}

#[tokio::test]
async fn large_photos_get_three_sizes_and_a_srcset() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    assert_eq!(site.upload("wide.jpg", &jpeg(2400, 1600), &cookie).await.status(), StatusCode::SEE_OTHER);

    let mut names: Vec<String> =
        std::fs::read_dir(site.dir.join("media")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names[0].ends_with("-m.webp") && names[1].ends_with("-s.webp") && names[2].ends_with(".jpg"), "{names:?}");

    let body = format!("kind=blog&title=Photo+post&body_md={}&thumb_id=1&action=publish", encode(&format!("![wide](/media/{})", names[2])));
    assert_eq!(site.post("/admin/posts/new", &body, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    let page = text(site.get("/blog/photo-post", None).await).await;
    assert!(page.contains(&format!("/media/{} 640w, /media/{} 1200w, /media/{} 2000w", names[1], names[0], names[2])), "{page}");
    assert!(page.contains("width=\"2000\" height=\"1333\""));
    assert!(page.contains(&format!("og:image\" content=\"{ORIGIN}/media/{}", names[2])));
}

#[tokio::test]
async fn tags_search_and_code_highlighting() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    let body = encode("A note about zeppelins.\n\n```rust\nfn main() {}\n```");
    let form = format!("kind=blog&title=Airships&body_md={body}&tags=Rust%2C+Sky+Travel%2C+rust&action=publish");
    assert_eq!(site.post("/admin/posts/new", &form, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    let draft = "kind=work&title=Hidden&body_md=secret+zeppelins+plan&tags=rust";
    assert_eq!(site.post("/admin/posts/new", draft, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);

    let page = text(site.get("/blog/airships", None).await).await;
    assert!(page.contains("<span class=\"tk-k\">fn</span>"));
    assert!(page.contains("href=\"/tag/rust\"") && page.contains("href=\"/tag/sky-travel\""));
    assert_eq!(page.matches("href=\"/tag/rust\"").count(), 1, "a repeated tag is kept once");

    let tagged = text(site.get("/tag/rust", None).await).await;
    assert!(tagged.contains("Airships") && !tagged.contains("Hidden"));
    assert_eq!(site.get("/tag/nothing-here", None).await.status(), StatusCode::NOT_FOUND);

    let found = text(site.get("/search?q=zeppel", None).await).await;
    assert!(found.contains("Airships") && found.contains("<mark>zeppelins</mark>"), "{found}");
    assert!(!found.contains("Hidden"), "drafts stay out of search");
    assert!(text(site.get("/search?q=submarine", None).await).await.contains("Nothing matches"));
    for odd in ["%22", "*", "a+OR+", "title%3A", "%28%29+NEAR", "%3Cscript%3E"] {
        assert_eq!(site.get(&format!("/search?q={odd}"), None).await.status(), StatusCode::OK, "query {odd}");
    }
}

#[tokio::test]
async fn gallery_keeps_order_and_captions() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    assert_eq!(site.get("/gallery", None).await.status(), StatusCode::NOT_FOUND, "no page while the gallery is empty");
    assert!(!text(site.get("/", None).await).await.contains("href=\"/gallery\""));
    for name in ["one.jpg", "two.jpg"] {
        let res = site.upload_to("/admin/gallery/upload", name, &jpeg(800, 600), &cookie).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
    }
    let order = |page: &str| (page.find("id=\"photo-1\"").unwrap(), page.find("id=\"photo-2\"").unwrap());
    let (first, second) = order(&text(site.get("/gallery", None).await).await);
    assert!(first < second);

    let form = "caption_1=Harbour+at+dawn&alt_1=Boats&caption_2=&alt_2=&move=down%3A1";
    assert_eq!(site.post("/admin/gallery", form, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    let page = text(site.get("/gallery", None).await).await;
    let (first, second) = order(&page);
    assert!(second < first, "photo 1 moved below photo 2");
    assert!(page.contains("Harbour at dawn") && page.contains("alt=\"Boats\""));

    let form = "caption_2=&alt_2=&caption_1=Harbour+at+dawn&alt_1=Boats&remove=2";
    assert_eq!(site.post("/admin/gallery", form, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    let page = text(site.get("/gallery", None).await).await;
    assert!(page.contains("id=\"photo-1\"") && !page.contains("id=\"photo-2\""));
    assert!(text(site.get("/", None).await).await.contains("href=\"/gallery\""), "the nav link is back once there are photos");
}

#[tokio::test]
async fn settings_change_the_site_and_its_icon() {
    let site = Site::new().await;
    let cookie = site.owner().await;

    let res = site.get("/icon", None).await;
    assert_eq!(res.headers()[header::CONTENT_TYPE], "image/svg+xml");
    let mark = text(res).await;
    assert!(mark.contains("<svg") && mark.contains(">T</text>"), "the first letter of the site name: {mark}");

    let bad = "name=New+Name&utc_offset=noon";
    assert_eq!(site.post("/admin/settings", bad, Some(&cookie)).await.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(site.post("/admin/settings", "name=New+Name&utc_offset=%2B07%3A00", None).await.status(), StatusCode::FORBIDDEN);

    assert_eq!(site.upload("logo.jpg", &jpeg(700, 500), &cookie).await.status(), StatusCode::SEE_OTHER);
    let good = "name=New+Name&headline=Hello+there&utc_offset=%2B07%3A00&icon_id=1&share_id=1&comments_enabled=1";
    assert_eq!(site.post("/admin/settings", good, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);

    let home = text(site.get("/", None).await).await;
    assert!(home.contains("New Name") && home.contains("Hello there"));
    assert!(home.contains("og:image"), "the share image is used when a page has none of its own");

    let res = site.get("/icon", None).await;
    assert!(res.status().is_redirection());
    let icon = location(&res).trim_start_matches("/media/").to_string();
    let made = image::open(site.dir.join("media").join(&icon)).unwrap();
    assert_eq!((made.width(), made.height()), (192, 192));

    let cleared = "name=New+Name&utc_offset=%2B07%3A00";
    assert_eq!(site.post("/admin/settings", cleared, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    assert!(!site.dir.join("media").join(&icon).exists(), "the old icon file is removed");
    assert_eq!(site.get("/icon", None).await.headers()[header::CONTENT_TYPE], "image/svg+xml");
}

#[tokio::test]
async fn each_settings_form_saves_only_its_own_fields() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    let save = |form: &'static str| {
        let (site, cookie) = (&site, &cookie);
        async move { site.post("/admin/settings", form, Some(cookie)).await }
    };

    let res = save("section=home&name=New+Name&headline=Hello+there").await;
    assert_eq!(location(&res), "/admin/settings?tab=home&n=saved");
    assert_eq!(save("section=home&name=").await.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save("section=site&utc_offset=noon").await.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // The site form has no name or headline in it, and must not blank them.
    let res = save("section=site&utc_offset=%2B07%3A00&comments_enabled=1").await;
    assert_eq!(location(&res), "/admin/settings?tab=site&n=saved");
    let home = text(site.get("/", None).await).await;
    assert!(home.contains("New Name") && home.contains("Hello there"));

    let page = text(site.get("/admin/settings?tab=about", Some(&cookie)).await).await;
    assert!(page.contains("value=\"about\"") && !page.contains("name=\"headline\""));
    assert_eq!(page.matches("type=\"submit\">Save").count(), 1, "one save button per tab");
}

#[tokio::test]
async fn the_account_keeps_an_activity_log() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    site.publish(&cookie, "Logged post").await;
    site.post("/admin/login", &format!("username=owner&password={PASSWORD}"), None).await;
    site.post("/admin/login", "username=owner&password=wrong-password", None).await;
    site.post("/admin/settings", "section=home&name=New+Name", Some(&cookie)).await;

    assert!(site.get("/admin/settings?tab=activity", None).await.status().is_redirection());
    let page = text(site.get("/admin/settings?tab=activity", Some(&cookie)).await).await;
    for line in ["Signed in", "Logged post", "Sign-in failed", "Check this", "Tried the username", "Saved settings"] {
        assert!(page.contains(line), "missing from the log: {line}");
    }
    let failed = page.find("Sign-in failed").unwrap();
    assert!(failed < page.find("Logged post").unwrap(), "newest first");
}

#[tokio::test]
async fn two_step_sign_in() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    // Password first; the code is asked for on its own page, and only once two-step is on.
    let sign_in = |code: String| {
        let site = &site;
        async move {
            let first = site.post("/admin/login", &format!("username=owner&password={PASSWORD}"), None).await;
            if first.status() != StatusCode::SEE_OTHER || location(&first) != "/admin/login/code" {
                return first.status();
            }
            let step = cookie_of(&first);
            assert_eq!(site.get("/admin", Some(&step)).await.status(), StatusCode::SEE_OTHER, "the password alone opens nothing");
            site.post("/admin/login/code", &format!("code={code}"), Some(&step)).await.status()
        }
    };

    assert_eq!(site.post("/admin/2fa/start", "", Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    let page = text(site.get("/admin/settings?tab=security", Some(&cookie)).await).await;
    let secret = between(&page, "class=\"secret\">", "<").to_string();
    assert!(page.contains("<svg class=\"qr\""));

    // Until the code is confirmed, nothing is enforced.
    assert_eq!(sign_in(String::new()).await, StatusCode::SEE_OTHER);
    assert_eq!(site.post("/admin/2fa/confirm", "code=000000", Some(&cookie)).await.status(), StatusCode::UNPROCESSABLE_ENTITY);

    let code = authenticator_code(&secret, unix_now());
    let res = site.post("/admin/2fa/confirm", &format!("code={code}"), Some(&cookie)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let page = text(res).await;
    let recovery = between(&page, "<li><code>", "</code>").to_string();
    assert_eq!(page.matches("<li><code>").count(), 8);

    assert!(!text(site.get("/admin/login", None).await).await.contains("name=\"code\""), "the code has its own step");
    assert_eq!(location(&site.get("/admin/login/code", None).await), "/admin/login", "no code page before the password");
    let forged = "beranda_step=9999999999.0000000000000000000000000000000000000000";
    assert_eq!(location(&site.post("/admin/login/code", "code=000000", Some(forged)).await), "/admin/login?e=expired");
    assert_eq!(sign_in(String::new()).await, StatusCode::UNAUTHORIZED);
    assert_eq!(sign_in(code).await, StatusCode::UNAUTHORIZED, "a code can't be used twice");
    assert_eq!(sign_in(recovery.clone()).await, StatusCode::SEE_OTHER);
    assert_eq!(sign_in(recovery).await, StatusCode::UNAUTHORIZED, "a recovery code works once");

    let later = authenticator_code(&secret, unix_now() + 30);
    assert_eq!(sign_in(later).await, StatusCode::SEE_OTHER, "the next code is accepted");

    assert_eq!(site.post("/admin/2fa/off", "current=wrong-password", Some(&cookie)).await.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(site.post("/admin/2fa/off", &format!("current={PASSWORD}"), Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    assert_eq!(sign_in(String::new()).await, StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn the_e_mail_address_signs_in_too() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    let saved = site
        .post("/admin/profile", &format!("name=Test+Owner&username=owner&email=Owner%40Example.com&current={PASSWORD}"), Some(&cookie))
        .await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let by = |name: &'static str| {
        let site = &site;
        async move { site.post("/admin/login", &format!("username={name}&password={PASSWORD}"), None).await.status() }
    };
    assert_eq!(by("owner%40example.com").await, StatusCode::SEE_OTHER);
    assert_eq!(by("someone%40example.com").await, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn the_human_check_is_required_once_its_keys_are_set() {
    let keys = || beranda::config::Turnstile { site_key: "test-site-key".into(), secret: "test-secret".into() };
    let site = Site::with(|cfg| cfg.turnstile = Some(keys())).await;
    let cookie = site.owner().await;
    site.publish(&cookie, "Open+thread").await;

    let res = site.get("/admin/login", None).await;
    let policy = res.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
    assert!(policy.contains("script-src 'self' https://challenges.cloudflare.com;"));
    assert!(text(res).await.contains("data-sitekey=\"test-site-key\""));

    // No token from the widget: refused before the password is even looked at, and not counted as a wrong try.
    for _ in 0..6 {
        let res = site.post("/admin/login", &format!("username=owner&password={PASSWORD}"), None).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }

    let page = text(site.get("/blog/open-thread", None).await).await;
    assert!(page.contains("data-sitekey=\"test-site-key\""));
    let (ts, sig) = (hidden_field(&page, "ts"), hidden_field(&page, "sig"));
    tokio::time::sleep(Duration::from_millis(3200)).await;
    let res = site.post("/blog/open-thread", &format!("name=Reader&body=unchecked+marker&ts={ts}&sig={sig}"), None).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(text(res).await.contains("unchecked marker"), "the comment is kept in the form");
    assert!(!text(site.get("/admin/comments", Some(&cookie)).await).await.contains("unchecked marker"));

    let plain = Site::new().await;
    let policy = plain.get("/", None).await.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
    assert!(!policy.contains("cloudflare"), "no outside script unless the check is on");
}

#[tokio::test]
async fn settings_can_download_a_backup() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    assert_eq!(site.upload("photo.jpg", &jpeg(700, 500), &cookie).await.status(), StatusCode::SEE_OTHER);

    assert!(site.post("/admin/backup", &format!("current={PASSWORD}&media=1"), None).await.status().is_client_error());
    assert_eq!(
        site.post("/admin/backup", "current=wrong-password&media=1", Some(&cookie)).await.status(),
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let tar_of = |form: String| {
        let (site, cookie) = (&site, &cookie);
        async move {
            let res = site.post("/admin/backup", &form, Some(cookie)).await;
            assert_eq!(res.status(), StatusCode::OK);
            assert!(res.headers()[header::CONTENT_DISPOSITION].to_str().unwrap().starts_with("attachment; filename=\"beranda-"));
            res.into_body().collect().await.unwrap().to_bytes()
        }
    };
    let names = |tar: &[u8]| {
        let (mut at, mut found) = (0, Vec::new());
        while at + 512 <= tar.len() && tar[at] != 0 {
            let name = String::from_utf8_lossy(&tar[at..at + 100]).trim_end_matches('\0').to_string();
            assert_eq!(&tar[at + 257..at + 262], b"ustar");
            let size = usize::from_str_radix(String::from_utf8_lossy(&tar[at + 124..at + 135]).trim(), 8).unwrap();
            if name.ends_with("beranda.db") {
                assert_eq!(&tar[at + 512..at + 527], b"SQLite format 3");
            }
            found.push(name);
            at += 512 + size.div_ceil(512) * 512;
        }
        found
    };

    let full = tar_of(format!("current={PASSWORD}&media=1")).await;
    assert_eq!(full.len() % 512, 0);
    let listed = names(&full);
    assert!(listed[0].ends_with("/beranda.db") && listed.iter().filter(|n| n.contains("/media/")).count() >= 2, "{listed:?}");

    let small = names(&tar_of(format!("current={PASSWORD}")).await);
    assert_eq!(small.len(), 1, "database only when the box is unticked");
    assert_eq!(std::fs::read_dir(site.dir.join("tmp")).unwrap().count(), 0, "nothing left behind");
    assert!(text(site.get("/admin/settings?tab=activity", Some(&cookie)).await).await.contains("Downloaded a backup"));
}

#[tokio::test]
async fn other_devices_can_be_signed_out() {
    let site = Site::new().await;
    let here = site.owner().await;
    let phone = Request::post("/admin/login")
        .header(header::ORIGIN, ORIGIN)
        .header(header::USER_AGENT, "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) Version/18.0 Mobile/15E148 Safari/604.1")
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from(format!("username=owner&password={PASSWORD}")))
        .unwrap();
    let there = cookie_of(&site.send(phone).await);

    let page = text(site.get("/admin/settings?tab=devices", Some(&here)).await).await;
    assert!(page.contains("Safari 18") && page.contains("iPhone") && page.contains("This device"));
    let id = between(&page, "name=\"id\" value=\"", "\"").to_string();

    assert_eq!(site.post("/admin/sessions/revoke", &format!("id={id}"), Some(&here)).await.status(), StatusCode::SEE_OTHER);
    assert!(site.get("/admin", Some(&there)).await.status().is_redirection(), "the phone is signed out");
    assert_eq!(site.get("/admin", Some(&here)).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn videos_take_a_poster() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    let mut mp4 = b"\0\0\0\x20ftypisom\0\0\x02\0isomiso2mp41".to_vec();
    mp4.resize(4096, 0);
    assert_eq!(site.upload("clip.mp4", &mp4, &cookie).await.status(), StatusCode::SEE_OTHER);
    assert_eq!(site.upload("still.jpg", &jpeg(800, 450), &cookie).await.status(), StatusCode::SEE_OTHER);
    assert_eq!(site.post("/admin/media/1", "alt=A+clip&poster_id=2", Some(&cookie)).await.status(), StatusCode::SEE_OTHER);

    let form = "kind=blog&title=With+video&media_ids=1&action=publish";
    assert_eq!(site.post("/admin/posts/new", form, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    let page = text(site.get("/blog/with-video", None).await).await;
    assert!(page.contains("poster=\"/media/") && page.contains("type=\"video/mp4\""), "{page}");

    // A photo can't take a poster, and a video can't be one.
    assert_eq!(site.post("/admin/media/2", "alt=Still&poster_id=1", Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    assert!(text(site.get("/admin/media.json", Some(&cookie)).await).await.matches("\"poster\":\"/media/").count() == 1);
}

#[tokio::test]
async fn backup_copies_the_database_and_media() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    site.publish(&cookie, "Keep+me").await;
    assert_eq!(site.upload("photo.jpg", &jpeg(800, 600), &cookie).await.status(), StatusCode::SEE_OTHER);

    let dest = site.dir.join("backups");
    std::fs::create_dir_all(dest.join("beranda-20000101-000000")).unwrap();
    let folder = beranda::backup(&config(&site.dir), &dest, 1).unwrap();

    assert_eq!(std::fs::read_dir(folder.join("media")).unwrap().count(), 2);
    assert!(!dest.join("beranda-20000101-000000").exists(), "older backups beyond --keep are removed");

    // The copy opens as a site of its own, with the post in it.
    std::fs::rename(&folder, site.dir.join("restored")).unwrap();
    let (restored, token) = beranda::build(config(&site.dir.join("restored"))).await.unwrap();
    assert!(token.is_none(), "the owner account came along");
    let res = restored.oneshot(Request::get("/blog/keep-me").body(Body::empty()).unwrap()).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
}

#[tokio::test]
async fn an_api_key_takes_the_password_and_is_shown_once() {
    let site = Site::new().await;
    let cookie = site.owner().await;

    let form = "name=Laptop&days=7&scope=read";
    assert_eq!(site.post("/admin/keys", &format!("{form}&current={PASSWORD}"), None).await.status(), StatusCode::FORBIDDEN);
    let wrong = site.post("/admin/keys", &format!("{form}&current=not-the-password"), Some(&cookie)).await;
    assert_eq!(wrong.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!text(wrong).await.contains("brd_"));
    let nothing = site.post("/admin/keys", &format!("name=Laptop&days=7&scope=settings&current={PASSWORD}"), Some(&cookie)).await;
    assert_eq!(nothing.status(), StatusCode::UNPROCESSABLE_ENTITY, "a permission that doesn't exist is no permission");
    let forever = site.post("/admin/keys", &format!("name=Laptop&days=99999&scope=read&current={PASSWORD}"), Some(&cookie)).await;
    assert_eq!(forever.status(), StatusCode::UNPROCESSABLE_ENTITY, "every key expires");

    let made = site.post("/admin/keys", &format!("{form}&current={PASSWORD}"), Some(&cookie)).await;
    assert_eq!(made.status(), StatusCode::OK);
    assert_eq!(made.headers()[header::CACHE_CONTROL], "no-store");
    let page = text(made).await;
    let key = between(&page, "key-once\">", "<").to_string();
    assert!(key.starts_with("brd_") && key.len() == 68);

    let later = text(site.get("/admin/settings?tab=keys", Some(&cookie)).await).await;
    assert!(later.contains("Laptop") && later.contains(&format!("Ends in {}", &key[64..])));
    assert!(!later.contains(&key), "the key is never shown a second time");
    let db = std::fs::read(site.dir.join("beranda.db")).unwrap();
    assert!(!db.windows(key.len()).any(|w| w == key.as_bytes()), "only a hash is stored");

    let activity = text(site.get("/admin/settings?tab=activity", Some(&cookie)).await).await;
    assert!(activity.contains("Created an API key") && activity.contains("Wrong password or code on a protected step"));

    // Five wrong passwords and the form stops answering, even to the right one.
    for _ in 0..5 {
        site.post("/admin/keys", &format!("{form}&current=guess"), Some(&cookie)).await;
    }
    assert_eq!(
        site.post("/admin/keys", &format!("{form}&current={PASSWORD}"), Some(&cookie)).await.status(),
        StatusCode::TOO_MANY_REQUESTS
    );
}

#[tokio::test]
async fn with_two_step_on_a_key_also_takes_a_fresh_code() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    site.post("/admin/2fa/start", "", Some(&cookie)).await;
    let page = text(site.get("/admin/settings?tab=security", Some(&cookie)).await).await;
    let secret = between(&page, "class=\"secret\">", "<").to_string();
    let used = authenticator_code(&secret, unix_now());
    assert_eq!(site.post("/admin/2fa/confirm", &format!("code={used}"), Some(&cookie)).await.status(), StatusCode::OK);

    let form = format!("name=Laptop&days=7&scope=read&current={PASSWORD}");
    assert_eq!(site.post("/admin/keys", &form, Some(&cookie)).await.status(), StatusCode::UNPROCESSABLE_ENTITY, "the password alone");
    let again = site.post("/admin/keys", &format!("{form}&totp={used}"), Some(&cookie)).await;
    assert_eq!(again.status(), StatusCode::UNPROCESSABLE_ENTITY, "a code that was already used");
    let next = authenticator_code(&secret, unix_now() + 30);
    let made = site.post("/admin/keys", &format!("{form}&totp={next}"), Some(&cookie)).await;
    assert_eq!(made.status(), StatusCode::OK);
    assert!(text(made).await.contains("key-once"));
}

#[tokio::test]
async fn the_api_opens_only_to_a_working_key() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    let key = site.key(&cookie, "Reader", &["read"]).await;
    let list = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });

    let none = site.mcp_with(None, list.clone(), &[]).await;
    assert_eq!(none.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(none.headers()[header::WWW_AUTHENTICATE], "Bearer");
    assert_eq!(
        site.mcp_with(None, list.clone(), &[("cookie", &cookie)]).await.status(),
        StatusCode::UNAUTHORIZED,
        "a session is not a key"
    );
    assert_eq!(site.mcp_with(Some(&key), list.clone(), &[]).await.status(), StatusCode::OK);
    assert_eq!(site.mcp_with(Some(&key), list.clone(), &[("origin", ORIGIN)]).await.status(), StatusCode::OK);
    assert_eq!(site.mcp_with(Some(&key), list.clone(), &[("origin", "https://evil.example")]).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(site.get("/mcp", None).await.status(), StatusCode::METHOD_NOT_ALLOWED);
    let as_text = Request::post("/mcp")
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(list.to_string()))
        .unwrap();
    assert_eq!(site.send(as_text).await.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let in_query = Request::post(format!("/mcp?key={key}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(list.to_string()))
        .unwrap();
    assert_eq!(site.send(in_query).await.status(), StatusCode::UNAUTHORIZED, "a key in the address is ignored");

    // The key opens nothing in the admin itself.
    let admin = Request::get("/admin/settings").header(header::AUTHORIZATION, format!("Bearer {key}")).body(Body::empty()).unwrap();
    assert_eq!(site.send(admin).await.status(), StatusCode::SEE_OTHER);

    let page = text(site.get("/admin/settings?tab=keys", Some(&cookie)).await).await;
    let id = hidden_field(&page, "id");
    assert_eq!(site.post("/admin/keys/revoke", &format!("id={id}"), None).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(site.post("/admin/keys/revoke", &format!("id={id}"), Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    let revoked = site.mcp_with(Some(&key), list.clone(), &[]).await;
    assert_eq!(revoked.status(), StatusCode::UNAUTHORIZED);

    // Ten wrong keys shut the address out, and then even a good key has to wait.
    let good = site.key(&cookie, "Second", &["read"]).await;
    let guess = format!("brd_{}", "0".repeat(64));
    for _ in 0..9 {
        assert_eq!(site.mcp_with(Some(&guess), list.clone(), &[]).await.status(), StatusCode::UNAUTHORIZED);
    }
    let shut = site.mcp_with(Some(&good), list, &[]).await;
    assert_eq!(shut.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(shut.headers()[header::RETRY_AFTER], "900");
    let activity = text(site.get("/admin/settings?tab=activity", Some(&cookie)).await).await;
    assert!(activity.contains("API blocked after too many wrong keys"));
}

#[tokio::test]
async fn a_key_does_only_what_was_ticked() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    let reader = site.key(&cookie, "Reader", &["read"]).await;
    let writer = site.key(&cookie, "Writer", &["read", "write"]).await;
    let editor = site.key(&cookie, "Editor", &["read", "write", "publish"]).await;

    let names = |out: serde_json::Value| -> Vec<String> {
        out["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect()
    };
    let seen = names(site.mcp(&reader, "tools/list", serde_json::json!({})).await);
    assert_eq!(seen, ["list_posts", "get_post", "list_media"]);
    let (failed, said) = site.tool(&reader, "save_draft", serde_json::json!({ "title": "Sneaky" })).await;
    assert!(failed && said.as_str().unwrap().contains("Write drafts"), "{said}");
    let (failed, _) = site.tool(&reader, "list_comments", serde_json::json!({})).await;
    assert!(failed, "comments carry e-mail addresses, so reading them is its own permission");

    let (failed, draft) = site
        .tool(&writer, "save_draft", serde_json::json!({ "title": "From a key", "body_md": "Hello **there**", "tags": ["rust"] }))
        .await;
    assert!(!failed, "{draft}");
    assert_eq!(draft["status"], "Draft");
    let id = draft["id"].as_i64().unwrap();
    assert_eq!(site.get("/blog/from-a-key", None).await.status(), StatusCode::NOT_FOUND, "a draft stays private");
    let (failed, _) = site.tool(&writer, "publish_post", serde_json::json!({ "id": id })).await;
    assert!(failed);
    let (failed, said) =
        site.tool(&writer, "save_draft", serde_json::json!({ "title": "Markup", "body_md": "<script>alert(1)</script>" })).await;
    assert!(failed && said.as_str().unwrap().contains("raw HTML"), "{said}");
    let (failed, _) = site.tool(&writer, "save_draft", serde_json::json!({ "title": "" })).await;
    assert!(failed, "the same checks as the editor");

    let (failed, live) = site.tool(&editor, "publish_post", serde_json::json!({ "id": id })).await;
    assert!(!failed, "{live}");
    assert_eq!(live["status"], "Published");
    let page = text(site.get("/blog/from-a-key", None).await).await;
    assert!(page.contains("<strong>there</strong>"));

    let (failed, said) = site.tool(&writer, "save_draft", serde_json::json!({ "id": id, "title": "Defaced" })).await;
    assert!(failed && said.as_str().unwrap().contains("published"), "{said}");
    let (failed, kept) = site.tool(&editor, "save_draft", serde_json::json!({ "id": id, "summary": "Only this changed" })).await;
    assert!(!failed, "{kept}");
    let (_, post) = site.tool(&reader, "get_post", serde_json::json!({ "id": id })).await;
    assert_eq!(post["title"], "From a key");
    assert_eq!(post["summary"], "Only this changed");
    assert_eq!(post["body_md"], "Hello **there**");
    assert_eq!(post["tags"][0], "rust");
    assert_eq!(post["status"], "Published");

    let (failed, _) = site.tool(&editor, "unpublish_post", serde_json::json!({ "id": id })).await;
    assert!(!failed);
    assert_eq!(site.get("/blog/from-a-key", None).await.status(), StatusCode::NOT_FOUND);

    let activity = text(site.get("/admin/settings?tab=activity", Some(&cookie)).await).await;
    assert!(activity.contains("API key: Writer") && activity.contains("API key: Editor"));

    // A new password is a clean slate: every key stops.
    let form = format!("current={PASSWORD}&new=another-long-password&confirm=another-long-password");
    assert_eq!(site.post("/admin/password", &form, Some(&cookie)).await.status(), StatusCode::SEE_OTHER);
    let list = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" });
    assert_eq!(site.mcp_with(Some(&editor), list, &[]).await.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn photos_arrive_through_a_key_and_reach_the_gallery() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    let key = site.key(&cookie, "Photos", &["read", "upload", "publish"]).await;
    let plain = site.key(&cookie, "Words", &["read", "write"]).await;

    use std::fmt::Write;
    let bytes = jpeg(900, 600);
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut encoded = String::new();
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            let shown = i <= chunk.len();
            write!(encoded, "{}", if shown { ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' }).unwrap();
        }
    }

    let (failed, photo) =
        site.tool(&key, "upload_media", serde_json::json!({ "filename": "hill.jpg", "data_base64": encoded, "alt": "A hill" })).await;
    assert!(!failed, "{photo}");
    assert_eq!((photo["width"].as_i64(), photo["alt"].as_str()), (Some(900), Some("A hill")));
    let id = photo["id"].as_i64().unwrap();
    let (failed, said) =
        site.tool(&key, "upload_media", serde_json::json!({ "filename": "x.jpg", "data_base64": "bm90IGFuIGltYWdl" })).await;
    assert!(failed, "{said}");

    let (failed, added) = site
        .tool(&key, "add_to_gallery", serde_json::json!({ "items": [{ "media_id": id, "caption": "Morning walk" }, { "media_id": 999 }] }))
        .await;
    assert!(!failed, "{added}");
    assert_eq!(added["in_gallery"], 1);
    assert!(text(site.get("/gallery", None).await).await.contains("Morning walk"));

    // A key without the upload permission can't send a large body at all.
    let big = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "save_draft", "arguments": { "title": "x", "body_md": "y".repeat(300_000) } } });
    assert_eq!(site.mcp_with(Some(&plain), big, &[]).await.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn the_api_speaks_both_protocol_revisions() {
    let site = Site::new().await;
    let cookie = site.owner().await;
    let key = site.key(&cookie, "Reader", &["read"]).await;

    // The older handshake.
    let hello = site
        .mcp(
            &key,
            "initialize",
            serde_json::json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }),
        )
        .await;
    assert_eq!(hello["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(hello["result"]["serverInfo"]["name"], "beranda");
    assert!(hello["result"].get("resultType").is_none());
    let note = serde_json::json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    assert_eq!(site.mcp_with(Some(&key), note, &[]).await.status(), StatusCode::ACCEPTED);
    let silent = serde_json::json!({ "jsonrpc": "2.0", "method": "tools/call", "params": { "name": "list_posts" } });
    assert_eq!(site.mcp_with(Some(&key), silent, &[]).await.status(), StatusCode::ACCEPTED, "nothing runs without an id");
    let old = site.mcp(&key, "tools/list", serde_json::json!({})).await;
    assert!(old["result"].get("ttlMs").is_none());
    let unknown = site.mcp(&key, "resources/list", serde_json::json!({})).await;
    assert_eq!(unknown["error"]["code"], -32601);

    // The stateless revision: every request names its version, and headers must agree with the body.
    let meta =
        serde_json::json!({ "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} });
    let ask = |method: &str, mut params: serde_json::Value| {
        params["_meta"] = meta.clone();
        serde_json::json!({ "jsonrpc": "2.0", "id": 7, "method": method, "params": params })
    };
    let modern = [("mcp-protocol-version", "2026-07-28")];
    let res =
        site.mcp_with(Some(&key), ask("server/discover", serde_json::json!({})), &[modern[0], ("mcp-method", "server/discover")]).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    let found: serde_json::Value = serde_json::from_str(&text(res).await).unwrap();
    assert_eq!(found["result"]["resultType"], "complete");
    assert_eq!(found["result"]["supportedVersions"][0], "2026-07-28");
    assert_eq!(found["result"]["cacheScope"], "private");

    let res = site.mcp_with(Some(&key), ask("tools/list", serde_json::json!({})), &modern).await;
    let listed: serde_json::Value = serde_json::from_str(&text(res).await).unwrap();
    assert_eq!(listed["result"]["resultType"], "complete");
    assert_eq!(listed["result"]["tools"][0]["inputSchema"]["type"], "object");

    let call = ask("tools/call", serde_json::json!({ "name": "list_posts", "arguments": {} }));
    let res = site.mcp_with(Some(&key), call.clone(), &[modern[0], ("mcp-method", "tools/call"), ("mcp-name", "list_posts")]).await;
    assert_eq!(res.status(), StatusCode::OK);
    let res = site.mcp_with(Some(&key), call.clone(), &[modern[0], ("mcp-method", "tools/call"), ("mcp-name", "list_media")]).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let said: serde_json::Value = serde_json::from_str(&text(res).await).unwrap();
    assert_eq!(said["error"]["code"], -32020);
    let res = site.mcp_with(Some(&key), call, &[modern[0], ("mcp-method", "tools/list")]).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);

    let res = site.mcp_with(Some(&key), ask("tools/list", serde_json::json!({})), &[("mcp-protocol-version", "2031-01-01")]).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let said: serde_json::Value = serde_json::from_str(&text(res).await).unwrap();
    assert_eq!(said["error"]["code"], -32022);
    assert_eq!(said["error"]["data"]["requested"], "2031-01-01");

    let res = site.mcp_with(Some(&key), ask("resources/list", serde_json::json!({})), &modern).await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let res = site.mcp_with(Some(&key), serde_json::json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }]), &[]).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST, "no batches");
}

impl Site {
    /// Signs in and returns the session cookie.
    async fn sign_in(&self, username: &str, password: &str) -> String {
        let res = self.post("/admin/login", &format!("username={username}&password={password}"), None).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER, "sign-in as {username}");
        cookie_of(&res)
    }

    /// Adds an author as the owner, opens their invitation and returns their session cookie.
    async fn author(&self, owner: &str, name: &str, username: &str, email: &str) -> String {
        let form = format!("name={}&username={username}&email={}", encode(name), encode(email));
        let res = self.post("/admin/authors", &form, Some(owner)).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store", "a page with a sign-in link is never cached");
        let page = text(res).await;
        let token = between(&page, "/admin/reset?token=", "<").to_string();
        let set = self.post("/admin/reset", &format!("token={token}&new={AUTHOR_PASSWORD}&confirm={AUTHOR_PASSWORD}"), None).await;
        assert_eq!(location(&set), "/admin/login?e=welcome");
        self.sign_in(username, AUTHOR_PASSWORD).await
    }

    async fn write(&self, cookie: &str, title: &str, action: &str) -> i64 {
        let form = format!(
            "kind=blog&title={}&summary=A+short+summary&body_md=Body+text+here&tags=rust&comments_open=on&action={action}",
            encode(title)
        );
        let res = self.post("/admin/posts/new", &form, Some(cookie)).await;
        assert_eq!(res.status(), StatusCode::SEE_OTHER);
        between(location(&res), "/admin/posts/", "?").parse().unwrap()
    }
}

const AUTHOR_PASSWORD: &str = "another-long-password";

#[tokio::test]
async fn an_author_is_invited_and_writes_only_their_own_posts() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let owners_post = site.write(&owner, "Owner post", "publish").await;
    let rina = site.author(&owner, "Rina Wijaya", "rina", "rina@example.com").await;

    let mine = site.write(&rina, "Rina writes", "publish").await;
    let list = text(site.get("/admin/posts?kind=blog", Some(&rina)).await).await;
    assert!(list.contains("Rina writes") && !list.contains("Owner post"), "an author sees only their own posts");
    let all = text(site.get("/admin/posts?kind=blog", Some(&owner)).await).await;
    assert!(
        all.contains("Rina writes") && all.contains("Owner post") && all.contains("· Rina Wijaya"),
        "the owner sees every post and who wrote it"
    );

    assert_eq!(site.get(&format!("/admin/posts/{owners_post}"), Some(&rina)).await.status(), StatusCode::NOT_FOUND);
    let edit = site.post(&format!("/admin/posts/{owners_post}"), "kind=blog&title=Taken+over&action=save", Some(&rina)).await;
    assert_eq!(edit.status(), StatusCode::NOT_FOUND);
    let bad = site.post(&format!("/admin/posts/{owners_post}"), "kind=blog&title=&action=save", Some(&rina)).await;
    assert_eq!(bad.status(), StatusCode::NOT_FOUND, "a form with a mistake in it gives nothing away either");
    assert_eq!(site.post(&format!("/admin/posts/{owners_post}/delete"), "", Some(&rina)).await.status(), StatusCode::NOT_FOUND);
    assert!(text(site.get("/blog/owner-post", None).await).await.contains("Owner post"), "the owner's post is untouched");

    assert_eq!(site.get(&format!("/admin/posts/{mine}"), Some(&rina)).await.status(), StatusCode::OK);
    assert_eq!(site.get(&format!("/admin/posts/{mine}"), Some(&owner)).await.status(), StatusCode::OK, "the owner can edit anyone's post");
    assert_eq!(site.post(&format!("/admin/posts/{mine}/delete"), "", Some(&rina)).await.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn an_author_is_kept_out_of_everything_but_writing() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let key = site.key(&owner, "Watcher", &["read"]).await;
    let rina = site.author(&owner, "Rina Wijaya", "rina", "").await;

    for path in ["/admin/gallery", "/admin/comments", "/admin/posts?kind=work", "/admin/posts/new?kind=work", "/admin/backup/status"] {
        assert_eq!(site.get(path, Some(&rina)).await.status(), StatusCode::FORBIDDEN, "{path}");
    }
    let closed = [
        ("/admin/settings", "section=home&name=Hijacked".to_string()),
        ("/admin/settings", "section=mail&smtp_host=evil.example.com&smtp_port=465&smtp_from=a%40example.com".to_string()),
        ("/admin/keys", format!("name=Mine&days=7&scope=write&current={AUTHOR_PASSWORD}")),
        ("/admin/keys/revoke", "id=1".to_string()),
        ("/admin/backup", format!("current={AUTHOR_PASSWORD}")),
        ("/admin/backup/run", String::new()),
        ("/admin/mail/test", String::new()),
        ("/admin/authors", "name=Friend&username=friend".to_string()),
        ("/admin/authors/1/link", String::new()),
        ("/admin/authors/1/remove", String::new()),
        ("/admin/comments/1", "action=approve".to_string()),
        ("/admin/gallery", "order=".to_string()),
        ("/admin/media/1/delete", String::new()),
        ("/admin/media/1", "alt=changed".to_string()),
        ("/admin/posts/new", "kind=work&title=Portfolio+piece&action=publish".to_string()),
    ];
    for (path, form) in closed {
        assert_eq!(site.post(path, &form, Some(&rina)).await.status(), StatusCode::FORBIDDEN, "{path}");
    }
    assert!(text(site.get("/", None).await).await.contains("Test Owner"), "the site's name is unchanged");
    let (failed, _) = site.tool(&key, "list_posts", serde_json::json!({ "kind": "blog" })).await;
    assert!(!failed, "the owner's key still works");

    let page = text(site.get("/admin/settings?tab=keys", Some(&rina)).await).await;
    assert!(page.contains("action=\"/admin/profile\"") && !page.contains("API keys"), "an owner-only tab falls back to the profile");
    assert!(!page.contains("tab=backup") && !page.contains("tab=authors") && page.contains("tab=security"));
    let home = text(site.get("/admin", Some(&rina)).await).await;
    assert!(!home.contains("/admin/comments") && !home.contains("/admin/gallery") && !home.contains("kind=work"));
    assert!(!home.contains("Comments waiting"));

    assert_eq!(site.upload("photo.jpg", &jpeg(300, 200), &rina).await.status(), StatusCode::SEE_OTHER, "authors can upload");
    let media = text(site.get("/admin/media", Some(&rina)).await).await;
    assert!(media.contains("photo.jpg") && !media.contains("Describe or delete"));
}

#[tokio::test]
async fn authors_get_a_page_and_a_byline() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.write(&owner, "Solo post", "publish").await;
    let alone = text(site.get("/blog/solo-post", None).await).await;
    assert!(!alone.contains("rel=\"author\""), "one account means no byline");
    assert_eq!(site.get("/author/test-owner", None).await.status(), StatusCode::OK);

    let form = "name=Rina+Wijaya&username=rina&email=rina%40example.com";
    let invited = text(site.post("/admin/authors", form, Some(&owner)).await).await;
    assert_eq!(site.get("/author/rina-wijaya", None).await.status(), StatusCode::NOT_FOUND, "no page before the invitation is used");
    let token = between(&invited, "/admin/reset?token=", "<").to_string();
    site.post("/admin/reset", &format!("token={token}&new={AUTHOR_PASSWORD}&confirm={AUTHOR_PASSWORD}"), None).await;
    let rina = site.sign_in("rina", AUTHOR_PASSWORD).await;
    site.write(&rina, "Field notes", "publish").await;
    site.write(&rina, "Still a draft", "save").await;

    let photo = site.upload("me.jpg", &jpeg(400, 400), &rina).await;
    assert_eq!(photo.status(), StatusCode::SEE_OTHER);
    let profile = "name=Rina+Wijaya&username=rina&email=rina%40example.com&bio=Writes+about+%3Cb%3Erivers%3C%2Fb%3E.&avatar_id=1";
    assert_eq!(site.post("/admin/profile", profile, Some(&rina)).await.status(), StatusCode::SEE_OTHER);

    let page = text(site.get("/author/rina-wijaya", None).await).await;
    assert!(page.contains("<h1 class=\"display h1\">Rina Wijaya</h1>") && page.contains("Field notes"));
    assert!(!page.contains("Still a draft") && !page.contains("Solo post"));
    assert!(page.contains("Writes about &#60;b&#62;rivers") || page.contains("Writes about &lt;b&gt;rivers"), "the bio is escaped");
    assert!(!page.contains("rina@example.com"), "the e-mail address never shows");
    assert!(page.contains("class=\"author-photo\" src=\"/media/"));
    assert!(page.contains("\"@type\":\"ProfilePage\"") && page.contains("og:type\" content=\"profile\""));

    let post = text(site.get("/blog/field-notes", None).await).await;
    assert!(post.contains("By <a rel=\"author\" href=\"/author/rina-wijaya\">Rina Wijaya</a>"));
    assert!(text(site.get("/blog", None).await).await.contains("· Rina Wijaya"));
    assert_eq!(site.get("/author/nobody", None).await.status(), StatusCode::NOT_FOUND);

    let draft = site.get("/blog/still-a-draft", Some(&rina)).await;
    assert_eq!(draft.status(), StatusCode::OK, "an author previews their own draft");
    site.write(&owner, "Owner draft", "save").await;
    assert_eq!(site.get("/blog/owner-draft", Some(&rina)).await.status(), StatusCode::NOT_FOUND, "but not someone else's");
    assert_eq!(site.get("/blog/still-a-draft", Some(&owner)).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_comment_from_an_authors_address_links_to_their_page() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.publish(&owner, "Open thread").await;
    site.author(&owner, "Rina Wijaya", "rina", "rina@example.com").await;

    let c = beranda_test_comment(&site, "Rina", "RINA@example.com", "From the author").await;
    assert_eq!(c, StatusCode::SEE_OTHER);
    let c = beranda_test_comment(&site, "Stranger", "someone@example.com", "From a reader").await;
    assert_eq!(c, StatusCode::SEE_OTHER);

    let queue = text(site.get("/admin/comments", Some(&owner)).await).await;
    assert_eq!(queue.matches("belongs to an author").count(), 1, "the moderator is told before approving");
    for id in [1, 2] {
        site.post(&format!("/admin/comments/{id}"), "action=approve", Some(&owner)).await;
    }
    let page = text(site.get("/blog/open-thread", None).await).await;
    assert!(page.contains("<a href=\"/author/rina-wijaya\">Rina</a></strong> <span class=\"tag-author\">Author</span>"));
    assert!(page.contains("<strong>Stranger</strong>"));
    assert!(!page.contains("example.com\"") && !page.contains("RINA@"), "addresses stay private");
}

/// Posts a comment the way the page's own form would, after the three-second wait it enforces.
async fn beranda_test_comment(site: &Site, name: &str, email: &str, body: &str) -> StatusCode {
    let page = text(site.get("/blog/open-thread", None).await).await;
    let (ts, sig) = (hidden_field(&page, "ts"), hidden_field(&page, "sig"));
    tokio::time::sleep(Duration::from_millis(3100)).await;
    let form = format!("name={}&email={}&body={}&ts={ts}&sig={sig}", encode(name), encode(email), encode(body));
    site.post("/blog/open-thread", &form, None).await.status()
}

#[tokio::test]
async fn the_owner_manages_authors() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let add = |form: &'static str| {
        let (site, owner) = (&site, &owner);
        async move { site.post("/admin/authors", form, Some(owner)).await.status() }
    };
    assert_eq!(add("name=&username=x").await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(add("name=Ok&username=has+space").await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(add("name=Ok&username=OWNER").await, StatusCode::UNPROCESSABLE_ENTITY, "usernames are unique whatever the case");
    assert_eq!(add("name=Ok&username=fine&email=not-an-address").await, StatusCode::UNPROCESSABLE_ENTITY);

    let rina = site.author(&owner, "Rina Wijaya", "rina", "rina@example.com").await;
    assert_eq!(
        add("name=Other&username=other&email=RINA%40example.com").await,
        StatusCode::UNPROCESSABLE_ENTITY,
        "one account per address"
    );
    assert_eq!(add("name=Rina+Wijaya&username=rina2").await, StatusCode::OK);
    let list = text(site.get("/admin/settings?tab=authors", Some(&owner)).await).await;
    assert!(list.contains("Invited") && list.contains("Password only") && list.contains("/author/rina-wijaya"));
    assert_eq!(site.get("/author/rina-wijaya-2", None).await.status(), StatusCode::NOT_FOUND);

    site.write(&rina, "Kept after leaving", "publish").await;
    let relink = site.post("/admin/authors/2/link", "", Some(&owner)).await;
    assert_eq!(relink.status(), StatusCode::OK);
    let token = between(&text(relink).await, "/admin/reset?token=", "<").to_string();
    let set = site.post("/admin/reset", &format!("token={token}&new=a-brand-new-password&confirm=a-brand-new-password"), None).await;
    assert_eq!(location(&set), "/admin/login?e=reset");
    assert!(site.get("/admin", Some(&rina)).await.status().is_redirection(), "a reset signs the old sessions out");
    let rina = site.sign_in("rina", "a-brand-new-password").await;

    assert_eq!(site.post("/admin/authors/1/link", "", Some(&owner)).await.status(), StatusCode::NOT_FOUND, "the owner has no such link");
    assert_eq!(site.post("/admin/authors/1/remove", "", Some(&owner)).await.status(), StatusCode::NOT_FOUND, "the owner can't be removed");
    assert_eq!(site.post("/admin/authors/99/remove", "", Some(&owner)).await.status(), StatusCode::NOT_FOUND);

    let gone = site.post("/admin/authors/2/remove", "", Some(&owner)).await;
    assert_eq!(location(&gone), "/admin/settings?tab=authors&n=author_removed");
    assert!(site.get("/admin", Some(&rina)).await.status().is_redirection(), "their session ended with the account");
    assert_eq!(site.post("/admin/login", "username=rina&password=a-brand-new-password", None).await.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(site.get("/author/rina-wijaya", None).await.status(), StatusCode::NOT_FOUND);
    let post = text(site.get("/blog/kept-after-leaving", None).await).await;
    assert!(post.contains("Kept after leaving") && post.contains("/author/test-owner"), "their post stays, under the owner");
    let log = text(site.get("/admin/settings?tab=activity", Some(&owner)).await).await;
    assert!(log.contains("Added an author") && log.contains("Removed an author"));
}

#[tokio::test]
async fn the_profile_guards_how_an_account_is_reached() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let rina = site.author(&owner, "Rina Wijaya", "rina", "rina@example.com").await;
    let save = |form: String| {
        let (site, rina) = (&site, &rina);
        async move { site.post("/admin/profile", &form, Some(rina)).await.status() }
    };
    let same = "username=rina&email=rina%40example.com";
    assert_eq!(save(format!("name=Rina+W&{same}&bio=Hello")).await, StatusCode::SEE_OTHER, "name and bio need no password");
    assert_eq!(site.get("/author/rina-w", None).await.status(), StatusCode::OK, "the page follows the name");
    assert_eq!(save(format!("name=&{same}")).await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save(format!("name=Rina&{same}&bio={}", "x".repeat(601))).await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save("name=Rina&username=owner&email=rina%40example.com".into()).await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save("name=Rina&username=rina&email=nope".into()).await, StatusCode::UNPROCESSABLE_ENTITY);

    let moved = "name=Rina&username=rina&email=thief%40example.com";
    assert_eq!(save(moved.into()).await, StatusCode::UNPROCESSABLE_ENTITY, "a new address needs the password");
    assert_eq!(save(format!("{moved}&current=wrong-password-here")).await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save(format!("name=Rina&username=rini&email=rina%40example.com&current={AUTHOR_PASSWORD}")).await, StatusCode::SEE_OTHER);
    site.sign_in("rini", AUTHOR_PASSWORD).await;
    assert!(site.get("/admin/settings?tab=profile", None).await.status().is_redirection());

    for _ in 0..5 {
        save(format!("{moved}&current=wrong-password-here")).await;
    }
    assert_eq!(save(format!("{moved}&current={AUTHOR_PASSWORD}")).await, StatusCode::TOO_MANY_REQUESTS, "password guessing is limited");
}

#[tokio::test]
async fn each_account_has_its_own_password_devices_and_two_step() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let key = site.key(&owner, "Robot", &["read"]).await;
    let rina = site.author(&owner, "Rina Wijaya", "rina", "rina@example.com").await;
    let phone = site.sign_in("rina", AUTHOR_PASSWORD).await;

    let devices = text(site.get("/admin/settings?tab=devices", Some(&owner)).await).await;
    assert!(devices.contains("1 device can"), "the owner sees only their own devices");
    assert!(text(site.get("/admin/settings?tab=devices", Some(&rina)).await).await.contains("2 devices can"));
    site.post("/admin/sessions/revoke", "", Some(&rina)).await;
    assert!(site.get("/admin", Some(&phone)).await.status().is_redirection());
    assert_eq!(site.get("/admin", Some(&owner)).await.status(), StatusCode::OK, "another account's sign-out doesn't reach the owner");

    let changed = site
        .post("/admin/password", &format!("current={AUTHOR_PASSWORD}&new=rinas-new-password&confirm=rinas-new-password"), Some(&rina))
        .await;
    assert_eq!(changed.status(), StatusCode::SEE_OTHER);
    let rina = cookie_of(&changed);
    assert_eq!(site.get("/admin", Some(&owner)).await.status(), StatusCode::OK);
    let (failed, _) = site.tool(&key, "list_posts", serde_json::json!({ "kind": "blog" })).await;
    assert!(!failed, "an author's password change leaves the owner's keys alone");
    site.sign_in("owner", PASSWORD).await;

    site.post("/admin/2fa/start", "", Some(&rina)).await;
    let page = text(site.get("/admin/settings?tab=security", Some(&rina)).await).await;
    let secret = between(&page, "class=\"secret\">", "<").to_string();
    let on = site.post("/admin/2fa/confirm", &format!("code={}", authenticator_code(&secret, unix_now())), Some(&rina)).await;
    assert_eq!(on.status(), StatusCode::OK);
    let codes = text(on).await;
    let recovery = between(&codes, "<li><code>", "<").to_string();

    let step = site.post("/admin/login", "username=rina&password=rinas-new-password", None).await;
    assert_eq!(location(&step), "/admin/login/code", "the author now needs a code");
    let step_cookie = cookie_of(&step);
    let wrong = site.post("/admin/login/code", "totp=000000", Some(&step_cookie)).await;
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);
    let ok = site.post("/admin/login/code", &format!("totp={recovery}"), Some(&step_cookie)).await;
    assert_eq!(location(&ok), "/admin");
    assert_eq!(
        location(&site.post("/admin/login", &format!("username=owner&password={PASSWORD}"), None).await),
        "/admin",
        "the owner still signs in with a password alone"
    );

    // A code step opened for one account can't be finished as another.
    let forged = step_cookie.replacen("=2.", "=1.", 1);
    assert_ne!(forged, step_cookie);
    assert!(location(&site.post("/admin/login/code", "totp=000000", Some(&forged)).await).starts_with("/admin/login?e=expired"));

    let off = site.post("/admin/2fa/off", "current=wrong-password-here", Some(&rina)).await;
    assert_eq!(off.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(site.post("/admin/2fa/off", "current=rinas-new-password", Some(&rina)).await.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_forgotten_password_is_reset_by_link() {
    let mail = || beranda::config::Mail { smtp_url: "smtp://127.0.0.1:1".into(), from: "site@example.com".into(), to: String::new() };
    let site = Site::with(|cfg| cfg.mail = Some(mail())).await;
    let owner = site.owner().await;
    let key = site.key(&owner, "Robot", &["read"]).await;
    site.post("/admin/profile", &format!("name=Test+Owner&username=owner&email=owner%40example.com&current={PASSWORD}"), Some(&owner))
        .await;

    let form = text(site.get("/admin/forgot", None).await).await;
    assert!(form.contains("action=\"/admin/forgot\""));
    assert!(text(site.get("/admin/login", None).await).await.contains("href=\"/admin/forgot\""));
    let known = text(site.post("/admin/forgot", "username=owner%40example.com", None).await).await;
    let unknown = text(site.post("/admin/forgot", "username=nobody", None).await).await;
    assert!(known.contains("a link is on its way"));
    assert_eq!(known, unknown, "the answer never says whether the account exists");

    assert_eq!(site.get("/admin/reset?token=made-up", None).await.status(), StatusCode::GONE);
    assert_eq!(site.get("/admin/reset", None).await.status(), StatusCode::GONE);
    let link = beranda::reset_link(&config(&site.dir), "owner").unwrap();
    let token = link.rsplit("token=").next().unwrap().to_string();
    assert!(beranda::reset_link(&config(&site.dir), "nobody").is_err());

    let page = site.get(&format!("/admin/reset?token={token}"), None).await;
    assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store");
    // "no-referrer" would make browsers post the form with `Origin: null`, which the origin check refuses.
    assert_eq!(page.headers()[header::REFERRER_POLICY], "same-origin");
    assert!(text(page).await.contains("Choose a new password"));
    let set = |new: &'static str, confirm: &'static str| {
        let (site, token) = (&site, &token);
        async move { site.post("/admin/reset", &format!("token={token}&new={new}&confirm={confirm}"), None).await }
    };
    assert_eq!(set("short", "short").await.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(set("long-enough-password", "different-password").await.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(location(&set("long-enough-password", "long-enough-password").await), "/admin/login?e=reset");
    assert_eq!(set("long-enough-password", "long-enough-password").await.status(), StatusCode::GONE, "a link works once");

    assert!(site.get("/admin", Some(&owner)).await.status().is_redirection(), "every device is signed out");
    assert_eq!(site.post("/admin/login", &format!("username=owner&password={PASSWORD}"), None).await.status(), StatusCode::UNAUTHORIZED);
    let owner = site.sign_in("owner", "long-enough-password").await;
    let res = site.mcp_with(Some(&key), serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }), &[]).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "the owner's reset ends every API key");
    assert!(text(site.get("/admin/login?e=reset", None).await).await.contains("Password changed. Sign in with the new one."));
    let log = text(site.get("/admin/settings?tab=activity", Some(&owner)).await).await;
    assert!(log.contains("Set a new password from an e-mailed link") && log.contains("Asked for a password reset link"));

    assert_eq!(site.post("/admin/forgot", "username=owner", None).await.status(), StatusCode::OK);
    assert_eq!(site.post("/admin/forgot", "username=owner", None).await.status(), StatusCode::TOO_MANY_REQUESTS, "three asks per address");
}

#[tokio::test]
async fn a_reset_keeps_two_step_sign_in() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.post("/admin/2fa/start", "", Some(&owner)).await;
    let page = text(site.get("/admin/settings?tab=security", Some(&owner)).await).await;
    let secret = between(&page, "class=\"secret\">", "<").to_string();
    site.post("/admin/2fa/confirm", &format!("code={}", authenticator_code(&secret, unix_now())), Some(&owner)).await;

    let token = beranda::reset_link(&config(&site.dir), "owner").unwrap().rsplit("token=").next().unwrap().to_string();
    site.post("/admin/reset", &format!("token={token}&new=long-enough-password&confirm=long-enough-password"), None).await;
    let step = site.post("/admin/login", "username=owner&password=long-enough-password", None).await;
    assert_eq!(location(&step), "/admin/login/code", "a stolen inbox alone doesn't open the account");
}

#[tokio::test]
async fn without_a_mail_server_the_forgot_page_says_what_to_do() {
    let site = Site::new().await;
    site.owner().await;
    let page = text(site.get("/admin/forgot", None).await).await;
    assert!(page.contains("beranda reset-password") && !page.contains("action=\"/admin/forgot\""));
    assert_eq!(site.post("/admin/forgot", "username=owner", None).await.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn the_mail_server_is_set_on_the_settings_page() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let save = |form: &'static str| {
        let (site, owner) = (&site, &owner);
        async move { site.post("/admin/settings", &format!("section=mail&{form}"), Some(owner)).await.status() }
    };
    let good = "smtp_host=SMTP.Example.com&smtp_port=587&smtp_security=starttls&smtp_user=mailer&smtp_pass=s3cret-smtp&smtp_from=site%40example.com";
    assert_eq!(save("smtp_host=not+a+host&smtp_port=465&smtp_from=site%40example.com").await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save("smtp_host=smtp.example.com&smtp_port=0&smtp_from=site%40example.com").await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save("smtp_host=smtp.example.com&smtp_port=465&smtp_from=nobody").await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(save(good).await, StatusCode::SEE_OTHER);

    let page = text(site.get("/admin/settings?tab=mail", Some(&owner)).await).await;
    assert!(page.contains("value=\"smtp.example.com\"") && page.contains("value=\"587\"") && page.contains("One is saved"));
    assert!(!page.contains("s3cret-smtp"), "the saved password is never sent back to the browser");
    assert!(page.contains("Add your e-mail address under"), "alerts still need an address");
    assert!(text(site.get("/admin/forgot", None).await).await.contains("action=\"/admin/forgot\""), "reset by e-mail is now offered");

    assert_eq!(
        save("smtp_host=smtp.example.com&smtp_port=587&smtp_security=starttls&smtp_user=mailer&smtp_from=site%40example.com").await,
        StatusCode::SEE_OTHER
    );
    assert!(
        text(site.get("/admin/settings?tab=mail", Some(&owner)).await).await.contains("One is saved"),
        "an empty box keeps the password"
    );

    site.post("/admin/settings", "section=links&email=owner%40example.com", Some(&owner)).await;
    let page = text(site.get("/admin/settings?tab=mail", Some(&owner)).await).await;
    assert!(page.contains("Sends one message to owner@example.com"));
    site.post("/admin/settings", "name=Everything+At+Once", Some(&owner)).await;
    assert!(
        text(site.get("/admin/settings?tab=mail", Some(&owner)).await).await.contains("smtp.example.com"),
        "a save of everything leaves the mail server alone"
    );

    assert_eq!(save("smtp_host=").await, StatusCode::SEE_OTHER);
    let page = text(site.get("/admin/settings?tab=mail", Some(&owner)).await).await;
    assert!(page.contains("Not saved yet.") && page.contains("Save a mail server first."));
}

#[tokio::test]
async fn a_test_e_mail_reports_what_the_server_said() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.post("/admin/settings", "section=links&email=owner%40example.com", Some(&owner)).await;
    let closed = "section=mail&smtp_host=localhost.invalid&smtp_port=465&smtp_pass=s3cret-smtp&smtp_user=u&smtp_from=site%40example.com";
    site.post("/admin/settings", closed, Some(&owner)).await;
    let res = site.post("/admin/mail/test", "", Some(&owner)).await;
    assert_eq!(res.status(), StatusCode::BAD_GATEWAY);
    let page = text(res).await;
    assert!(
        page.contains("The test e-mail didn&#39;t go out")
            || page.contains("The test e-mail didn't go out")
            || page.contains("didn&#x27;t go out")
    );
    assert!(!page.contains("s3cret-smtp"));
}

#[tokio::test]
async fn a_mail_server_from_the_environment_locks_the_form() {
    let mail =
        || beranda::config::Mail { smtp_url: "smtp://127.0.0.1:1".into(), from: "site@example.com".into(), to: "ops@example.com".into() };
    let site = Site::with(|cfg| cfg.mail = Some(mail())).await;
    let owner = site.owner().await;
    let page = text(site.get("/admin/settings?tab=mail", Some(&owner)).await).await;
    assert!(page.contains("BERANDA_SMTP_URL") && !page.contains("name=\"smtp_host\"") && page.contains("ops@example.com"));
    let res =
        site.post("/admin/settings", "section=mail&smtp_host=smtp.example.com&smtp_port=465&smtp_from=a%40example.com", Some(&owner)).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert_eq!(site.post("/admin/mail/test", "", Some(&owner)).await.status(), StatusCode::BAD_GATEWAY);
}

#[tokio::test]
async fn analytics_load_only_on_public_pages_and_only_when_set() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let csp = |res: &Response<Body>| res.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
    let home = site.get("/", None).await;
    assert!(!csp(&home).contains("google"));
    assert!(!text(home).await.contains("analytics.js"));

    let bad = site.post("/admin/settings", "section=site&utc_offset=%2B07%3A00&ga_id=UA-12345", Some(&owner)).await;
    assert_eq!(bad.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let inject = site.post("/admin/settings", "section=site&utc_offset=%2B07%3A00&ga_id=G-AB%22%3E%3Cscript%3E", Some(&owner)).await;
    assert_eq!(inject.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let good = site.post("/admin/settings", "section=site&utc_offset=%2B07%3A00&ga_id=g-ab12cd34ef", Some(&owner)).await;
    assert_eq!(good.status(), StatusCode::SEE_OTHER);

    let home = site.get("/", None).await;
    let policy = csp(&home);
    assert!(
        policy.contains("script-src 'self' https://www.googletagmanager.com")
            && policy.contains("connect-src 'self' https://*.google-analytics.com")
    );
    assert!(!policy.contains("unsafe-inline"));
    let html = text(home).await;
    let asset = between(&html, "<script src=\"", "/analytics.js\" data-id=\"G-AB12CD34EF\" defer>").rsplit('"').next().unwrap().to_string();
    let script = text(site.get(&format!("{asset}/analytics.js"), None).await).await;
    assert!(script.contains("doNotTrack") && script.contains("globalPrivacyControl"));

    let admin = site.get("/admin", Some(&owner)).await;
    assert!(!csp(&admin).contains("google"), "the admin never talks to Google");
    assert!(!text(admin).await.contains("analytics.js"));
    let missing = site.get("/admin/nothing-here", Some(&owner)).await;
    assert!(!csp(&missing).contains("google") && !text(missing).await.contains("analytics.js"));

    let tag = site.post("/admin/settings", "section=site&utc_offset=%2B07%3A00&ga_id=gtm-ab12cd3", Some(&owner)).await;
    assert_eq!(tag.status(), StatusCode::SEE_OTHER, "the id Google's install screen shows is taken too");
    assert!(text(site.get("/", None).await).await.contains("analytics.js\" data-id=\"GTM-AB12CD3\""));
    assert!(script.contains("gtm.js"));

    site.post("/admin/settings", "section=site&utc_offset=%2B07%3A00&ga_id=", Some(&owner)).await;
    assert!(!text(site.get("/", None).await).await.contains("analytics.js"));
}

#[tokio::test]
async fn the_footer_line_can_be_rewritten() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let home = text(site.get("/", None).await).await;
    assert!(home.contains("Test Owner. Built with <a href=\"https://github.com/budhilaw/beranda\">Beranda</a>."));

    let custom = encode("{year} {name} <b>bold</b> [Source](https://example.com/x?a=1&b=2) [bad](javascript:alert(1)) [in](/about) [open");
    let saved = site.post("/admin/settings", &format!("section=site&utc_offset=%2B07%3A00&footer={custom}"), Some(&owner)).await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);
    let home = text(site.get("/", None).await).await;
    let foot = between(&home, "<p class=\"foot-note\">", "</p>");
    assert!(foot.contains("Test Owner &lt;b&gt;bold&lt;/b&gt;"), "{foot}");
    assert!(foot.contains("<a href=\"https://example.com/x?a=1&amp;b=2\">Source</a>"));
    assert!(foot.contains("[bad](javascript:alert(1))") && !foot.contains("href=\"javascript"));
    assert!(foot.contains("<a href=\"/about\">in</a>") && foot.ends_with("[open"));
    assert!(!foot.contains("{year}") && !foot.contains("Beranda"));

    let long = site.post("/admin/settings", &format!("section=site&utc_offset=%2B07%3A00&footer={}", "x".repeat(301)), Some(&owner)).await;
    assert_eq!(long.status(), StatusCode::UNPROCESSABLE_ENTITY);
}

#[tokio::test]
async fn a_future_date_schedules_a_post() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let form = "kind=blog&title=Tomorrow&body_md=Later&published_at=2099-01-01T09%3A00&action=publish";
    let res = site.post("/admin/posts/new", form, Some(&owner)).await;
    assert_eq!(res.status(), StatusCode::SEE_OTHER);
    assert_eq!(site.get("/blog/tomorrow", None).await.status(), StatusCode::NOT_FOUND);
    assert!(!text(site.get("/sitemap.xml", None).await).await.contains("tomorrow"));
    assert!(!text(site.get("/llms.txt", None).await).await.contains("Tomorrow"));
    assert_eq!(site.get("/blog/tomorrow.md", None).await.status(), StatusCode::NOT_FOUND);

    let home = text(site.get("/admin", Some(&owner)).await).await;
    assert!(home.contains("Scheduled") && home.contains("goes live"));
    let editor = text(site.get("/admin/posts/1", Some(&owner)).await).await;
    assert!(editor.contains("It goes live on its own at that time"));
    assert!(text(site.get("/admin/posts?kind=blog", Some(&owner)).await).await.contains("status-scheduled"));

    let now = "kind=blog&title=Tomorrow&body_md=Later&published_at=2020-01-01T09%3A00&action=save";
    site.post("/admin/posts/1", now, Some(&owner)).await;
    assert_eq!(site.get("/blog/tomorrow", None).await.status(), StatusCode::OK, "moving the date back publishes it");
}

#[tokio::test]
async fn pages_describe_themselves_to_search_and_answer_engines() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.post("/admin/settings", "name=Test+Owner&description=Notes+on+small+software.&intro=I+write+things.&links=GitHub+%7C+https%3A%2F%2Fgithub.com%2Fexample&about=Hello&utc_offset=%2B07%3A00", Some(&owner)).await;
    site.write(&owner, "Why </script> breaks", "publish").await;

    let home = text(site.get("/", None).await).await;
    let data: serde_json::Value = serde_json::from_str(between(&home, "<script type=\"application/ld+json\">", "</script>")).unwrap();
    assert_eq!(data["@type"], "WebSite");
    assert_eq!(data["potentialAction"]["target"]["urlTemplate"], format!("{ORIGIN}/search?q={{search_term_string}}"));
    assert_eq!(data["publisher"]["sameAs"][0], "https://github.com/example");
    assert!(home.contains("name=\"robots\" content=\"max-image-preview:large"));

    let post = text(site.get("/blog/why-script-breaks", None).await).await;
    assert_eq!(post.matches("</script>").count(), post.matches("<script").count(), "a title can't close the data block");
    let blocks: Vec<serde_json::Value> = post
        .split("<script type=\"application/ld+json\">")
        .skip(1)
        .map(|part| serde_json::from_str(part.split("</script>").next().unwrap()).unwrap())
        .collect();
    let article = blocks.iter().find(|b| b["@type"] == "BlogPosting").expect("an article block");
    assert_eq!(article["headline"], "Why </script> breaks");
    assert_eq!(article["author"]["name"], "Test Owner");
    assert_eq!(article["author"]["url"], format!("{ORIGIN}/author/test-owner"));
    assert_eq!(article["keywords"], "rust");
    assert!(article["datePublished"].as_str().unwrap().ends_with('Z') && article["wordCount"] == 3);
    let trail = blocks.iter().find(|b| b["@type"] == "BreadcrumbList").expect("a breadcrumb block");
    assert_eq!(trail["itemListElement"].as_array().unwrap().len(), 3);
    for tag in [
        "og:type\" content=\"article\"",
        "article:published_time",
        "article:modified_time",
        "article:tag\" content=\"rust\"",
        "name=\"author\" content=\"Test Owner\"",
    ] {
        assert!(post.contains(tag), "missing {tag}");
    }
    assert!(post.contains("type=\"text/markdown\" href=\"/blog/why-script-breaks.md\""));

    let md = site.get("/blog/why-script-breaks.md", None).await;
    assert_eq!(md.headers()[header::CONTENT_TYPE], "text/markdown; charset=utf-8");
    assert_eq!(md.headers()["x-robots-tag"], "noindex");
    assert_eq!(md.headers()[header::LINK], format!("<{ORIGIN}/blog/why-script-breaks>; rel=\"canonical\""));
    let md = text(md).await;
    assert!(md.starts_with("# Why </script> breaks\n\n> A short summary\n\nBy Test Owner"));
    assert!(md.contains("Body text here"));
    assert_eq!(site.get("/blog/nothing.md", None).await.status(), StatusCode::NOT_FOUND);

    let llms = text(site.get("/llms.txt", None).await).await;
    assert!(llms.starts_with("# Test Owner\n\n> Notes on small software.\n\n## Blog\n\n"));
    assert!(llms.contains(&format!("- [Why </script> breaks]({ORIGIN}/blog/why-script-breaks.md): A short summary")));
    assert!(llms.contains(&format!("- [About]({ORIGIN}/about)")) && !llms.contains("## Work"));
    let full = text(site.get("/llms-full.txt", None).await).await;
    assert!(full.contains("# Why </script> breaks") && full.contains("Body text here"));

    let robots = text(site.get("/robots.txt", None).await).await;
    assert!(robots.contains("Disallow: /admin") && robots.contains("Disallow: /search") && robots.contains("Sitemap: "));
    let map = text(site.get("/sitemap.xml", None).await).await;
    assert!(map.contains("/tag/rust</loc>") && map.contains("/author/test-owner</loc>") && map.contains("<lastmod>"));
    let feed = text(site.get("/feed.xml", None).await).await;
    assert!(feed.contains("<dc:creator>Test Owner</dc:creator>") && feed.contains("rel=\"self\""));

    assert!(text(site.get("/search?q=script", None).await).await.contains("content=\"noindex, follow\""));
    assert!(text(site.get("/nothing-here", None).await).await.contains("content=\"noindex, follow\""));
    let about = text(site.get("/about", None).await).await;
    assert!(about.contains("\"@type\":\"AboutPage\""));
    assert!(text(site.get("/tag/rust", None).await).await.contains("BreadcrumbList"));
}

#[tokio::test]
async fn a_long_blog_names_its_neighbouring_pages() {
    let site = Site::new().await;
    let owner = site.owner().await;
    for n in 0..13 {
        site.publish(&owner, &format!("Post+{n}")).await;
    }
    let first = text(site.get("/blog", None).await).await;
    assert!(first.contains(&format!("rel=\"next\" href=\"{ORIGIN}/blog?page=2\"")) && !first.contains("rel=\"prev\""));
    let second = text(site.get("/blog?page=2", None).await).await;
    assert!(
        second.contains(&format!("rel=\"prev\" href=\"{ORIGIN}/blog\""))
            && second.contains(&format!("rel=\"canonical\" href=\"{ORIGIN}/blog?page=2\""))
    );
}

#[tokio::test]
async fn a_backup_from_the_settings_page_runs_in_the_background() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let none = site.post("/admin/backup/run", "", Some(&owner)).await;
    assert_eq!(none.status(), StatusCode::BAD_REQUEST, "nowhere to send one without a bucket");
    let status = site.get("/admin/backup/status", Some(&owner)).await;
    assert_eq!(status.headers()[header::CACHE_CONTROL], "no-store");
    let state: serde_json::Value = serde_json::from_str(&text(status).await).unwrap();
    assert_eq!(state["busy"], false);
    assert!(site.get("/admin/backup/status", None).await.status().is_redirection());
}

#[tokio::test]
async fn a_single_owner_database_is_carried_over() {
    use r2d2_sqlite::rusqlite::Connection;
    let dir = std::env::temp_dir().join(format!("beranda-test-{}-upgrade", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let old = [
        include_str!("../migrations/001_init.sql"),
        include_str!("../migrations/002_more.sql"),
        include_str!("../migrations/003_activity.sql"),
        include_str!("../migrations/004_wib.sql"),
        include_str!("../migrations/005_storage.sql"),
        include_str!("../migrations/006_api_keys.sql"),
    ];
    {
        let conn = Connection::open(dir.join("beranda.db")).unwrap();
        for sql in old {
            conn.execute_batch(sql).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO admin (id, username, password_hash) VALUES (1, 'budi', 'not-a-real-hash');
             INSERT OR REPLACE INTO settings (key, value) VALUES ('name', 'Budi Santoso'), ('email', 'budi@example.com');
             INSERT INTO posts (kind, slug, title, body_md, status, published_at, created_at, updated_at)
             VALUES ('blog', 'from-before', 'From before', 'Old words', 'published', 1600000000, 1600000000, 1600000000);
             PRAGMA user_version = 6;",
        )
        .unwrap();
    }

    let link = beranda::reset_link(&config(&dir), "budi@example.com").unwrap();
    let (router, token) = beranda::build(config(&dir)).await.unwrap();
    assert!(token.is_none(), "the owner already exists, so there is no setup link");
    let site = Site { router, token: String::new(), dir };

    assert_eq!(site.get("/author/budi-santoso", None).await.status(), StatusCode::OK, "the owner gets an author page");
    let post = text(site.get("/blog/from-before", None).await).await;
    assert!(post.contains("Old words") && post.contains("\"name\":\"Budi Santoso\""));
    let token = link.rsplit("token=").next().unwrap();
    let set = site.post("/admin/reset", &format!("token={token}&new=long-enough-password&confirm=long-enough-password"), None).await;
    assert_eq!(location(&set), "/admin/login?e=reset");
    let cookie = site.sign_in("budi", "long-enough-password").await;
    let profile = text(site.get("/admin/settings?tab=profile", Some(&cookie)).await).await;
    assert!(profile.contains("value=\"budi@example.com\"") && profile.contains("tab=authors"));
}

type Store = std::sync::Arc<std::sync::Mutex<std::collections::BTreeMap<String, Vec<u8>>>>;

/// A stand-in for object storage and for a chat webhook: it keeps what it is sent, by path.
struct Cloud {
    url: String,
    store: Store,
}

impl Cloud {
    async fn start() -> Self {
        let store = Store::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let kept = store.clone();
        let app = Router::new().fallback(move |req: Request<Body>| {
            let store = kept.clone();
            async move { Cloud::answer(store, req).await }
        });
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Cloud { url, store }
    }

    async fn answer(store: Store, req: Request<Body>) -> Response<Body> {
        let (parts, body) = req.into_parts();
        let sent = body.collect().await.unwrap().to_bytes().to_vec();
        let path = parts.uri.path().trim_start_matches('/').to_string();
        let reply = |status: StatusCode, body: String| Response::builder().status(status).body(Body::from(body)).unwrap();
        if path.starts_with("broken") {
            let said = "<Error><Code>InternalError</Code><Message>The bucket is closed</Message></Error>";
            return reply(StatusCode::INTERNAL_SERVER_ERROR, said.into());
        }
        let mut store = store.lock().unwrap();
        match parts.method.as_str() {
            "PUT" => {
                let data = match parts.headers.get("x-amz-copy-source") {
                    Some(from) => match store.get(from.to_str().unwrap().trim_start_matches('/')) {
                        Some(found) => found.clone(),
                        None => return reply(StatusCode::NOT_FOUND, "<Code>NoSuchKey</Code>".into()),
                    },
                    None => sent,
                };
                store.insert(path, data);
                reply(StatusCode::OK, String::new())
            }
            "POST" => {
                store.insert(path, sent);
                reply(StatusCode::OK, String::new())
            }
            "DELETE" => {
                store.remove(&path);
                reply(StatusCode::NO_CONTENT, String::new())
            }
            _ if !path.contains('/') => {
                // Two keys a page, so the client has to follow the continuation token.
                let query = parts.uri.query().unwrap_or("").replace("%2F", "/");
                let value = |name: &str| query.split('&').find_map(|pair| pair.strip_prefix(name)).unwrap_or("").to_string();
                let (prefix, after) = (format!("{path}/{}", value("prefix=")), value("continuation-token="));
                let keys: Vec<(&str, usize)> = store
                    .iter()
                    .filter(|(key, _)| key.starts_with(&prefix))
                    .map(|(key, data)| (&key[path.len() + 1..], data.len()))
                    .filter(|(key, _)| *key > after.as_str())
                    .collect();
                let mut xml = String::from("<ListBucketResult>");
                for (key, size) in keys.iter().take(2) {
                    xml.push_str(&format!("<Contents><Key>{key}</Key><Size>{size}</Size></Contents>"));
                }
                if keys.len() > 2 {
                    xml.push_str(&format!("<NextContinuationToken>{}</NextContinuationToken>", keys[1].0));
                }
                reply(StatusCode::OK, xml + "</ListBucketResult>")
            }
            _ => match store.get(&path) {
                Some(found) => Response::builder().body(Body::from(found.clone())).unwrap(),
                None => reply(StatusCode::NOT_FOUND, "<Error><Code>NoSuchKey</Code><Message>Nothing there</Message></Error>".into()),
            },
        }
    }

    fn keys(&self, prefix: &str) -> Vec<String> {
        self.store.lock().unwrap().keys().filter(|k| k.starts_with(prefix)).cloned().collect()
    }

    fn storage(&self, backups: &str) -> beranda::config::Storage {
        beranda::config::Storage {
            endpoint: self.url.clone(),
            region: "auto".into(),
            access_key: "test-access".into(),
            secret_key: "test-secret".into(),
            media: Some(("photos".into(), "http://cdn.test".into())),
            backup_bucket: Some(backups.into()),
        }
    }
}

impl Site {
    /// Starts a backup from the settings page and waits for the background job to end.
    async fn back_up(&self, owner: &str) {
        let started = self.post("/admin/backup/run", "", Some(owner)).await;
        assert_eq!(location(&started), "/admin/settings?tab=backup&n=backup_started");
        for _ in 0..200 {
            let state: serde_json::Value = serde_json::from_str(&text(self.get("/admin/backup/status", Some(owner)).await).await).unwrap();
            if state["busy"] == false {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the backup never finished");
    }
}

#[tokio::test]
async fn photos_and_backups_go_to_object_storage() {
    let cloud = Cloud::start().await;
    let storage = cloud.storage("vault");
    let site = Site::with(|cfg| cfg.storage = Some(storage)).await;
    let owner = site.owner().await;

    assert_eq!(site.upload("wide.jpg", &jpeg(1600, 1200), &owner).await.status(), StatusCode::SEE_OTHER);
    let photos = cloud.keys("photos/");
    assert!(photos.len() >= 2, "the photo and its smaller copies are in the bucket: {photos:?}");
    assert_eq!(std::fs::read_dir(site.dir.join("media")).unwrap().count(), 0, "nothing stays on the disk");
    let name = photos[0].trim_start_matches("photos/");
    let hop = site.get(&format!("/media/{name}"), None).await;
    assert_eq!(hop.status(), StatusCode::PERMANENT_REDIRECT);
    assert_eq!(location(&hop), format!("http://cdn.test/{name}"));
    assert_eq!(site.get("/media/..%2Fberanda.db", None).await.status(), StatusCode::NOT_FOUND);

    site.post("/admin/settings", "section=icons&icon_id=1", Some(&owner)).await;
    assert_eq!(cloud.keys("photos/icon-").len(), 1, "the tab icon is made from the stored photo");
    site.post("/admin/settings", "section=icons&icon_id=", Some(&owner)).await;
    assert!(cloud.keys("photos/icon-").is_empty());

    for day in ["20200101", "20200102", "20200103", "20200104"] {
        cloud.store.lock().unwrap().insert(format!("vault/db/beranda-{day}-030000.db"), vec![0; 2048]);
    }
    site.back_up(&owner).await;
    let kept = cloud.keys("vault/db/");
    assert_eq!(kept.len(), 3, "the newest three stay: {kept:?}");
    assert!(!kept.iter().any(|k| k.contains("20200101") || k.contains("20200102")));
    let fresh = cloud.store.lock().unwrap().get(kept.last().unwrap()).unwrap().clone();
    assert!(fresh.starts_with(b"SQLite format 3"));
    let page = text(site.get("/admin/settings?tab=backup", Some(&owner)).await).await;
    assert!(page.contains("3 backups") && page.contains("2 old backups removed"), "the page lists what the bucket holds");
    let log = text(site.get("/admin/settings?tab=activity", Some(&owner)).await).await;
    assert!(log.contains("2 old backups removed"));

    assert_eq!(site.post("/admin/media/1/delete", "", Some(&owner)).await.status(), StatusCode::SEE_OTHER);
    assert!(cloud.keys("photos/").is_empty(), "a deleted photo leaves the public bucket");
    assert_eq!(cloud.keys("vault/deleted/").len(), photos.len(), "and waits in the private one");
}

#[tokio::test]
async fn a_failed_backup_is_reported_not_hidden() {
    let cloud = Cloud::start().await;
    let storage = cloud.storage("broken");
    let site = Site::with(|cfg| cfg.storage = Some(storage)).await;
    let owner = site.owner().await;
    site.back_up(&owner).await;
    let page = text(site.get("/admin/settings?tab=backup", Some(&owner)).await).await;
    assert!(page.contains("500 InternalError The bucket is closed"), "the owner sees what storage said");
    assert!(!page.contains("test-secret"));
    let log = text(site.get("/admin/settings?tab=activity", Some(&owner)).await).await;
    assert!(log.contains("The bucket is closed"));
    site.back_up(&owner).await;
}

#[tokio::test]
async fn an_upload_that_storage_refuses_adds_nothing() {
    let cloud = Cloud::start().await;
    let mut storage = cloud.storage("vault");
    storage.media = Some(("broken".into(), "http://cdn.test".into()));
    let site = Site::with(|cfg| cfg.storage = Some(storage)).await;
    let owner = site.owner().await;
    let res = site.upload("wide.jpg", &jpeg(800, 600), &owner).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(text(res).await.contains("Storage said: 500 InternalError The bucket is closed"));
    assert!(!text(site.get("/admin/media", Some(&owner)).await).await.contains("wide.jpg"));
    assert_eq!(std::fs::read_dir(site.dir.join("media")).unwrap().count(), 0);
}

#[tokio::test(start_paused = true)]
async fn backups_run_on_their_schedule_and_old_deleted_photos_are_cleared() {
    let cloud = Cloud::start().await;
    let storage = cloud.storage("vault");
    let site = Site::with(|cfg| cfg.storage = Some(storage)).await;
    let owner = site.owner().await;
    site.upload("wide.jpg", &jpeg(800, 600), &owner).await;
    site.post("/admin/media/1/delete", "", Some(&owner)).await;
    assert!(!cloud.keys("vault/deleted/").is_empty());
    {
        let conn = r2d2_sqlite::rusqlite::Connection::open(site.dir.join("beranda.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        assert!(conn.execute("UPDATE trash SET deleted_at = 1000", []).unwrap() > 0);
    }
    let saved = site.post("/admin/settings", "section=backup&backup_every=6&backup_keep=30", Some(&owner)).await;
    assert_eq!(saved.status(), StatusCode::SEE_OTHER);

    // The clock is the test's own, so the minute between checks passes at once.
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_secs(61)).await;
        if cloud.keys("vault/db/").len() == 1 && cloud.keys("vault/deleted/").is_empty() {
            break;
        }
    }
    assert_eq!(cloud.keys("vault/db/").len(), 1, "a backup was taken without anyone asking");
    assert!(cloud.keys("vault/deleted/").is_empty(), "photos deleted over 30 days ago are gone for good");
    let page = text(site.get("/admin/settings?tab=backup", Some(&owner)).await).await;
    assert!(page.contains("1 backup") && page.contains("Every 6 hours"));
}

#[tokio::test]
async fn local_photos_can_be_moved_to_a_bucket_later() {
    let cloud = Cloud::start().await;
    let site = Site::new().await;
    let owner = site.owner().await;
    site.upload("wide.jpg", &jpeg(1600, 1200), &owner).await;
    let local = std::fs::read_dir(site.dir.join("media")).unwrap().count();
    assert!(local >= 2);

    assert!(beranda::migrate_media(&config(&site.dir)).is_err(), "it says what to set first");
    let (dir, storage) = (site.dir.clone(), cloud.storage("vault"));
    let moved = tokio::task::spawn_blocking(move || {
        let mut cfg = config(&dir);
        cfg.storage = Some(storage);
        beranda::migrate_media(&cfg)
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(moved, local);
    assert_eq!(cloud.keys("photos/").len(), local);
    assert_eq!(std::fs::read_dir(site.dir.join("media")).unwrap().count(), 0);

    let (dir, mut storage) = (site.dir.clone(), cloud.storage("vault"));
    storage.media = None;
    let unset = tokio::task::spawn_blocking(move || {
        let mut cfg = config(&dir);
        cfg.storage = Some(storage);
        beranda::migrate_media(&cfg)
    });
    assert!(unset.await.unwrap().is_err());
}

#[tokio::test]
async fn a_new_comment_pings_the_owners_webhook() {
    let cloud = Cloud::start().await;
    let hook = format!("{}/hook/secret-token", cloud.url);
    let site = Site::with(|cfg| cfg.notify_url = Some(hook)).await;
    let owner = site.owner().await;
    site.publish(&owner, "Open thread").await;
    assert_eq!(beranda_test_comment(&site, "Dewi", "dewi@example.com", "First!").await, StatusCode::SEE_OTHER);
    let mut sent = Vec::new();
    for _ in 0..100 {
        sent = cloud.store.lock().unwrap().get("hook/secret-token").cloned().unwrap_or_default();
        if !sent.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let note: serde_json::Value = serde_json::from_slice(&sent).expect("the webhook got a JSON note");
    let line = note["text"].as_str().unwrap();
    assert!(line.contains("New comment from Dewi") && line.contains("Open thread") && line.ends_with("/admin/comments"));
    assert!(!line.contains("dewi@example.com"), "the address stays on the site");
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = (chunk[0] as u32) << 16 | (*chunk.get(1).unwrap_or(&0) as u32) << 8 | *chunk.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            out.push(if i <= chunk.len() { ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char } else { '=' });
        }
    }
    out
}

#[tokio::test]
async fn a_key_with_every_permission_runs_the_whole_site() {
    use serde_json::json;
    let site = Site::new().await;
    let owner = site.owner().await;
    let key = site.key(&owner, "Everything", &["read", "write", "upload", "publish", "comments"]).await;
    let fails = |name: &'static str, args: serde_json::Value, expected: &'static str| {
        let (site, key) = (&site, &key);
        async move {
            let (failed, said) = site.tool(key, name, args).await;
            assert!(failed && said.as_str().unwrap_or("").contains(expected), "{name} said {said}, wanted {expected}");
        }
    };

    let (failed, photo) =
        site.tool(&key, "upload_media", json!({ "filename": "hill.jpg", "data_base64": base64(&jpeg(900, 600)), "alt": " A hill " })).await;
    assert!(!failed && photo["alt"] == "A hill", "{photo}");
    let photo_id = photo["id"].as_i64().unwrap();
    fails("upload_media", json!({ "filename": "x.jpg" }), "data_base64 is required").await;
    fails("upload_media", json!({ "filename": "x.jpg", "data_base64": "***" }), "isn't valid base64").await;
    fails("upload_media", json!({ "filename": "x.jpg", "data_base64": "" }), "between 1 byte and 8 MB").await;
    fails("upload_media", json!({ "filename": 7, "data_base64": "QQ==" }), "filename has to be text").await;

    let (failed, renamed) = site.tool(&key, "set_media_alt", json!({ "id": photo_id, "alt": "Green hill at dawn" })).await;
    assert!(!failed && renamed["alt"] == "Green hill at dawn");
    fails("set_media_alt", json!({ "id": 99, "alt": "x" }), "Nothing has that id").await;
    fails("set_media_alt", json!({ "alt": "x" }), "id is required").await;
    fails("set_media_alt", json!({ "id": -4, "alt": "x" }), "whole number above zero").await;
    let (failed, library) = site.tool(&key, "list_media", json!({ "limit": 5 })).await;
    assert!(!failed && library["media"][0]["alt"] == "Green hill at dawn");

    let (failed, shown) =
        site.tool(&key, "add_to_gallery", json!({ "items": [{ "media_id": photo_id, "caption": "  Dawn  " }, { "media_id": 77 }] })).await;
    assert!(!failed && shown["in_gallery"] == 1 && shown["asked"] == 2, "{shown}");
    assert!(text(site.get("/gallery", None).await).await.contains("Dawn"));
    fails("add_to_gallery", json!({}), "items is required").await;
    fails("add_to_gallery", json!({ "items": [{ "caption": "no photo" }] }), "Every item needs a media_id").await;
    fails("add_to_gallery", json!({ "items": "all" }), "items has to be a list").await;
    fails("remove_from_gallery", json!({}), "media_ids, or all: true").await;
    fails("remove_from_gallery", json!({ "media_ids": [photo_id], "all": true }), "not both").await;
    fails("remove_from_gallery", json!({ "media_ids": ["x"] }), "whole numbers above zero").await;
    let (failed, gone) = site.tool(&key, "remove_from_gallery", json!({ "media_ids": [photo_id, 77] })).await;
    assert!(!failed && gone["removed"] == 1 && gone["left_in_gallery"] == 0, "{gone}");
    assert!(!text(site.get("/gallery", None).await).await.contains("Dawn"));
    let (_, library) = site.tool(&key, "list_media", json!({ "limit": 5 })).await;
    assert!(library["media"][0]["id"] == photo_id, "the file stays in the library");
    site.tool(&key, "add_to_gallery", json!({ "items": [{ "media_id": photo_id }] })).await;
    let (failed, gone) = site.tool(&key, "remove_from_gallery", json!({ "all": true })).await;
    assert!(!failed && gone["removed"] == 1 && gone["left_in_gallery"] == 0, "{gone}");
    let (failed, gone) = site.tool(&key, "remove_from_gallery", json!({ "all": true })).await;
    assert!(!failed && gone["removed"] == 0, "emptying an empty gallery is fine");

    let project = json!({
        "kind": "work", "title": "Harbour map", "summary": "A map of the harbour.", "body_md": "Drawn by hand.",
        "role": "Cartographer", "client": "Port office", "year": "2025", "link": "https://example.com/map",
        "tags": ["maps", "ink, pen"], "media_ids": [photo_id], "thumb_id": photo_id, "comments_open": false,
    });
    let (failed, draft) = site.tool(&key, "save_draft", project).await;
    assert!(!failed, "{draft}");
    let id = draft["id"].as_i64().unwrap();
    let (_, read) = site.tool(&key, "get_post", json!({ "id": id })).await;
    assert_eq!(
        (read["role"].as_str(), read["client"].as_str(), read["year"].as_str()),
        (Some("Cartographer"), Some("Port office"), Some("2025"))
    );
    assert!(read["thumb_id"] == photo_id && read["media"][0]["id"] == photo_id && read["comments_open"] == false, "{read}");
    let (failed, _) = site.tool(&key, "save_draft", json!({ "id": id, "thumb_id": null, "comments_open": true })).await;
    assert!(!failed);
    let (_, read) = site.tool(&key, "get_post", json!({ "id": id })).await;
    assert!(read["thumb_id"].is_null() && read["comments_open"] == true);

    fails("save_draft", json!({ "id": id, "comments_open": "yes" }), "comments_open has to be true or false").await;
    fails("save_draft", json!({ "id": id, "tags": "maps" }), "tags has to be a list").await;
    fails("save_draft", json!({ "id": id, "tags": vec!["t"; 13] }), "tags takes at most 12 entries").await;
    fails("save_draft", json!({ "id": id, "title": "x".repeat(201) }), "title is longer than 200 characters").await;
    fails("save_draft", json!({ "id": id, "body_md": "<script>alert(1)</script>" }), "only Markdown is accepted").await;
    fails("save_draft", json!({ "id": 99, "title": "Ghost" }), "Nothing has that id").await;
    fails("publish_post", json!({}), "id is required").await;

    let (failed, _) = site.tool(&key, "publish_post", json!({ "id": id, "published_at": "2099-01-01T09:00" })).await;
    assert!(!failed);
    assert_eq!(site.get("/work/harbour-map", None).await.status(), StatusCode::NOT_FOUND, "a future date schedules it");
    let (failed, _) = site.tool(&key, "publish_post", json!({ "id": id, "published_at": "2020-01-01T09:00" })).await;
    assert!(!failed);
    let page = text(site.get("/work/harbour-map", None).await).await;
    assert!(page.contains("Cartographer") && page.contains("Port office") && page.contains("\"@type\":\"CreativeWork\""));
    let md = text(site.get("/work/harbour-map.md", None).await).await;
    assert!(md.starts_with("# Harbour map") && md.contains("Drawn by hand."));
    let index = text(site.get("/work", None).await).await;
    assert!(index.contains("Harbour map") && index.contains("BreadcrumbList"));
    assert!(text(site.get("/llms.txt", None).await).await.contains("## Work"));
    let (failed, _) = site.tool(&key, "unpublish_post", json!({ "id": id })).await;
    assert!(!failed);
    assert_eq!(site.get("/work/harbour-map", None).await.status(), StatusCode::NOT_FOUND);

    site.publish(&owner, "Open thread").await;
    for (name, body) in [("Dewi", "Lovely post"), ("Spam", "Buy now"), ("Agus", "Hello there")] {
        assert_eq!(beranda_test_comment(&site, name, "reader@example.com", body).await, StatusCode::SEE_OTHER);
    }
    let (_, waiting) = site.tool(&key, "list_comments", json!({})).await;
    let waiting = waiting["comments"].as_array().unwrap().clone();
    assert_eq!(waiting.len(), 3);
    assert_eq!(waiting[0]["email"], "reader@example.com");
    let id_of = |name: &str| waiting.iter().find(|c| c["author"] == name).unwrap()["id"].as_i64().unwrap();
    for (name, action, outcome) in [("Dewi", "approve", "approved"), ("Spam", "reject", "rejected"), ("Agus", "delete", "deleted")] {
        let (failed, done) = site.tool(&key, "moderate_comment", json!({ "id": id_of(name), "action": action })).await;
        assert!(!failed && done["outcome"] == outcome, "{done}");
    }
    let (_, approved) = site.tool(&key, "list_comments", json!({ "status": "approved" })).await;
    let (_, rejected) = site.tool(&key, "list_comments", json!({ "status": "rejected" })).await;
    assert!(approved["comments"][0]["author"] == "Dewi" && rejected["comments"][0]["author"] == "Spam");
    let thread = text(site.get("/blog/open-thread", None).await).await;
    assert!(thread.contains("Lovely post") && !thread.contains("Buy now") && !thread.contains("Hello there"));
    fails("moderate_comment", json!({ "id": id_of("Dewi"), "action": "praise" }), "approve, reject or delete").await;
    fails("moderate_comment", json!({ "id": 999, "action": "approve" }), "Nothing has that id").await;

    let unknown = site.mcp(&key, "tools/call", json!({ "name": "drop_everything" })).await;
    assert!(unknown["error"]["message"].as_str().unwrap().contains("no tool with that name"));
    let shaped = site.mcp(&key, "tools/call", json!({ "name": "list_posts", "arguments": "all" })).await;
    assert!(shaped["error"]["message"].as_str().unwrap().contains("arguments has to be an object"));
    let bare = site.mcp(&key, "tools/call", json!({ "name": "list_media", "arguments": null })).await;
    assert!(bare["result"]["isError"] == false);

    let send = |body: serde_json::Value| {
        let (site, key) = (&site, &key);
        async move { site.mcp_with(Some(key), body, &[]).await.status() }
    };
    assert_eq!(send(json!([{ "jsonrpc": "2.0", "id": 1, "method": "ping" }])).await, StatusCode::BAD_REQUEST);
    assert_eq!(send(json!({ "jsonrpc": "2.0", "id": 1 })).await, StatusCode::BAD_REQUEST);
    assert_eq!(send(json!({ "jsonrpc": "1.0", "id": 1, "method": "ping" })).await, StatusCode::BAD_REQUEST);
    assert_eq!(send(json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list", "params": [] })).await, StatusCode::BAD_REQUEST);
    assert_eq!(send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })).await, StatusCode::ACCEPTED);
    let raw = Request::post("/mcp")
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .body(Body::from("{not json"))
        .unwrap();
    assert_eq!(site.send(raw).await.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn a_comment_with_a_mistake_is_sent_back_and_floods_are_stopped() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.publish(&owner, "Open thread").await;
    let page = text(site.get("/blog/open-thread", None).await).await;
    let (ts, sig) = (hidden_field(&page, "ts"), hidden_field(&page, "sig"));
    let fast = site.post("/blog/open-thread", &format!("name=Bot&body=Too+quick&ts={ts}&sig={sig}"), None).await;
    assert_eq!(fast.status(), StatusCode::SEE_OTHER, "a script is told it worked");
    tokio::time::sleep(Duration::from_millis(3100)).await;

    let long_name = "n".repeat(61);
    let long_body = "b".repeat(4001);
    let cases = [
        ("name=&body=Hello+there".to_string(), "Add a name"),
        (format!("name={long_name}&body=Hello+there"), "under 60 characters"),
        ("name=Dewi&email=not-an-address&body=Hello+there".to_string(), "doesn&#39;t look right"),
        ("name=Dewi&body=x".to_string(), "Write a comment before sending"),
        (format!("name=Dewi&body={long_body}"), "over 4,000 characters"),
    ];
    for (form, expected) in cases {
        let res = site.post("/blog/open-thread", &format!("{form}&ts={ts}&sig={sig}"), None).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{expected}");
        let page = text(res).await.replace("&#x27;", "&#39;");
        assert!(page.contains(expected), "missing: {expected}");
    }
    assert!(!text(site.get("/admin/comments", Some(&owner)).await).await.contains("Hello there"), "none of it reached the queue");
    let good = format!("name=Dewi&body=Hello+there&ts={ts}&sig={sig}");
    for _ in 0..5 {
        assert_eq!(site.post("/blog/open-thread", &good, None).await.status(), StatusCode::SEE_OTHER);
    }
    assert_eq!(site.post("/blog/open-thread", &good, None).await.status(), StatusCode::TOO_MANY_REQUESTS, "five comments per ten minutes");
    assert_eq!(text(site.get("/admin/comments", Some(&owner)).await).await.matches("Hello there").count(), 5);
}

#[tokio::test]
async fn with_turnstile_on_the_forms_need_its_check() {
    let keys = beranda::config::Turnstile { site_key: "0xTESTSITEKEY".into(), secret: "test-secret-value".into() };
    let site = Site::with(|cfg| cfg.turnstile = Some(keys)).await;
    let owner = site.owner().await;
    site.publish(&owner, "Open thread").await;

    let login = site.get("/admin/login", None).await;
    let policy = login.headers()[header::CONTENT_SECURITY_POLICY].to_str().unwrap().to_string();
    assert!(policy.contains("script-src 'self' https://challenges.cloudflare.com"));
    let html = text(login).await;
    assert!(html.contains("data-sitekey=\"0xTESTSITEKEY\"") && !html.contains("test-secret-value"));

    let res = site.post("/admin/login", &format!("username=owner&password={PASSWORD}"), None).await;
    assert_ne!(res.status(), StatusCode::SEE_OTHER, "the right password alone isn't enough");
    assert!(text(res).await.contains("The check under the password"));
    let huge = "x".repeat(2049);
    let res = site.post("/admin/login", &format!("username=owner&password={PASSWORD}&check={huge}"), None).await;
    assert_ne!(res.status(), StatusCode::SEE_OTHER);

    assert!(text(site.get("/blog/open-thread", None).await).await.contains("cf-turnstile"));
    assert_eq!(beranda_test_comment(&site, "Dewi", "", "Hello there").await, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(text(site.get("/admin/settings?tab=security", Some(&owner)).await).await.contains("Turnstile"));
}

#[tokio::test]
async fn behind_a_trusted_proxy_the_visitors_own_address_is_used() {
    let site = Site::with(|cfg| cfg.trust_proxy = true).await;
    let owner = site.owner().await;
    let attempt = |name: &'static str, value: &'static str| {
        let site = &site;
        async move {
            let req = Request::post("/admin/login")
                .header(header::ORIGIN, ORIGIN)
                .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
                .header(name, value)
                .body(Body::from("username=owner&password=wrong-password-here"))
                .unwrap();
            site.send(req).await.status()
        }
    };
    assert_eq!(attempt("x-forwarded-for", "203.0.113.9, 198.51.100.7").await, StatusCode::UNAUTHORIZED);
    assert_eq!(attempt("cf-connecting-ip", "192.0.2.44").await, StatusCode::UNAUTHORIZED);
    assert_eq!(attempt("x-forwarded-for", "not an address").await, StatusCode::UNAUTHORIZED);
    let log = text(site.get("/admin/settings?tab=activity", Some(&owner)).await).await;
    assert!(log.contains("198.51.100.7") && log.contains("192.0.2.44"));
    assert!(!log.contains("203.0.113.9"), "the part of the header a visitor can write is ignored");
}

#[tokio::test]
async fn the_small_admin_pages_answer_as_expected() {
    let site = Site::new().await;
    let owner = site.owner().await;

    assert_eq!(location(&site.get("/admin/login/code", None).await), "/admin/login", "no code step without a password first");
    let notices = [
        ("saved", "Saved."),
        ("published", "live on the site now"),
        ("unpublished", "Moved back to drafts"),
        ("deleted", "Deleted."),
        ("uploaded", "Upload finished."),
        ("approved", "Comment approved"),
        ("rejected", "Comment rejected"),
        ("backed_up", "Backup finished"),
        ("mail_sent", "Test e-mail sent"),
        ("password", "Password changed"),
        ("key_revoked", "Key revoked"),
        ("revoked", "Signed out on the other devices"),
        ("revoked-one", "Signed out on that device"),
        ("twostep_off", "Two-step sign-in is off"),
        ("backup_started", "Backup started"),
        ("backup_running", "A backup is already going"),
        ("author_removed", "Author removed"),
    ];
    for (code, expected) in notices {
        assert!(text(site.get(&format!("/admin?n={code}"), Some(&owner)).await).await.contains(expected), "{code}");
    }
    assert!(!text(site.get("/admin?n=%3Cscript%3E", Some(&owner)).await).await.contains("<script>alert"));

    let preview = site.post("/admin/preview", "body_md=%23+Title%0A%0ASome+**bold**+text", Some(&owner)).await;
    assert_eq!(preview.headers()[header::CONTENT_TYPE], "text/html; charset=utf-8");
    assert!(text(preview).await.contains("<strong>bold</strong>"));
    let anon = site.post("/admin/preview", "body_md=x", None).await;
    assert!(!anon.status().is_success(), "previews are for signed-in writers: {}", anon.status());

    let blank = site.post("/admin/posts/new", "kind=work&title=&role=Builder&client=Someone&tags=a%2Cb&action=save", Some(&owner)).await;
    assert_eq!(blank.status(), StatusCode::UNPROCESSABLE_ENTITY);
    let page = text(blank).await;
    assert!(page.contains("value=\"Builder\"") && page.contains("value=\"Someone\""), "what was typed is kept");

    let change = |form: &'static str| {
        let (site, owner) = (&site, &owner);
        async move { site.post("/admin/password", form, Some(owner)).await.status() }
    };
    assert_eq!(
        change("current=wrong-password-here&new=a-new-long-password&confirm=a-new-long-password").await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(change("current=correct-horse-battery&new=short&confirm=short").await, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        change("current=correct-horse-battery&new=a-new-long-password&confirm=another-long-password").await,
        StatusCode::UNPROCESSABLE_ENTITY
    );

    let card = site.get("/share.png", None).await;
    assert_eq!(card.headers()[header::CONTENT_TYPE], "image/png");
    assert_eq!(site.get("/work", None).await.status(), StatusCode::OK);

    let out = site.post("/admin/logout", "", Some(&owner)).await;
    assert_eq!(location(&out), "/admin/login");
    assert!(site.get("/admin", Some(&owner)).await.status().is_redirection(), "the session is gone on the server too");
    assert_eq!(location(&site.post("/admin/logout", "", None).await), "/admin/login");
}

fn png_with_alpha(edge: u32) -> Vec<u8> {
    let mut out = Vec::new();
    image::RgbaImage::from_pixel(edge, edge, image::Rgba([10, 200, 120, 90]))
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

fn mp4() -> Vec<u8> {
    let mut bytes = b"\0\0\0\x18ftypisom\0\0\0\0isomiso2".to_vec();
    bytes.resize(4096, 0);
    bytes
}

#[tokio::test]
async fn uploads_are_judged_by_what_they_are_not_what_they_are_called() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let refused = |name: &'static str, bytes: Vec<u8>, expected: &'static str| {
        let (site, owner) = (&site, &owner);
        async move {
            let res = site.upload(name, &bytes, owner).await;
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{name}");
            let page = text(res).await;
            assert!(page.contains(expected), "{name}: wanted {expected}");
        }
    };
    refused("clip.mov", b"\0\0\0\x14ftypqt  \0\0\0\0qt  ".to_vec(), "Convert .mov and .heic first").await;
    refused("photo.jpg", b"<?php echo 1; ?>".to_vec(), "isn&#39;t a JPEG").await;
    let mut big = jpeg(10, 10);
    big.resize(5 * 1024 * 1024 + 10, 0);
    refused("huge.jpg", big, "is larger than the").await;
    let nothing = Request::post("/admin/media")
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &owner)
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=x")
        .body(Body::from("--x\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nhi\r\n--x--\r\n"))
        .unwrap();
    assert!(text(site.send(nothing).await).await.contains("Choose at least one file"));

    assert_eq!(site.upload("logo.png", &png_with_alpha(300), &owner).await.status(), StatusCode::SEE_OTHER);
    assert_eq!(site.upload("clip.mp4", &mp4(), &owner).await.status(), StatusCode::SEE_OTHER);
    let mut webm = vec![0x1a, 0x45, 0xdf, 0xa3];
    webm.resize(2048, 0);
    assert_eq!(
        site.upload("renamed.jpg", &webm, &owner).await.status(),
        StatusCode::SEE_OTHER,
        "a WebM is kept as a WebM whatever its name"
    );

    let library: serde_json::Value = serde_json::from_str(&text(site.get("/admin/media.json", Some(&owner)).await).await).unwrap();
    let files: Vec<&str> = library.as_array().unwrap().iter().map(|m| m["url"].as_str().unwrap_or("")).collect();
    assert!(files.iter().any(|f| f.ends_with(".webm")) && files.iter().any(|f| f.ends_with(".mp4")), "{files:?}");
    assert!(files.iter().any(|f| f.ends_with(".webp") || f.ends_with(".png")), "a see-through image keeps its transparency: {files:?}");
    let video = files.iter().find(|f| f.ends_with(".mp4")).unwrap();
    let served = site.get(video, None).await;
    assert_eq!(served.headers()[header::CONTENT_TYPE], "video/mp4");

    let json = Request::post("/admin/media")
        .header(header::ORIGIN, ORIGIN)
        .header(header::COOKIE, &owner)
        .header(header::ACCEPT, "application/json")
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=x");
    let mut body = b"--x\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.jpg\"\r\n\r\n".to_vec();
    body.extend_from_slice(&jpeg(200, 100));
    body.extend_from_slice(b"\r\n--x--\r\n");
    let added: serde_json::Value = serde_json::from_str(&text(site.send(json.body(Body::from(body)).unwrap()).await).await).unwrap();
    assert_eq!(added.as_array().unwrap().len(), 1);

    let ids = "1%2C2%2C4";
    assert_eq!(location(&site.post("/admin/gallery/add", &format!("media_ids={ids}"), Some(&owner)).await), "/admin/gallery?n=saved");
    let wall = text(site.get("/admin/gallery?n=saved", Some(&owner)).await).await;
    assert!(wall.contains("Saved.") && wall.contains("/media/"));
    assert_eq!(site.get("/gallery", None).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn video_uploads_can_be_switched_off() {
    let site = Site::with(|cfg| cfg.video_uploads = false).await;
    let owner = site.owner().await;
    let res = site.upload("clip.mp4", &mp4(), &owner).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    assert!(text(res).await.contains("video uploads are off"));
}

#[tokio::test]
async fn the_owner_moderates_comments_from_the_queue() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.publish(&owner, "Open thread").await;
    site.publish(&owner, "Open thread").await;
    site.publish(&owner, "Open thread").await;
    assert_eq!(site.get("/blog/open-thread-3", None).await.status(), StatusCode::OK, "a taken address gets a number");
    for (name, body) in [("Dewi", "Lovely post"), ("Spam", "Buy now"), ("Agus", "Hello there")] {
        assert_eq!(beranda_test_comment(&site, name, "", body).await, StatusCode::SEE_OTHER);
    }
    let act = |id: i64, form: &'static str| {
        let (site, owner) = (&site, &owner);
        async move { site.post(&format!("/admin/comments/{id}"), form, Some(owner)).await }
    };
    assert_eq!(act(1, "action=praise").await.status(), StatusCode::BAD_REQUEST);
    assert_eq!(location(&act(1, "action=approve&back=%2Fadmin").await), "/admin?n=approved");
    assert!(
        location(&act(2, "action=reject&back=https%3A%2F%2Fevil.example").await).starts_with("/admin/comments"),
        "only the admin's own pages are gone back to"
    );
    assert!(location(&act(3, "action=delete").await).starts_with("/admin/comments"));
    assert!(act(99, "action=approve").await.status().is_redirection());

    assert!(text(site.get("/admin/comments?status=approved", Some(&owner)).await).await.contains("Lovely post"));
    let rejected = text(site.get("/admin/comments?status=rejected", Some(&owner)).await).await;
    assert!(rejected.contains("Buy now") && !rejected.contains("Hello there"));
    let log = text(site.get("/admin/settings?tab=activity", Some(&owner)).await).await;
    assert!(log.contains("From Dewi") && log.contains("From Spam") && log.contains("From Agus"));
}

#[tokio::test]
async fn invitations_and_reset_links_go_out_by_e_mail_when_there_is_a_mail_server() {
    let mail = || beranda::config::Mail { smtp_url: "smtp://127.0.0.1:1".into(), from: "site@example.com".into(), to: String::new() };
    let site = Site::with(|cfg| cfg.mail = Some(mail())).await;
    let owner = site.owner().await;
    let invited = site.post("/admin/authors", "name=Rina+Wijaya&username=rina&email=rina%40example.com", Some(&owner)).await;
    assert_eq!(invited.status(), StatusCode::OK);
    let page = text(invited).await;
    assert!(page.contains("/admin/reset?token="), "the link is shown as well, in case the e-mail never arrives");
    let token = between(&page, "/admin/reset?token=", "<").to_string();
    assert_eq!(site.post("/admin/forgot", "username=rina", None).await.status(), StatusCode::OK, "an invited account gets no reset link");
    site.post("/admin/reset", &format!("token={token}&new={AUTHOR_PASSWORD}&confirm={AUTHOR_PASSWORD}"), None).await;

    assert_eq!(site.post("/admin/forgot", "username=rina", None).await.status(), StatusCode::OK);
    assert_eq!(
        site.post("/admin/forgot", "username=RINA%40example.com", None).await.status(),
        StatusCode::OK,
        "asking again so soon sends nothing new"
    );
    let rina = site.sign_in("rina", AUTHOR_PASSWORD).await;
    assert_eq!(site.get("/admin", Some(&rina)).await.status(), StatusCode::OK, "asking for a link changes nothing until it is used");
    let links = "section=links&email=owner%40example.com&links=".to_string()
        + &encode(
            "GitHub | https://github.com/example\nX | https://x.com/example\nInstagram | https://www.instagram.com/example\nThreads | https://threads.net/@example\nFacebook | https://fb.com/example\nLinkedIn | https://linkedin.com/in/example\nBlog | https://example.org",
        );
    assert_eq!(site.post("/admin/settings", &links, Some(&owner)).await.status(), StatusCode::SEE_OTHER);
    let home = text(site.get("/", None).await).await;
    for icon in ["#github", "#x\"", "#instagram", "#threads", "#facebook", "#linkedin", "#link\""] {
        assert!(home.contains(icon), "missing icon {icon}");
    }
}

impl Site {
    async fn json(&self, path: &str, body: serde_json::Value, cookie: Option<&str>) -> Response<Body> {
        let mut req = Request::post(path)
            .header(header::ORIGIN, ORIGIN)
            .header(header::CONTENT_TYPE, "application/json")
            .header(header::ACCEPT, "application/json");
        if let Some(cookie) = cookie {
            req = req.header(header::COOKIE, cookie);
        }
        self.send(req.body(Body::from(body.to_string())).unwrap()).await
    }

    /// Opens a page the way a browser would, so the visit is counted.
    async fn visit(&self, path: &str, agent: &str, extra: &[(&str, &str)]) -> StatusCode {
        let mut req = Request::get(path).header(header::USER_AGENT, agent);
        for (name, value) in extra {
            req = req.header(*name, *value);
        }
        self.send(req.body(Body::empty()).unwrap()).await.status()
    }

    fn db(&self) -> r2d2_sqlite::rusqlite::Connection {
        let conn = r2d2_sqlite::rusqlite::Connection::open(self.dir.join("beranda.db")).unwrap();
        conn.busy_timeout(Duration::from_secs(5)).unwrap();
        conn
    }
}

const BROWSER: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 Safari/605.1.15";

async fn json_of(res: Response<Body>) -> serde_json::Value {
    serde_json::from_str(&text(res).await).unwrap()
}

fn base64url(bytes: &[u8]) -> String {
    base64(bytes).trim_end_matches('=').replace('+', "-").replace('/', "_")
}

fn sha256(bytes: &[u8]) -> Vec<u8> {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).to_vec()
}

/// A passkey kept in the test, standing in for a phone or a security key.
struct Authenticator {
    key: p256::ecdsa::SigningKey,
    id: Vec<u8>,
    count: u32,
}

impl Authenticator {
    fn new(seed: u8) -> Self {
        Authenticator { key: p256::ecdsa::SigningKey::from_slice(&[seed; 32]).unwrap(), id: vec![seed; 20], count: 0 }
    }

    fn client_data(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
        serde_json::json!({ "type": kind, "challenge": challenge, "origin": origin, "crossOrigin": false }).to_string().into_bytes()
    }

    fn data(&mut self, flags: u8, with_key: bool) -> Vec<u8> {
        self.count += 1;
        let mut out = sha256(b"localhost");
        out.push(flags);
        out.extend_from_slice(&self.count.to_be_bytes());
        if with_key {
            let point = self.key.verifying_key().to_sec1_point(false);
            let point = point.as_bytes();
            out.extend_from_slice(&[0u8; 16]);
            out.extend_from_slice(&(self.id.len() as u16).to_be_bytes());
            out.extend_from_slice(&self.id);
            out.extend_from_slice(&[0xa5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
            out.extend_from_slice(&point[1..33]);
            out.extend_from_slice(&[0x22, 0x58, 0x20]);
            out.extend_from_slice(&point[33..65]);
        }
        out
    }

    /// What the browser sends back after `navigator.credentials.create`.
    fn made(&mut self, challenge: &str, name: &str) -> serde_json::Value {
        let client = Self::client_data("webauthn.create", challenge, ORIGIN);
        let data = self.data(0x45, true);
        serde_json::json!({ "name": name, "clientDataJSON": base64url(&client), "authenticatorData": base64url(&data) })
    }

    /// What the browser sends back after `navigator.credentials.get`.
    fn answer(&mut self, challenge: &str, origin: &str, flags: u8) -> serde_json::Value {
        use p256::ecdsa::signature::Signer;
        let client = Self::client_data("webauthn.get", challenge, origin);
        let data = self.data(flags, false);
        let signature: p256::ecdsa::Signature = self.key.sign(&[&data[..], &sha256(&client)[..]].concat());
        serde_json::json!({
            "id": base64url(&self.id),
            "clientDataJSON": base64url(&client),
            "authenticatorData": base64url(&data),
            "signature": base64url(signature.to_der().as_bytes()),
        })
    }
}

async fn login_challenge(site: &Site) -> String {
    let options = json_of(site.json("/admin/passkey/login/options", serde_json::json!({}), None).await).await;
    assert_eq!(options["rpId"], "localhost");
    assert_eq!(options["userVerification"], "required");
    options["challenge"].as_str().unwrap().to_string()
}

#[tokio::test]
async fn a_passkey_signs_in_without_the_password() {
    let site = Site::new().await;
    let owner = site.owner().await;
    assert!(!text(site.get("/admin/login", None).await).await.contains("data-passkey-login"), "no button until a passkey exists");

    let wrong = site.json("/admin/passkey/register/options", serde_json::json!({ "password": "not-the-password" }), Some(&owner)).await;
    assert_eq!(wrong.status(), StatusCode::BAD_REQUEST);
    assert!(json_of(wrong).await["error"].as_str().unwrap().contains("password"));
    assert_ne!(
        site.json("/admin/passkey/register/options", serde_json::json!({ "password": PASSWORD }), None).await.status(),
        StatusCode::OK
    );

    let options =
        json_of(site.json("/admin/passkey/register/options", serde_json::json!({ "password": PASSWORD }), Some(&owner)).await).await;
    assert_eq!(options["rp"]["id"], "localhost");
    assert_eq!(options["pubKeyCredParams"][0]["alg"], -7);
    assert_eq!(options["authenticatorSelection"]["userVerification"], "required");
    let challenge = options["challenge"].as_str().unwrap().to_string();

    let mut phone = Authenticator::new(7);
    let made = phone.made(&challenge, "Phone");
    let added = site.json("/admin/passkey/register", made.clone(), Some(&owner)).await;
    assert_eq!(added.status(), StatusCode::OK);
    assert!(json_of(added).await["to"].as_str().unwrap().contains("n=passkey_added"));
    assert_eq!(site.json("/admin/passkey/register", made, Some(&owner)).await.status(), StatusCode::BAD_REQUEST, "a challenge works once");

    let security = text(site.get("/admin/settings?tab=security", Some(&owner)).await).await;
    assert!(security.contains("<strong>Phone</strong>") && security.contains("Not used yet."));
    assert!(text(site.get("/admin/login", None).await).await.contains("data-passkey-login"));
    let again =
        json_of(site.json("/admin/passkey/register/options", serde_json::json!({ "password": PASSWORD }), Some(&owner)).await).await;
    assert_eq!(again["excludeCredentials"][0]["id"], base64url(&phone.id), "the browser is told which passkeys exist already");

    let challenge = login_challenge(&site).await;
    let answer = phone.answer(&challenge, ORIGIN, 0x05);
    let res = site.json("/admin/passkey/login", answer.clone(), None).await;
    assert_eq!(res.status(), StatusCode::OK);
    let session = cookie_of(&res);
    assert_eq!(json_of(res).await["to"], "/admin");
    assert_eq!(site.get("/admin", Some(&session)).await.status(), StatusCode::OK);
    assert_eq!(site.json("/admin/passkey/login", answer, None).await.status(), StatusCode::BAD_REQUEST, "an answer can't be replayed");
    let activity = text(site.get("/admin/settings?tab=activity", Some(&owner)).await).await;
    assert!(activity.contains("Added a passkey") && activity.contains("With a passkey"));
    assert!(text(site.get("/admin/settings?tab=security", Some(&owner)).await).await.contains("Last used"));

    let challenge = login_challenge(&site).await;
    let elsewhere = phone.answer(&challenge, "http://evil.example", 0x05);
    assert_eq!(site.json("/admin/passkey/login", elsewhere, None).await.status(), StatusCode::BAD_REQUEST, "signed for another site");
    let challenge = login_challenge(&site).await;
    let unverified = phone.answer(&challenge, ORIGIN, 0x01);
    assert_eq!(site.json("/admin/passkey/login", unverified, None).await.status(), StatusCode::BAD_REQUEST, "no fingerprint or PIN");
    let challenge = login_challenge(&site).await;
    let mut forged = Authenticator::new(9);
    forged.id = phone.id.clone();
    forged.count = 50;
    assert_eq!(
        site.json("/admin/passkey/login", forged.answer(&challenge, ORIGIN, 0x05), None).await.status(),
        StatusCode::BAD_REQUEST,
        "the right name with the wrong key"
    );
    let challenge = login_challenge(&site).await;
    let mut cloned = Authenticator::new(7);
    assert_eq!(
        site.json("/admin/passkey/login", cloned.answer(&challenge, ORIGIN, 0x05), None).await.status(),
        StatusCode::BAD_REQUEST,
        "a counter that went backwards means a copy"
    );
    assert_eq!(
        site.json("/admin/passkey/login/options", serde_json::json!({}), None).await.status(),
        StatusCode::TOO_MANY_REQUESTS,
        "failed passkeys count against the same limit as wrong passwords"
    );
    let right = format!("username=owner&password={PASSWORD}");
    assert_eq!(site.post("/admin/login", &right, None).await.status(), StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_passkey_belongs_to_one_account_and_can_be_removed() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let rina = site.author(&owner, "Rina Wijaya", "rina", "rina@example.com").await;
    let key = site.key(&owner, "Robot", &["read", "write"]).await;

    let mut laptop = Authenticator::new(3);
    let asked = site.json("/admin/passkey/register/options", serde_json::json!({ "password": AUTHOR_PASSWORD }), Some(&rina)).await;
    let challenge = json_of(asked).await["challenge"].as_str().unwrap().to_string();
    let for_owner = site.json("/admin/passkey/register", laptop.made(&challenge, "Laptop"), Some(&owner)).await;
    assert_eq!(for_owner.status(), StatusCode::BAD_REQUEST, "a challenge made for one account doesn't work for another");
    let asked = site.json("/admin/passkey/register/options", serde_json::json!({ "password": AUTHOR_PASSWORD }), Some(&rina)).await;
    let challenge = json_of(asked).await["challenge"].as_str().unwrap().to_string();
    assert_eq!(site.json("/admin/passkey/register", laptop.made(&challenge, ""), Some(&rina)).await.status(), StatusCode::OK);

    let challenge = login_challenge(&site).await;
    let res = site.json("/admin/passkey/login", laptop.answer(&challenge, ORIGIN, 0x05), None).await;
    let session = cookie_of(&res);
    assert_eq!(site.get("/admin/stats", Some(&session)).await.status(), StatusCode::FORBIDDEN, "it signs in as the author it belongs to");
    assert!(!text(site.get("/admin/settings?tab=security", Some(&owner)).await).await.contains("passkey-list"), "the owner has none");

    let bearer = Request::post("/admin/passkey/register/options")
        .header(header::ORIGIN, ORIGIN)
        .header(header::CONTENT_TYPE, "application/json")
        .header(header::AUTHORIZATION, format!("Bearer {key}"))
        .body(Body::from(format!("{{\"password\":\"{PASSWORD}\"}}")))
        .unwrap();
    assert_ne!(site.send(bearer).await.status(), StatusCode::OK, "an API key can't add a passkey");

    assert_eq!(site.post("/admin/passkey/1/remove", "", Some(&owner)).await.status(), StatusCode::NOT_FOUND, "not the owner's to remove");
    assert_eq!(site.post("/admin/passkey/1/remove", "", Some(&rina)).await.status(), StatusCode::SEE_OTHER);
    let challenge = login_challenge(&site).await;
    assert_eq!(site.json("/admin/passkey/login", laptop.answer(&challenge, ORIGIN, 0x05), None).await.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn related_posts_share_a_tag_and_fall_back_to_the_newest() {
    let site = Site::new().await;
    let owner = site.owner().await;
    for (title, tags) in [("Rust one", "rust"), ("Rust two", "rust, web"), ("Gardening", "plants"), ("Rust three", "rust")] {
        let form = format!("kind=blog&title={}&body_md=Body&tags={}&action=publish", encode(title), encode(tags));
        assert_eq!(site.post("/admin/posts/new", &form, Some(&owner)).await.status(), StatusCode::SEE_OTHER);
    }
    let page = text(site.get("/blog/rust-one", None).await).await;
    let related = between(&page, "class=\"related\"", "</section>");
    assert!(related.contains("Related posts") && related.contains("Rust two") && related.contains("Rust three"));
    assert!(!related.contains("Gardening") && !related.contains(">Rust one<"));
    assert_eq!(related.matches("class=\"related-pic\"").count(), 2, "each one gets a picture or a colour block");
    assert!(related.contains("related-blank tone-"));

    let page = text(site.get("/blog/gardening", None).await).await;
    let related = between(&page, "class=\"related\"", "</section>");
    assert!(related.contains("More from the blog") && related.contains("Rust three"), "nothing shares its tag, so the newest are offered");

    let lone = Site::new().await;
    let owner = lone.owner().await;
    lone.publish(&owner, "Alone").await;
    assert!(!text(lone.get("/blog/alone", None).await).await.contains("class=\"related\""));
}

#[tokio::test]
async fn saving_keeps_older_versions_that_can_be_restored() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.post("/admin/posts/new", "kind=blog&title=Notes&body_md=first+line&action=save", Some(&owner)).await;
    let empty = text(site.get("/admin/posts/1/history", Some(&owner)).await).await;
    assert!(empty.contains("No older versions yet"));

    site.post("/admin/posts/1", "kind=blog&title=Notes&body_md=first+line%0Asecond+line&action=save", Some(&owner)).await;
    site.post("/admin/posts/1", "kind=blog&title=Notes&body_md=first+line%0Asecond+line&tags=diary&action=save", Some(&owner)).await;
    site.post("/admin/posts/1", "kind=blog&title=Better+notes&body_md=second+line%0Athird+line&action=save", Some(&owner)).await;
    assert!(
        text(site.get("/admin/posts/1", Some(&owner)).await).await.contains("2 older versions kept"),
        "a save that changes no words keeps nothing"
    );

    let history = text(site.get("/admin/posts/1/history", Some(&owner)).await).await;
    assert!(history.contains("history?rev=1") && history.contains("history?rev=2"));
    let first = text(site.get("/admin/posts/1/history?rev=1", Some(&owner)).await).await;
    assert!(first.contains("<del>Notes</del>") && first.contains("<ins>Better notes</ins>"));
    assert!(first.contains("</span>first line</del>") && first.contains("</span>third line</ins>"));
    assert_eq!(site.get("/admin/posts/1/history?rev=99", Some(&owner)).await.status(), StatusCode::NOT_FOUND);

    let restored = site.post("/admin/posts/1/restore", "rev=1", Some(&owner)).await;
    assert_eq!(restored.status(), StatusCode::SEE_OTHER);
    let editor = text(site.get("/admin/posts/1", Some(&owner)).await).await;
    assert!(editor.contains("value=\"Notes\"") && editor.contains("3 older versions kept"), "what was replaced is kept too");
    assert!(!editor.contains("third line"));

    let rina = site.author(&owner, "Rina Wijaya", "rina", "rina@example.com").await;
    assert_eq!(
        site.get("/admin/posts/1/history", Some(&rina)).await.status(),
        StatusCode::NOT_FOUND,
        "an author sees only their own posts"
    );
    assert_eq!(site.post("/admin/posts/1/restore", "rev=2", Some(&rina)).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_editor_keeps_unsaved_changes() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.post("/admin/posts/new", "kind=blog&title=Draft&body_md=saved+words&action=save", Some(&owner)).await;

    let kept = site.post("/admin/autosave", "post_id=1&kind=blog&title=Draft&body_md=typed+but+never+saved", Some(&owner)).await;
    assert_eq!(kept.status(), StatusCode::OK);
    assert!(json_of(kept).await["kept"].as_str().unwrap().contains(':'));
    let editor = text(site.get("/admin/posts/1", Some(&owner)).await).await;
    assert!(editor.contains("were never saved") && editor.contains("saved words") && !editor.contains("typed but never saved"));
    let opened = text(site.get("/admin/posts/1?draft=1", Some(&owner)).await).await;
    assert!(opened.contains("typed but never saved") && opened.contains("Nothing is saved until"));
    assert!(text(site.get("/blog/draft", Some(&owner)).await).await.contains("saved words"), "the post itself is untouched");

    let back = site.post("/admin/autosave/discard", "post_id=1&kind=blog", Some(&owner)).await;
    assert_eq!(location(&back), "/admin/posts/1");
    assert!(!text(site.get("/admin/posts/1", Some(&owner)).await).await.contains("were never saved"));

    site.post("/admin/autosave", "post_id=1&kind=blog&title=Draft&body_md=typed+again", Some(&owner)).await;
    site.post("/admin/posts/1", "kind=blog&title=Draft&body_md=typed+again&action=save", Some(&owner)).await;
    assert!(!text(site.get("/admin/posts/1", Some(&owner)).await).await.contains("were never saved"), "saving clears what was kept");

    site.post("/admin/autosave", "kind=blog&title=Brand+new&body_md=not+a+post+yet", Some(&owner)).await;
    let fresh = text(site.get("/admin/posts/new?kind=blog", Some(&owner)).await).await;
    assert!(fresh.contains("were never saved"));
    assert!(text(site.get("/admin/posts/new?kind=blog&draft=1", Some(&owner)).await).await.contains("not a post yet"));

    let rina = site.author(&owner, "Rina Wijaya", "rina", "rina@example.com").await;
    assert_eq!(site.post("/admin/autosave", "post_id=1&kind=blog&title=x&body_md=y", Some(&rina)).await.status(), StatusCode::NOT_FOUND);
    assert!(
        !text(site.get("/admin/posts/new?kind=blog", Some(&rina)).await).await.contains("were never saved"),
        "kept changes are per account"
    );
    assert_ne!(site.post("/admin/autosave", "post_id=1&kind=blog&title=x&body_md=y", None).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn a_post_can_have_a_twin_in_the_other_language() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.post("/admin/posts/new", "kind=blog&title=Hello&summary=A+greeting&body_md=Good+morning&tags=life&action=publish", Some(&owner))
        .await;
    site.publish(&owner, "Only English").await;

    let made = site.post("/admin/posts/1/translate", "", Some(&owner)).await;
    assert_eq!(location(&made), "/admin/posts/3?n=translation");
    assert_eq!(
        location(&site.post("/admin/posts/1/translate", "", Some(&owner)).await),
        "/admin/posts/3?n=translation",
        "one twin, not two"
    );
    let before = text(site.get("/blog/hello", None).await).await;
    assert!(!before.contains("hreflang"), "a draft translation isn't offered to readers");

    let form = "kind=blog&title=Halo&summary=Sebuah+salam&body_md=Selamat+pagi&tags=life&action=publish";
    assert_eq!(site.post("/admin/posts/3", form, Some(&owner)).await.status(), StatusCode::SEE_OTHER);

    let english = text(site.get("/blog/hello", None).await).await;
    assert!(english.contains("<html lang=\"en\"") && english.contains("Baca dalam Bahasa Indonesia"));
    assert!(english.contains(&format!("<link rel=\"alternate\" hreflang=\"id\" href=\"{ORIGIN}/blog/halo\">")));
    assert!(english.contains("hreflang=\"x-default\"") && english.contains("\"inLanguage\":\"en\""));
    let indonesian = text(site.get("/blog/halo", None).await).await;
    assert!(indonesian.contains("<html lang=\"id\"") && indonesian.contains("Read in English") && indonesian.contains("Selamat pagi"));
    assert!(!between(&english, "class=\"related\"", "</section>").contains("Halo"), "the twin isn't listed as a related post");

    let blog = text(site.get("/blog", None).await).await;
    assert!(
        blog.contains("Hello") && blog.contains("Only English") && !blog.contains("Halo"),
        "lists show the half in the site's language"
    );
    let feed = text(site.get("/feed.xml", None).await).await;
    assert!(feed.contains("/blog/hello<") && !feed.contains("/blog/halo"));
    let sitemap = text(site.get("/sitemap.xml", None).await).await;
    assert!(sitemap.contains("/blog/halo</loc>") && sitemap.contains("<xhtml:link rel=\"alternate\" hreflang=\"id\""));
    let admin = text(site.get("/admin/posts?kind=blog", Some(&owner)).await).await;
    assert!(admin.contains("also in ID") && admin.contains("also in EN"));

    let unlinked = "kind=blog&title=Halo&body_md=Selamat+pagi&twin_id=0&action=publish";
    site.post("/admin/posts/3", unlinked, Some(&owner)).await;
    assert!(!text(site.get("/blog/hello", None).await).await.contains("hreflang"));
    assert!(text(site.get("/blog", None).await).await.contains("Halo"), "on its own again, it is listed");
    let relinked = "kind=blog&title=Halo&body_md=Selamat+pagi&twin_id=1&action=publish";
    site.post("/admin/posts/3", relinked, Some(&owner)).await;
    assert!(text(site.get("/blog/hello", None).await).await.contains("hreflang=\"id\""));

    site.post("/admin/posts/3/delete", "", Some(&owner)).await;
    assert!(!text(site.get("/blog/hello", None).await).await.contains("hreflang"), "deleting one half frees the other");
}

#[tokio::test]
async fn page_views_are_counted_without_cookies() {
    let site = Site::new().await;
    let owner = site.owner().await;
    site.publish(&owner, "Counted").await;
    assert!(text(site.get("/admin/stats", Some(&owner)).await).await.contains("No views counted"));

    let from_search = [("referer", "https://www.example-search.com/?q=beranda"), ("host", "localhost:8080")];
    assert_eq!(site.visit("/blog/counted", BROWSER, &from_search).await, StatusCode::OK);
    site.visit("/blog/counted", BROWSER, &[("referer", "http://localhost:8080/blog"), ("host", "localhost:8080")]).await;
    site.visit("/", BROWSER, &[]).await;
    site.visit("/", "Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)", &[]).await;
    site.visit("/", "", &[]).await;
    site.visit("/", BROWSER, &[("sec-purpose", "prefetch")]).await;
    site.visit("/", BROWSER, &[("cookie", owner.as_str())]).await;
    site.visit("/blog/nothing-here", BROWSER, &[]).await;
    site.visit("/feed.xml", BROWSER, &[]).await;
    let page = site.send(Request::get("/blog/counted").header(header::USER_AGENT, BROWSER).body(Body::empty()).unwrap()).await;
    assert!(page.headers().get(header::SET_COOKIE).is_none(), "counting sets no cookie");

    let stats = text(site.get("/admin/stats", Some(&owner)).await).await;
    assert!(between(&stats, "Page views</dt><dd>", "<").eq("4"), "bots, the owner, prefetches, feeds and missing pages are left out");
    assert!(between(&stats, "Visitors</dt><dd>", "<").eq("1"));
    assert!(stats.contains("<a href=\"/blog/counted\">Counted</a><span class=\"num\">3</span>"));
    assert!(stats.contains("<span>example-search.com</span><span class=\"num\">1</span>") && !stats.contains(">localhost"));
    assert!(stats.contains("class=\"chart-bar\""));
    assert_eq!(site.get("/admin/stats?days=7", Some(&owner)).await.status(), StatusCode::OK);
    assert!(text(site.get("/admin/stats?days=12345", Some(&owner)).await).await.contains("30 days"), "an odd period falls back");
    let conn = site.db();
    let kept: String = conn
        .query_row("SELECT group_concat(sql, ' ') FROM sqlite_master WHERE name IN ('views', 'referrers', 'visitors')", [], |r| r.get(0))
        .unwrap();
    assert!(!kept.contains("ip") && !kept.contains("agent"), "no address or browser is stored");
    drop(conn);

    let rina = site.author(&owner, "Rina Wijaya", "rina", "rina@example.com").await;
    assert_eq!(site.get("/admin/stats", Some(&rina)).await.status(), StatusCode::FORBIDDEN);
    assert_eq!(site.get("/admin/stats", None).await.status(), StatusCode::SEE_OTHER);

    let page = text(site.get("/admin/settings?tab=site", Some(&owner)).await).await;
    assert!(page.contains("name=\"stats_on\" value=\"1\" checked"), "counting is on unless switched off");
    let off = format!("section=site&name=Test&lang=en&utc_offset={}", hidden_or(&page, "utc_offset", "0"));
    assert_eq!(site.post("/admin/settings", &off, Some(&owner)).await.status(), StatusCode::SEE_OTHER);
    site.visit("/", BROWSER, &[]).await;
    let stats = text(site.get("/admin/stats", Some(&owner)).await).await;
    assert!(stats.contains("Counting is switched off") && between(&stats, "Page views</dt><dd>", "<").eq("4"));
}

fn hidden_or(html: &str, name: &str, fallback: &str) -> String {
    let marker = format!("name=\"{name}\" value=\"");
    html.find(&marker).map_or(fallback.to_string(), |at| html[at + marker.len()..].split('"').next().unwrap().to_string())
}

/// A mail server that accepts everything and keeps it for the test to read.
struct Inbox {
    port: u16,
    messages: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl Inbox {
    fn start() -> Self {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let messages = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let kept = messages.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let kept = kept.clone();
                std::thread::spawn(move || {
                    let mut out = stream.try_clone().unwrap();
                    let mut lines = BufReader::new(stream).lines();
                    let _ = out.write_all(b"220 inbox.test ESMTP\r\n");
                    while let Some(Ok(line)) = lines.next() {
                        let verb = line.to_ascii_uppercase();
                        let reply: &[u8] = if verb.starts_with("EHLO") {
                            b"250-inbox.test\r\n250 8BITMIME\r\n"
                        } else if verb.starts_with("DATA") {
                            let _ = out.write_all(b"354 go on\r\n");
                            let mut message = String::new();
                            for line in lines.by_ref().map_while(Result::ok) {
                                if line == "." {
                                    break;
                                }
                                message.push_str(&line);
                                message.push('\n');
                            }
                            kept.lock().unwrap().push(message);
                            b"250 kept\r\n"
                        } else if verb.starts_with("QUIT") {
                            let _ = out.write_all(b"221 bye\r\n");
                            break;
                        } else {
                            b"250 ok\r\n"
                        };
                        let _ = out.write_all(reply);
                    }
                });
            }
        });
        Inbox { port, messages }
    }

    fn mail(&self) -> beranda::config::Mail {
        beranda::config::Mail { smtp_url: format!("smtp://127.0.0.1:{}", self.port), from: "site@example.com".into(), to: String::new() }
    }

    /// Waits for the inbox to hold `count` messages and returns them with quoted-printable undone.
    fn wait_for(&self, count: usize) -> Vec<String> {
        for _ in 0..250 {
            if self.messages.lock().unwrap().len() >= count {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        self.messages.lock().unwrap().iter().map(|m| m.replace("=\n", "").replace("=3D", "=")).collect()
    }
}

#[tokio::test(start_paused = true)]
async fn readers_subscribe_by_e_mail_and_hear_about_new_posts() {
    let inbox = Inbox::start();
    let mail = inbox.mail();
    let site = Site::with(|cfg| cfg.mail = Some(mail)).await;
    let owner = site.owner().await;
    site.publish(&owner, "Before anyone subscribed").await;
    assert_eq!(site.get("/subscribe", None).await.status(), StatusCode::NOT_FOUND, "off until the owner turns it on");
    assert!(!text(site.get("/blog", None).await).await.contains("action=\"/subscribe\""));
    assert_eq!(site.post("/admin/settings", "section=subscribers&subscribe_on=on", Some(&owner)).await.status(), StatusCode::SEE_OTHER);
    assert!(text(site.get("/blog", None).await).await.contains("action=\"/subscribe\""));
    assert!(text(site.get("/blog/before-anyone-subscribed", None).await).await.contains("action=\"/subscribe\""));

    let form = text(site.get("/subscribe", None).await).await;
    let (ts, sig) = (hidden_field(&form, "ts"), hidden_field(&form, "sig"));
    let ask = |email: &str, website: &str| format!("email={}&website={website}&ts={ts}&sig={sig}", encode(email));
    let hasty = site.post("/subscribe", &ask("hasty@example.com", ""), None).await;
    assert_eq!(location(&hasty), "/subscribe?sent=1", "a form sent the instant it loaded is dropped without saying so");
    std::thread::sleep(Duration::from_millis(2100));
    assert_eq!(location(&site.post("/subscribe", &ask("bot@example.com", "http://spam.example"), None).await), "/subscribe?sent=1");
    let forged = format!("email=forged%40example.com&ts={ts}&sig={}", "0".repeat(32));
    assert_eq!(location(&site.post("/subscribe", &forged, None).await), "/subscribe?sent=1");
    let typo = site.post("/subscribe", &ask("not an address", ""), None).await;
    assert_eq!(typo.status(), StatusCode::UNPROCESSABLE_ENTITY);
    assert!(text(typo).await.contains("look like an e-mail address"));

    let asked = site.post("/subscribe", &ask("Reader@Example.com", ""), None).await;
    assert_eq!(location(&asked), "/subscribe?sent=1");
    assert!(text(site.get("/subscribe?sent=1", None).await).await.contains("Check your inbox"));
    let sent = inbox.wait_for(1);
    assert_eq!(sent.len(), 1, "only the real request was written down and answered");
    assert!(sent[0].contains("To: Reader@Example.com") && sent[0].contains("Confirm your subscription"));
    let link = format!("/subscribe/confirm?id=1&t={}", between(&sent[0], "/subscribe/confirm?id=1&t=", "\n").trim());
    site.post("/subscribe", &ask("reader@example.com", ""), None).await;
    let settings = text(site.get("/admin/settings?tab=subscribers", Some(&owner)).await).await;
    assert!(settings.contains("0 confirmed, 1 waiting to confirm") && settings.contains("Nobody has subscribed yet"));

    assert_eq!(site.get("/subscribe/confirm?id=1&t=wrong", None).await.status(), StatusCode::NOT_FOUND);
    assert_eq!(site.get("/subscribe/confirm?id=2&t=", None).await.status(), StatusCode::NOT_FOUND);
    assert!(text(site.get(&link, None).await).await.contains("re subscribed</h1>"));
    assert!(text(site.get("/admin/settings?tab=subscribers", Some(&owner)).await).await.contains("Reader@Example.com"));

    site.publish(&owner, "Fresh news").await;
    site.post("/admin/posts/new", "kind=work&title=A+project&body_md=Body&action=publish", Some(&owner)).await;
    site.db().execute("UPDATE posts SET published_at = published_at - 700 WHERE id > 1", []).unwrap();
    for _ in 0..5 {
        tokio::time::sleep(Duration::from_secs(61)).await;
        if inbox.wait_for(2).len() >= 2 {
            break;
        }
    }
    let sent = inbox.wait_for(2);
    assert_eq!(sent.len(), 2, "one message: nothing for the post from before, the repeat request or the project");
    let news = &sent[1];
    assert!(news.contains("Fresh news") && news.contains(&format!("{ORIGIN}/blog/fresh-news")));
    assert!(news.contains("List-Unsubscribe-Post: List-Unsubscribe=One-Click"));
    let leave = format!("/unsubscribe?id=1&t={}", between(news, "/unsubscribe?id=1&t=", ">").trim());
    assert!(!leave.contains('\n'));

    let asking = text(site.get(&leave, None).await).await;
    assert!(asking.contains("Stop the e-mails?") && asking.contains("Reader@Example.com"), "opening the link removes nobody");
    assert_eq!(site.get("/unsubscribe?id=1&t=wrong", None).await.status(), StatusCode::OK);
    assert!(text(site.get("/admin/settings?tab=subscribers", Some(&owner)).await).await.contains("1 confirmed"));
    let one_click = Request::post(&leave)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("List-Unsubscribe=One-Click"))
        .unwrap();
    assert!(text(site.send(one_click).await).await.contains("re unsubscribed</h1>"), "a mail program's own button works without the page");
    assert!(text(site.get("/admin/settings?tab=subscribers", Some(&owner)).await).await.contains("Nobody has subscribed yet"));

    site.publish(&owner, "Nobody left to tell").await;
    site.db().execute("UPDATE posts SET published_at = published_at - 700 WHERE id > 3", []).unwrap();
    tokio::time::sleep(Duration::from_secs(130)).await;
    assert_eq!(inbox.wait_for(2).len(), 2);
    let activity = text(site.get("/admin/settings?tab=activity", Some(&owner)).await).await;
    assert!(activity.contains("Fresh news"), "the announcement is in the log");
}

#[tokio::test]
async fn the_owner_removes_a_subscriber_and_authors_cannot_see_the_list() {
    let inbox = Inbox::start();
    let mail = inbox.mail();
    let site = Site::with(|cfg| cfg.mail = Some(mail)).await;
    let owner = site.owner().await;
    site.post("/admin/settings", "section=subscribers&subscribe_on=on", Some(&owner)).await;
    site.db()
        .execute("INSERT INTO subscribers (email, created_at, asked_at, confirmed_at) VALUES ('kept@example.com', 1, 1, 2)", [])
        .unwrap();
    let rina = site.author(&owner, "Rina Wijaya", "rina", "rina@example.com").await;
    assert!(!text(site.get("/admin/settings?tab=subscribers", Some(&rina)).await).await.contains("kept@example.com"));
    assert_eq!(site.post("/admin/subscribers/1/remove", "", Some(&rina)).await.status(), StatusCode::FORBIDDEN);
    assert!(text(site.get("/admin/settings?tab=subscribers", Some(&owner)).await).await.contains("kept@example.com"));
    assert_eq!(site.post("/admin/subscribers/1/remove", "", Some(&owner)).await.status(), StatusCode::SEE_OTHER);
    assert!(!text(site.get("/admin/settings?tab=subscribers", Some(&owner)).await).await.contains("kept@example.com"));
    assert_eq!(site.post("/admin/settings", "section=subscribers", Some(&owner)).await.status(), StatusCode::SEE_OTHER);
    assert_eq!(site.get("/subscribe", None).await.status(), StatusCode::NOT_FOUND);
}

#[tokio::test(start_paused = true)]
async fn a_translated_pair_is_announced_once_with_both_links() {
    let inbox = Inbox::start();
    let mail = inbox.mail();
    let site = Site::with(|cfg| cfg.mail = Some(mail)).await;
    let owner = site.owner().await;
    site.post("/admin/settings", "section=subscribers&subscribe_on=on", Some(&owner)).await;
    site.db()
        .execute("INSERT INTO subscribers (email, created_at, asked_at, confirmed_at) VALUES ('reader@example.com', 1, 1, 2)", [])
        .unwrap();

    site.post("/admin/posts/new", "kind=blog&title=Halo&summary=Sebuah+salam&body_md=Selamat+pagi&lang=id&action=publish", Some(&owner))
        .await;
    site.post("/admin/posts/1/translate", "", Some(&owner)).await;
    site.post("/admin/posts/2", "kind=blog&title=Hello&body_md=Good+morning&action=publish", Some(&owner)).await;
    site.db().execute("UPDATE posts SET published_at = published_at - 700 - id", []).unwrap();
    tokio::time::sleep(Duration::from_secs(61)).await;
    inbox.wait_for(1);
    tokio::time::sleep(Duration::from_secs(130)).await;
    let sent = inbox.wait_for(2);
    assert_eq!(sent.len(), 1, "both halves went live in the same minute, and readers still get one message");
    let message = &sent[0];
    let english_first = message.contains("Read it here:");
    if english_first {
        assert!(message.contains("/blog/hello") && message.contains("Also in Bahasa Indonesia:") && message.contains("/blog/halo"));
        assert!(message.contains("To stop:"));
    } else {
        assert!(
            message.contains("Baca selengkapnya:") && message.contains("Juga dalam bahasa Inggris:") && message.contains("/blog/hello")
        );
        assert!(message.contains("Berhenti berlangganan:") && message.contains("Sebuah salam"));
    }
}

const OPS_TOKEN: &str = "0123456789abcdef0123456789abcdef";

impl Site {
    async fn ops(&self, path: &str, token: Option<&str>) -> Response<Body> {
        self.ops_as(Method::GET, path, token).await
    }

    /// The way a monitor calls: a token, and no origin or cookie.
    async fn ops_as(&self, method: Method, path: &str, token: Option<&str>) -> Response<Body> {
        let mut req = Request::builder().method(method).uri(path);
        if let Some(token) = token {
            req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
        }
        self.send(req.body(Body::empty()).unwrap()).await
    }
}

#[tokio::test]
async fn the_status_report_opens_only_to_its_token() {
    let site = Site::new().await;
    assert_eq!(site.ops("/ops/status", Some(OPS_TOKEN)).await.status(), StatusCode::NOT_FOUND, "off until a token is set");

    let site = Site::with(|cfg| cfg.ops_token = Some(OPS_TOKEN.into())).await;
    let owner = site.owner().await;
    for path in ["/ops/status", "/ops/comments"] {
        assert_eq!(site.ops(path, None).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(site.ops(path, Some("0123456789abcdef0123456789abcdeX")).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(site.ops(path, Some(&format!("{OPS_TOKEN}0"))).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(site.get(path, Some(&owner)).await.status(), StatusCode::NOT_FOUND, "a signed-in owner is not a token");
        assert_eq!(site.post(path, "", Some(&owner)).await.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    let res = site.ops("/ops/status", Some(OPS_TOKEN)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    let report: serde_json::Value = serde_json::from_str(&text(res).await).unwrap();
    let state = |name: &str| {
        let found = report["checks"].as_array().unwrap().iter().find(|c| c["name"] == name).unwrap_or_else(|| panic!("no {name} check"));
        found["state"].as_str().unwrap().to_string()
    };
    assert_eq!(state("Database"), "ok");
    assert_eq!(state("Photo storage"), "off");
    assert_eq!(state("Backups"), "off");
    assert!(report["up_seconds"].as_i64().unwrap() >= 0);
}

#[tokio::test]
async fn the_status_report_tells_working_storage_from_broken() {
    let cloud = Cloud::start().await;
    let storage = cloud.storage("vault");
    let site = Site::with(|cfg| {
        cfg.storage = Some(storage);
        cfg.ops_token = Some(OPS_TOKEN.into());
    })
    .await;
    let report: serde_json::Value = serde_json::from_str(&text(site.ops("/ops/status", Some(OPS_TOKEN)).await).await).unwrap();
    let checks = report["checks"].as_array().unwrap();
    for name in ["Photo storage", "Backup storage"] {
        assert_eq!(checks.iter().find(|c| c["name"] == name).unwrap()["state"], "ok", "{name}: {report}");
    }

    let mut gone = cloud.storage("vault");
    gone.endpoint = "http://127.0.0.1:9".into();
    let site = Site::with(|cfg| {
        cfg.storage = Some(gone);
        cfg.ops_token = Some(OPS_TOKEN.into());
    })
    .await;
    let report: serde_json::Value = serde_json::from_str(&text(site.ops("/ops/status", Some(OPS_TOKEN)).await).await).unwrap();
    let photos = report["checks"].as_array().unwrap().iter().find(|c| c["name"] == "Photo storage").unwrap();
    assert_eq!(photos["state"], "failing");
    assert!(!report.to_string().contains("test-secret"), "keys stay out of the report");
}

#[tokio::test]
async fn the_monitoring_token_starts_a_backup_and_then_has_to_wait() {
    let bare = Site::with(|cfg| cfg.ops_token = Some(OPS_TOKEN.into())).await;
    let off: serde_json::Value =
        serde_json::from_str(&text(bare.ops_as(Method::POST, "/ops/backup", Some(OPS_TOKEN)).await).await).unwrap();
    assert_eq!(off["state"], "off", "nowhere to send one without a bucket");

    let cloud = Cloud::start().await;
    let storage = cloud.storage("vault");
    let site = Site::with(|cfg| {
        cfg.storage = Some(storage);
        cfg.ops_token = Some(OPS_TOKEN.into());
    })
    .await;
    let owner = site.owner().await;
    for method in [Method::GET, Method::POST] {
        assert_eq!(site.ops_as(method.clone(), "/ops/backup", None).await.status(), StatusCode::NOT_FOUND);
        assert_eq!(site.ops_as(method, "/ops/backup", Some(&format!("{OPS_TOKEN}0"))).await.status(), StatusCode::NOT_FOUND);
    }
    assert_eq!(site.post("/ops/backup", "", Some(&owner)).await.status(), StatusCode::NOT_FOUND, "a signed-in owner is not a token");
    assert!(cloud.keys("vault/db/").is_empty());

    let res = site.ops_as(Method::POST, "/ops/backup", Some(OPS_TOKEN)).await;
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    let started: serde_json::Value = serde_json::from_str(&text(res).await).unwrap();
    assert_eq!(started["state"], "started");
    let mut state = serde_json::Value::Null;
    for _ in 0..200 {
        state = serde_json::from_str(&text(site.ops("/ops/backup", Some(OPS_TOKEN)).await).await).unwrap();
        if state["busy"] == false {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(state["busy"], false, "the backup never finished");
    assert_eq!(state["ok"], true, "{state}");
    assert_eq!(cloud.keys("vault/db/").len(), 1);

    let again: serde_json::Value =
        serde_json::from_str(&text(site.ops_as(Method::POST, "/ops/backup", Some(OPS_TOKEN)).await).await).unwrap();
    assert_eq!(again["state"], "recent");
    assert_eq!(cloud.keys("vault/db/").len(), 1, "no second copy inside the wait");
    let log = text(site.get("/admin/settings?tab=activity", Some(&owner)).await).await;
    assert!(log.contains("Backed up to the bucket") && log.contains("Monitoring token"), "the owner can see who asked");
}

#[tokio::test]
async fn settings_tabs_are_grouped_and_every_tab_is_reachable() {
    let site = Site::new().await;
    let owner = site.owner().await;
    let home = text(site.get("/admin/settings", Some(&owner)).await).await;
    for group in ["Pages", "Site", "Account", "People"] {
        assert!(home.contains(&format!(">{group}</a>")), "{group} is offered");
    }
    assert!(home.contains("tab=about") && !home.contains("tab=devices"), "only the open group's tabs are listed");

    let mut seen = Vec::new();
    for first in ["home", "site", "profile", "authors"] {
        let page = text(site.get(&format!("/admin/settings?tab={first}"), Some(&owner)).await).await;
        let nav = page.split("class=\"subnav-in").nth(1).unwrap().split("</nav>").next().unwrap().to_string();
        for link in nav.split("tab=").skip(1) {
            seen.push(link.split('"').next().unwrap().to_string());
        }
    }
    seen.sort();
    let mut all = [
        "about",
        "activity",
        "authors",
        "backup",
        "devices",
        "home",
        "icons",
        "keys",
        "links",
        "mail",
        "profile",
        "security",
        "site",
        "subscribers",
    ];
    all.sort();
    assert_eq!(seen, all);
    for tab in all {
        let page = text(site.get(&format!("/admin/settings?tab={tab}"), Some(&owner)).await).await;
        assert!(page.contains(&format!("tab={tab}\" aria-current=\"page\"")), "{tab} marks itself");
    }
}

#[tokio::test]
async fn the_comment_report_leaves_addresses_and_rejected_comments_out() {
    let site = Site::with(|cfg| cfg.ops_token = Some(OPS_TOKEN.into())).await;
    let owner = site.owner().await;
    site.publish(&owner, "Open thread").await;
    for (name, body) in [("Ana", "First words"), ("Budi", "Unwanted words"), ("Citra", "Newest   words\nover two lines")] {
        assert_eq!(beranda_test_comment(&site, name, "reader@example.com", body).await, StatusCode::SEE_OTHER);
        tokio::time::sleep(Duration::from_millis(1100)).await;
    }
    site.post("/admin/comments/1", "action=approve", Some(&owner)).await;
    site.post("/admin/comments/2", "action=reject", Some(&owner)).await;

    let res = site.ops("/ops/comments", Some(OPS_TOKEN)).await;
    assert_eq!(res.status(), StatusCode::OK);
    let body = text(res).await;
    assert!(!body.contains("example.com/") && !body.contains("reader@") && !body.contains("Unwanted"), "{body}");
    let report: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(report["waiting"], 1);
    let recent = report["recent"].as_array().unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(recent[0]["author"], "Citra");
    assert_eq!(recent[0]["excerpt"], "Newest words over two lines");
    assert_eq!(recent[0]["waiting"], true);
    assert_eq!(recent[0]["url"], format!("{ORIGIN}/blog/open-thread"));
    assert_eq!(recent[1]["author"], "Ana");
    assert_eq!(recent[1]["waiting"], false);
    assert_eq!(report["queue"], format!("{ORIGIN}/admin/comments"));
}
