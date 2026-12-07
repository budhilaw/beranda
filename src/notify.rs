use crate::{AppState, util};
use std::{sync::atomic::Ordering, time::Duration};

const QUIET_SECONDS: i64 = 60;

/// Tells the owner a comment is waiting, at most once a minute. The request goes to the one
/// address set in `BERANDA_NOTIFY_URL`; nothing a visitor sends can change where.
pub fn comment_waiting(app: &AppState, post_title: &str, author: &str) {
    let Some(url) = app.cfg.notify_url.clone() else { return };
    let now = util::now();
    if now - app.last_notice.swap(now, Ordering::Relaxed) < QUIET_SECONDS {
        return;
    }
    let text = format!("New comment from {author} on “{post_title}” is waiting: {}/admin/comments", app.cfg.base_url);
    let body = serde_json::json!({ "text": text, "content": text }).to_string();
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(8))).max_redirects(0).build().into();
        if let Err(e) = agent.post(&url).header("content-type", "application/json").send(body) {
            // The address often carries a token, so it stays out of the log.
            eprintln!("comment notification failed: {}", e.to_string().replace(&url, "[notify url]"));
        }
    });
}
