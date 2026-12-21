use crate::{
    markdown,
    models::{self, Media},
    util,
};
use r2d2_sqlite::rusqlite::{self, Connection, params};
use std::collections::HashMap;

pub struct Link {
    pub label: String,
    pub url: String,
}

impl Link {
    /// Which drawing in the icon sprite stands for this link.
    pub fn icon(&self) -> &'static str {
        if self.url.starts_with("mailto:") {
            return "mail";
        }
        let host = self.url.split("//").nth(1).and_then(|rest| rest.split('/').next()).unwrap_or("");
        match host.trim_start_matches("www.") {
            "github.com" => "github",
            "x.com" | "twitter.com" => "x",
            "instagram.com" => "instagram",
            "threads.com" | "threads.net" => "threads",
            "facebook.com" | "fb.com" => "facebook",
            "linkedin.com" => "linkedin",
            _ => "link",
        }
    }
}

pub struct Site {
    pub name: String,
    pub headline: String,
    pub intro: String,
    pub description: String,
    pub about_md: String,
    pub about_html: String,
    pub email: String,
    pub links_raw: String,
    pub links: Vec<Link>,
    pub portrait: Option<Media>,
    pub icon: Option<Media>,
    /// The square PNG made from `icon`, served as the browser-tab icon.
    pub icon_file: String,
    pub share: Option<Media>,
    pub utc_offset: i64,
    /// False while the gallery is empty, which takes its page and nav link away.
    pub has_gallery: bool,
    /// Hours between backups to the bucket; zero is off.
    pub backup_every: i64,
    /// Days a backup stays in the bucket.
    pub backup_keep: i64,
    pub comments_enabled: bool,
    pub lang: String,
    pub secret: String,
    /// A Google Analytics measurement id, or empty for no analytics.
    pub ga_id: String,
    /// The footer line as typed. Empty shows the default.
    pub footer: String,
    pub smtp: Smtp,
    /// More than one account, so posts carry a byline.
    pub bylines: bool,
    /// Page views are counted on the server.
    pub stats_on: bool,
    /// Readers can ask for new posts by e-mail. It also needs a mail server.
    pub subscribe_on: bool,
}

/// The outgoing mail server as set on the Settings page.
#[derive(Default, Clone)]
pub struct Smtp {
    pub host: String,
    pub port: u16,
    /// "tls" for a server that speaks TLS from the first byte, "starttls" for one that upgrades.
    pub security: String,
    pub username: String,
    pub password: String,
    pub from: String,
}

impl Smtp {
    pub fn ready(&self) -> bool {
        !self.host.is_empty() && !self.from.is_empty()
    }
}

pub const FOOTER_DEFAULT: &str = "© {year} {name}. Built with [Beranda](https://github.com/budhilaw/beranda).";

/// The footer line as HTML: plain text, with `[label](address)` turned into links.
pub fn footer_html(raw: &str, year: i64, name: &str) -> String {
    let raw = if raw.trim().is_empty() { FOOTER_DEFAULT } else { raw.trim() };
    let text = raw.replace("{year}", &year.to_string()).replace("{name}", name);
    let mut out = String::new();
    let mut rest = text.as_str();
    while let Some(open) = rest.find('[') {
        let link = rest[open + 1..].find("](").and_then(|mid| {
            let (label, after) = (&rest[open + 1..open + 1 + mid], &rest[open + mid + 3..]);
            let end = after.find(')')?;
            let url = &after[..end];
            let ok = url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:") || url.starts_with('/');
            (ok && !label.is_empty() && !label.contains('[')).then(|| (label, url, open + mid + 3 + end + 1))
        });
        match link {
            Some((label, url, next)) => {
                out.push_str(&util::xml_escape(&rest[..open]));
                out.push_str(&format!("<a href=\"{}\">{}</a>", util::xml_escape(url), util::xml_escape(label)));
                rest = &rest[next..];
            }
            None => {
                out.push_str(&util::xml_escape(&rest[..=open]));
                rest = &rest[open + 1..];
            }
        }
    }
    out.push_str(&util::xml_escape(rest));
    out
}

/// A measurement id (G-AB12CD34EF) or a Google tag id (GTM-AB12CD3), as Google writes them.
pub fn clean_ga_id(input: &str) -> Option<String> {
    let id = input.trim().to_uppercase();
    let tail = id.strip_prefix("GTM-").or_else(|| id.strip_prefix("G-"))?;
    ((4..=20).contains(&tail.len()) && tail.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(id)
}

impl Site {
    pub fn load(conn: &Connection) -> rusqlite::Result<Self> {
        let mut map: HashMap<String, String> = conn
            .prepare("SELECT key, value FROM settings")?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let mut take = |key: &str| map.remove(key).unwrap_or_default();

        let secret = match take("secret") {
            s if s.is_empty() => {
                let s = util::random_token();
                set(conn, "secret", &s)?;
                s
            }
            s => s,
        };
        let about_md = take("about");
        let links_raw = take("links");
        let mut media = |key: &str| match take(key).parse::<i64>() {
            Ok(id) => models::media_by_id(conn, id),
            Err(_) => Ok(None),
        };
        let (portrait, icon, share) = (media("portrait_id")?, media("icon_id")?, media("share_id")?);
        let icon_file = if icon.is_some() { take("icon_file") } else { String::new() };
        Ok(Self {
            name: Some(take("name")).filter(|n| !n.is_empty()).unwrap_or_else(|| "Untitled site".into()),
            headline: take("headline"),
            intro: take("intro"),
            description: take("description"),
            about_html: markdown::render(&about_md, &|file| models::image_info(conn, file)),
            about_md,
            email: take("email"),
            links: parse_links(&links_raw),
            links_raw,
            portrait,
            icon_file,
            icon,
            share,
            // Jakarta time (WIB) until the owner picks another offset.
            utc_offset: take("utc_offset").parse().unwrap_or(420),
            has_gallery: models::gallery_count(conn)? > 0,
            backup_every: take("backup_every").parse().unwrap_or(24),
            backup_keep: take("backup_keep").parse().unwrap_or(30),
            comments_enabled: take("comments_enabled") != "0",
            lang: Some(take("lang")).filter(|l| !l.is_empty()).unwrap_or_else(|| "en".into()),
            secret,
            ga_id: clean_ga_id(&take("ga_id")).unwrap_or_default(),
            footer: take("footer"),
            smtp: Smtp {
                host: take("smtp_host"),
                port: take("smtp_port").parse().unwrap_or(465),
                security: Some(take("smtp_security")).filter(|s| s == "starttls").unwrap_or_else(|| "tls".into()),
                username: take("smtp_user"),
                password: take("smtp_pass"),
                from: take("smtp_from"),
            },
            bylines: models::author_count(conn)? > 1,
            stats_on: take("stats_on") != "0",
            subscribe_on: take("subscribe_on") == "1",
        })
    }

    pub fn has_about(&self) -> bool {
        !self.about_md.trim().is_empty()
    }

    pub fn offset_label(&self) -> String {
        let sign = if self.utc_offset < 0 { '-' } else { '+' };
        let abs = self.utc_offset.abs();
        format!("{sign}{:02}:{:02}", abs / 60, abs % 60)
    }
}

pub fn set(conn: &Connection, key: &str, value: &str) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO settings (key, value) VALUES (?1, ?2) ON CONFLICT (key) DO UPDATE SET value = excluded.value",
        params![key, value],
    )?;
    Ok(())
}

/// One link per line, "Label | https://…". Lines that aren't a web or mail link are dropped.
fn parse_links(raw: &str) -> Vec<Link> {
    raw.lines()
        .filter_map(|line| {
            let (label, url) = line.split_once('|')?;
            let (label, url) = (label.trim(), url.trim());
            let ok = url.starts_with("https://") || url.starts_with("http://") || url.starts_with("mailto:");
            (ok && !label.is_empty()).then(|| Link { label: label.to_string(), url: url.to_string() })
        })
        .collect()
}

pub fn parse_offset(input: &str) -> Option<i64> {
    let s = input.trim();
    let (sign, rest) = match s.as_bytes().first()? {
        b'-' => (-1, &s[1..]),
        b'+' => (1, &s[1..]),
        _ => (1, s),
    };
    let (h, m) = rest.split_once(':').unwrap_or((rest, "0"));
    let (h, m): (i64, i64) = (h.parse().ok()?, m.parse().ok()?);
    (h <= 14 && m < 60).then_some(sign * (h * 60 + m))
}
