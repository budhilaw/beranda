use crate::{AppState, util};
use lettre::{Message, SmtpTransport, Transport, message::header::ContentType};
use std::{sync::atomic::Ordering, time::Duration};

/// The inbox alerts go to: `BERANDA_MAIL_TO`, or the address in Settings.
pub fn recipient(app: &AppState) -> Option<String> {
    let mail = app.cfg.mail.as_ref()?;
    Some(if mail.to.is_empty() { app.site().email.clone() } else { mail.to.clone() }).filter(|to| !to.is_empty())
}

/// Sends one plain-text message and waits for the server's answer.
pub fn send_now(app: &AppState, subject: &str, body: String) -> Result<(), String> {
    let mail = app.cfg.mail.as_ref().ok_or("E-mail isn't set up.")?;
    let to = recipient(app).ok_or("There's no address to send to.")?;
    let message = Message::builder()
        .from(mail.from.parse().map_err(|_| "BERANDA_MAIL_FROM isn't an e-mail address.")?)
        .to(to.parse().map_err(|_| "The address to send to isn't valid.")?)
        .subject(subject)
        .header(ContentType::TEXT_PLAIN)
        .body(body)
        .map_err(|e| e.to_string())?;
    // The URL carries the password, so errors that quote it are cut down to the server's reply.
    let mailer = SmtpTransport::from_url(&mail.smtp_url)
        .map_err(|_| "BERANDA_SMTP_URL isn't a valid smtp:// or smtps:// address.")?
        .timeout(Some(Duration::from_secs(10)))
        .build();
    mailer.send(&message).map(|_| ()).map_err(|e| e.to_string().replace(&mail.smtp_url, "[smtp url]"))
}

fn send(app: &AppState, subject: String, body: String) {
    if recipient(app).is_none() {
        return;
    }
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = send_now(&app, &subject, body) {
            eprintln!("alert e-mail failed: {e}");
        }
    });
}

fn when(app: &AppState) -> String {
    let site = app.site();
    format!("{} (UTC{})", util::date_time(util::now(), site.utc_offset), site.offset_label())
}

pub fn signed_in(app: &AppState, ip: std::net::IpAddr, device: &str) {
    let base = &app.cfg.base_url;
    let body = format!(
        "Someone just signed in to {base}/admin.\n\nDevice: {device}\nAddress: {ip}\nTime: {}\n\n\
         If this was you, there's nothing to do.\n\
         If it wasn't, change your password and sign out the other devices:\n{base}/admin/settings?tab=security\n",
        when(app)
    );
    send(app, format!("New sign-in to {}", app.site().name), body);
}

/// At most one of these every five minutes, so an attack from many addresses can't flood the inbox.
pub fn locked_out(app: &AppState, ip: std::net::IpAddr, device: &str, username: &str) {
    let now = util::now();
    if now - app.last_alert.swap(now, Ordering::Relaxed) < 300 {
        return;
    }
    let tried: String = username.chars().filter(|c| !c.is_control()).take(80).collect();
    let body = format!(
        "Sign-in to {}/admin was tried five times with the wrong details, so that address is blocked for 15 minutes.\n\n\
         Device: {device}\nAddress: {ip}\nLast username tried: {tried}\nTime: {}\n\n\
         If this was you, wait 15 minutes and try again.\n\
         If it wasn't, nobody got in. More blocks in the next five minutes won't send another e-mail; the full list is under Settings, Activity.\n",
        app.cfg.base_url,
        when(app)
    );
    send(app, format!("Sign-in blocked on {}", app.site().name), body);
}

pub fn key_made(app: &AppState, ip: std::net::IpAddr, device: &str, name: &str, scopes: &str, days: i64) {
    let base = &app.cfg.base_url;
    let body = format!(
        "An API key was just created on {base}/admin.\n\nName: {name}\nAllowed to: {scopes}\nWorks for: {days} day{}\n\
         Created from: {device}, {ip}\nTime: {}\n\n\
         If this was you, there's nothing to do.\n\
         If it wasn't, revoke the key and change your password:\n{base}/admin/settings?tab=keys\n",
        if days == 1 { "" } else { "s" },
        when(app)
    );
    send(app, format!("New API key on {}", app.site().name), body);
}

/// Shares the five-minute gap with sign-in blocks, for the same reason.
pub fn keys_blocked(app: &AppState, ip: std::net::IpAddr) {
    let now = util::now();
    if now - app.last_alert.swap(now, Ordering::Relaxed) < 300 {
        return;
    }
    let body = format!(
        "{}/mcp was sent ten wrong API keys from one address, so that address is blocked for 15 minutes.\n\n\
         Address: {ip}\nTime: {}\n\n\
         Nobody got in. If one of your own tools did this, its key has probably expired or been revoked:\n{}/admin/settings?tab=keys\n",
        app.cfg.base_url,
        when(app),
        app.cfg.base_url
    );
    send(app, format!("API blocked on {}", app.site().name), body);
}

pub fn backup_failed(app: &AppState, why: &str) {
    let body = format!(
        "The scheduled backup of {} didn't go through.\n\nReason: {why}\nTime: {}\n\n\
         It will be tried again every hour, and this is the only e-mail until one works.\n\
         The last result is under Settings, Backup: {}/admin/settings?tab=backup\n",
        app.cfg.base_url,
        when(app),
        app.cfg.base_url
    );
    send(app, format!("Backup failed on {}", app.site().name), body);
}
