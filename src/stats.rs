//! Page views counted on the server: no cookie, no script, nothing stored about a visitor.

use crate::{AppState, auth, error::AppError, util};
use axum::{
    extract::{Request, State},
    http::{Method, StatusCode, header},
    middleware::Next,
    response::Response,
};
use r2d2_sqlite::rusqlite::{Connection, params};
use std::{
    collections::{HashMap, HashSet},
    net::IpAddr,
    sync::Mutex,
};

/// Days of counts kept.
const KEPT_DAYS: i64 = 400;
/// Words in a User-Agent that mark a program, not a person.
const MACHINES: [&str; 13] =
    ["bot", "crawl", "spider", "slurp", "fetch", "monitor", "preview", "curl", "wget", "python", "http", "headless", "lighthouse"];

#[derive(Default)]
struct Pending {
    day: i64,
    /// Changes every day and never leaves memory, so a visitor can't be followed from one day to the next.
    salt: [u8; 16],
    seen: HashSet<u64>,
    views: HashMap<(i64, String), i64>,
    referrers: HashMap<(i64, String), i64>,
    people: HashMap<i64, i64>,
}

/// Counts waiting to be written. They reach the database once a minute.
#[derive(Default)]
pub struct Stats(Mutex<Pending>);

impl Stats {
    fn hit(&self, day: i64, path: &str, referrer: Option<String>, ip: IpAddr, agent: &str) {
        let mut p = self.0.lock().unwrap();
        if p.day != day || p.salt == [0; 16] {
            p.day = day;
            p.salt = util::random_bytes();
            p.seen.clear();
        }
        let digest = util::sha256_hex(&[&p.salt, ip.to_string().as_bytes(), agent.as_bytes()]);
        let visitor = u64::from_str_radix(&digest[..16], 16).unwrap_or(0);
        if p.seen.len() < 200_000 && p.seen.insert(visitor) {
            *p.people.entry(day).or_default() += 1;
        }
        if p.views.len() < 5000 {
            *p.views.entry((day, path.to_string())).or_default() += 1;
        }
        if let Some(host) = referrer.filter(|_| p.referrers.len() < 2000) {
            *p.referrers.entry((day, host)).or_default() += 1;
        }
    }
}

/// The day a moment falls on in site time, as days since 1970.
pub fn day_of(ts: i64, offset_min: i64) -> i64 {
    (ts + offset_min * 60).div_euclid(86_400)
}

/// The site a visitor came from, when it isn't this one.
fn outside_host(referer: &str, own: &str) -> Option<String> {
    let host = referer.split_once("://")?.1.split(['/', '?', '#']).next()?.rsplit('@').next()?.to_ascii_lowercase();
    let host = host.split(':').next()?.trim_start_matches("www.").to_string();
    let own = own.split(':').next().unwrap_or("").trim_start_matches("www.");
    let plain = !host.is_empty() && host.len() <= 100 && host.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-'));
    (plain && host != own).then_some(host)
}

fn machine(agent: &str) -> bool {
    let agent = agent.to_ascii_lowercase();
    agent.is_empty() || MACHINES.iter().any(|word| agent.contains(word))
}

/// Counts a public page once it has been served. Signed-in accounts, programs and prefetches are left out.
pub async fn count(State(app): State<AppState>, req: Request, next: Next) -> Response {
    let site = app.site();
    if !site.stats_on || req.method() != Method::GET {
        return next.run(req).await;
    }
    let headers = req.headers();
    let text = |name: header::HeaderName| headers.get(name).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let agent = text(header::USER_AGENT);
    let signed_in = auth::read_cookie(headers, auth::cookie_name(app.cfg.secure_cookies())).is_some();
    let prefetch = headers.get("sec-purpose").or(headers.get("purpose")).is_some();
    let path: String = req.uri().path().chars().take(200).collect();
    let skip = signed_in
        || prefetch
        || machine(&agent)
        || path == "/search"
        || path.ends_with(".md")
        || path.starts_with("/subscribe/")
        || path == "/unsubscribe";
    let referrer = outside_host(&text(header::REFERER), &text(header::HOST));
    let ip = auth::client_ip(&app, headers, req.extensions());

    let res = next.run(req).await;
    let html = res.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).is_some_and(|t| t.starts_with("text/html"));
    if !skip && html && res.status() == StatusCode::OK {
        app.stats.hit(day_of(util::now(), site.utc_offset), &path, referrer, ip, &agent);
    }
    res
}

/// Writes the waiting counts to the database.
pub async fn flush(app: &AppState) -> Result<(), AppError> {
    let (views, referrers, people) = {
        let mut p = app.stats.0.lock().unwrap();
        (std::mem::take(&mut p.views), std::mem::take(&mut p.referrers), std::mem::take(&mut p.people))
    };
    if views.is_empty() && referrers.is_empty() && people.is_empty() {
        return Ok(());
    }
    app.db
        .run(move |c| {
            let tx = c.transaction()?;
            for ((day, path), hits) in views {
                tx.execute(
                    "INSERT INTO views (day, path, hits) VALUES (?1, ?2, ?3) ON CONFLICT (day, path) DO UPDATE SET hits = hits + excluded.hits",
                    params![day, path, hits],
                )?;
            }
            for ((day, host), hits) in referrers {
                tx.execute(
                    "INSERT INTO referrers (day, host, hits) VALUES (?1, ?2, ?3) ON CONFLICT (day, host) DO UPDATE SET hits = hits + excluded.hits",
                    params![day, host, hits],
                )?;
            }
            for (day, count) in people {
                tx.execute(
                    "INSERT INTO visitors (day, people) VALUES (?1, ?2) ON CONFLICT (day) DO UPDATE SET people = people + excluded.people",
                    params![day, count],
                )?;
            }
            Ok(tx.commit()?)
        })
        .await
}

/// Drops counts older than the days kept.
pub fn purge(conn: &Connection, today: i64) -> Result<(), AppError> {
    for table in ["views", "referrers", "visitors"] {
        conn.execute(&format!("DELETE FROM {table} WHERE day < ?1"), [today - KEPT_DAYS])?;
    }
    Ok(())
}

pub struct Day {
    /// "3 December 2026"
    pub date: String,
    /// "3 Dec"
    pub short: String,
    pub views: i64,
    pub people: i64,
}

pub struct Page {
    pub path: String,
    pub title: String,
    pub views: i64,
}

pub struct Report {
    pub days: Vec<Day>,
    pub views: i64,
    /// Each day's visitors added up. Someone who comes on two days counts twice.
    pub people: i64,
    pub busiest: i64,
    pub pages: Vec<Page>,
    pub referrers: Vec<(String, i64)>,
}

fn page_title(conn: &Connection, path: &str) -> Result<String, AppError> {
    let fixed = match path {
        "/" => "Home page",
        "/blog" => "Blog",
        "/work" => "Work",
        "/gallery" => "Gallery",
        "/about" => "About",
        "/subscribe" => "Subscribe",
        _ => "",
    };
    if !fixed.is_empty() {
        return Ok(fixed.to_string());
    }
    let mut parts = path.trim_start_matches('/').splitn(2, '/');
    let (kind, slug) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let found: Option<String> = r2d2_sqlite::rusqlite::OptionalExtension::optional(conn.query_row(
        "SELECT title FROM posts WHERE kind = ?1 AND slug = ?2",
        [kind, slug],
        |r| r.get(0),
    ))?;
    Ok(found.unwrap_or_else(|| path.to_string()))
}

/// The last `span` days ending today, with the pages and outside sites that sent the most views.
pub fn report(conn: &Connection, span: i64, today: i64) -> Result<Report, AppError> {
    let first = today - span + 1;
    let mut by_day: HashMap<i64, (i64, i64)> = HashMap::new();
    let mut stmt = conn.prepare_cached("SELECT day, sum(hits) FROM views WHERE day BETWEEN ?1 AND ?2 GROUP BY day")?;
    for row in stmt.query_map([first, today], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))? {
        let (day, views) = row?;
        by_day.entry(day).or_default().0 = views;
    }
    let mut stmt = conn.prepare_cached("SELECT day, people FROM visitors WHERE day BETWEEN ?1 AND ?2")?;
    for row in stmt.query_map([first, today], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))? {
        let (day, people) = row?;
        by_day.entry(day).or_default().1 = people;
    }
    let days: Vec<Day> = (first..=today)
        .map(|day| {
            let (views, people) = by_day.get(&day).copied().unwrap_or_default();
            let date = util::date_long(day * 86_400, 0);
            let mut words = date.split(' ');
            let short = format!("{} {}", words.next().unwrap_or(""), words.next().unwrap_or("").chars().take(3).collect::<String>());
            Day { date, short, views, people }
        })
        .collect();

    let mut stmt = conn.prepare_cached(
        "SELECT path, sum(hits) AS n FROM views WHERE day BETWEEN ?1 AND ?2 GROUP BY path ORDER BY n DESC, path LIMIT 10",
    )?;
    let rows: Vec<(String, i64)> = stmt.query_map([first, today], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    let mut pages = Vec::new();
    for (path, views) in rows {
        pages.push(Page { title: page_title(conn, &path)?, path, views });
    }
    let mut stmt = conn.prepare_cached(
        "SELECT host, sum(hits) AS n FROM referrers WHERE day BETWEEN ?1 AND ?2 GROUP BY host ORDER BY n DESC, host LIMIT 10",
    )?;
    let referrers = stmt.query_map([first, today], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    Ok(Report {
        views: days.iter().map(|d| d.views).sum(),
        people: days.iter().map(|d| d.people).sum(),
        busiest: days.iter().map(|d| d.views).max().unwrap_or(0),
        days,
        pages,
        referrers,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_another_site_counts_as_where_a_visitor_came_from() {
        assert_eq!(outside_host("https://www.Example.com/a?b", "mine.test"), Some("example.com".into()));
        assert_eq!(outside_host("https://user@news.example.org:8443/x", "mine.test"), Some("news.example.org".into()));
        assert_eq!(outside_host("https://mine.test/blog", "www.mine.test:443"), None);
        assert_eq!(outside_host("not a link", "mine.test"), None);
        assert_eq!(outside_host("https://bad host/", "mine.test"), None);
    }

    #[test]
    fn programs_are_told_from_people_by_their_user_agent() {
        assert!(machine(""));
        assert!(machine("Mozilla/5.0 (compatible; Googlebot/2.1; +http://www.google.com/bot.html)"));
        assert!(machine("curl/8.4.0"));
        assert!(!machine(
            "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15"
        ));
    }

    #[test]
    fn one_visitor_counts_once_a_day_however_many_pages_they_open() {
        let stats = Stats::default();
        let (a, b): (IpAddr, IpAddr) = ("203.0.113.1".parse().unwrap(), "203.0.113.2".parse().unwrap());
        stats.hit(10, "/", None, a, "Firefox");
        stats.hit(10, "/blog", Some("example.com".into()), a, "Firefox");
        stats.hit(10, "/", None, b, "Firefox");
        stats.hit(11, "/", None, a, "Firefox");
        let p = stats.0.lock().unwrap();
        assert_eq!(p.people[&10], 2);
        assert_eq!(p.people[&11], 1);
        assert_eq!(p.views[&(10, "/".to_string())], 2);
        assert_eq!(p.referrers[&(10, "example.com".to_string())], 1);
    }

    #[test]
    fn a_day_is_counted_in_site_time() {
        assert_eq!(day_of(86_400 - 1, 0), 0);
        assert_eq!(day_of(86_400 - 1, 420), 1);
        assert_eq!(day_of(0, -60), -1);
    }
}
