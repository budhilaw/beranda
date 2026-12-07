use axum::{
    Router,
    body::Body,
    http::{Request, Response, StatusCode, header},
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
    site.post("/admin/settings", "section=links&email=Owner%40Example.com", Some(&cookie)).await;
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
