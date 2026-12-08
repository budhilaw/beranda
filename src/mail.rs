use crate::{AppState, util};
use lettre::{
    Message, SmtpTransport, Transport,
    message::header::{ContentType, Header, HeaderName, HeaderValue},
    transport::smtp::authentication::Credentials,
};
use std::{sync::atomic::Ordering, time::Duration};

/// True when a mail server is set, in the environment or on the Settings page.
pub fn ready(app: &AppState) -> bool {
    app.cfg.mail.is_some() || app.site().smtp.ready()
}

/// The environment's mail server, when there is one, wins over the Settings page.
pub fn from_env(app: &AppState) -> bool {
    app.cfg.mail.is_some()
}

/// The inbox alerts go to: `BERANDA_MAIL_TO`, or the address in Settings.
pub fn recipient(app: &AppState) -> Option<String> {
    if !ready(app) {
        return None;
    }
    let to = app.cfg.mail.as_ref().map(|m| m.to.clone()).unwrap_or_default();
    Some(if to.is_empty() { app.site().email.clone() } else { to }).filter(|to| !to.is_empty())
}

/// Sends one plain-text message to the owner and waits for the server's answer.
pub fn send_now(app: &AppState, subject: &str, body: String) -> Result<(), String> {
    if !ready(app) {
        return Err("E-mail isn't set up.".into());
    }
    let to = recipient(app).ok_or("There's no address to send to. Add your e-mail under Settings, Links.")?;
    send_to(app, &to, subject, body)
}

/// Sends one plain-text message to any address and waits for the server's answer.
pub fn send_to(app: &AppState, to: &str, subject: &str, body: String) -> Result<(), String> {
    deliver(app, &transport(app)?, to, subject, body, None)
}

/// The connection to the mail server. One of these can carry many messages.
pub fn transport(app: &AppState) -> Result<SmtpTransport, String> {
    let timeout = Some(Duration::from_secs(10));
    if let Some(mail) = &app.cfg.mail {
        let builder = SmtpTransport::from_url(&mail.smtp_url).map_err(|_| "BERANDA_SMTP_URL isn't a valid smtp:// or smtps:// address.")?;
        return Ok(builder.timeout(timeout).build());
    }
    let site = app.site();
    let smtp = &site.smtp;
    if !smtp.ready() {
        return Err("E-mail isn't set up.".into());
    }
    // Both choices encrypt the connection; there is no plain-text one.
    let builder = if smtp.security == "starttls" { SmtpTransport::starttls_relay(&smtp.host) } else { SmtpTransport::relay(&smtp.host) }
        .map_err(|_| "The mail server's name isn't valid.")?;
    let mut builder = builder.port(smtp.port).timeout(timeout);
    if !smtp.username.is_empty() {
        builder = builder.credentials(Credentials::new(smtp.username.clone(), smtp.password.clone()));
    }
    Ok(builder.build())
}

/// Tells a mail program where its own "unsubscribe" button should go.
#[derive(Clone)]
struct ListUnsubscribe(String);

impl Header for ListUnsubscribe {
    fn name() -> HeaderName {
        HeaderName::new_from_ascii_str("List-Unsubscribe")
    }

    fn parse(s: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self(s.to_string()))
    }

    fn display(&self) -> HeaderValue {
        HeaderValue::new(Self::name(), self.0.clone())
    }
}

/// Lets that button work with one press, without opening a page.
#[derive(Clone)]
struct ListUnsubscribePost;

impl Header for ListUnsubscribePost {
    fn name() -> HeaderName {
        HeaderName::new_from_ascii_str("List-Unsubscribe-Post")
    }

    fn parse(_: &str) -> Result<Self, Box<dyn std::error::Error + Send + Sync>> {
        Ok(Self)
    }

    fn display(&self) -> HeaderValue {
        HeaderValue::new(Self::name(), "List-Unsubscribe=One-Click".to_string())
    }
}

/// Sends one message over a connection already made. `leave` is a subscriber's own unsubscribe link.
pub fn deliver(app: &AppState, mailer: &SmtpTransport, to: &str, subject: &str, body: String, leave: Option<&str>) -> Result<(), String> {
    let site = app.site();
    let from = app.cfg.mail.as_ref().map_or(site.smtp.from.as_str(), |m| m.from.as_str());
    let mut builder = Message::builder()
        .from(from.parse().map_err(|_| "The From address isn't an e-mail address.")?)
        .to(to.parse().map_err(|_| "The address to send to isn't valid.")?)
        .subject(subject);
    if let Some(link) = leave {
        builder = builder.header(ListUnsubscribe(format!("<{link}>"))).header(ListUnsubscribePost);
    }
    let message = builder.header(ContentType::TEXT_PLAIN).body(body).map_err(|e| e.to_string())?;
    mailer.send(&message).map(|_| ()).map_err(|e| {
        // The server's address and password can both sit in an error; neither belongs in a log or on a page.
        let mut said = e.to_string();
        if let Some(mail) = &app.cfg.mail {
            said = said.replace(&mail.smtp_url, "[smtp url]");
        }
        if !site.smtp.password.is_empty() {
            said = said.replace(&site.smtp.password, "[password]");
        }
        said
    })
}

fn send(app: &AppState, subject: String, body: String) {
    let Some(to) = recipient(app) else { return };
    post(app, to, subject, body);
}

/// Sends in the background; a failure goes to the server log.
pub fn post(app: &AppState, to: String, subject: String, body: String) {
    let app = app.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = send_to(&app, &to, &subject, body) {
            eprintln!("e-mail failed: {e}");
        }
    });
}

fn when(app: &AppState) -> String {
    let site = app.site();
    format!("{} (UTC{})", util::date_time(util::now(), site.utc_offset), site.offset_label())
}

pub fn signed_in(app: &AppState, ip: std::net::IpAddr, device: &str, account: &str) {
    let base = &app.cfg.base_url;
    let body = format!(
        "Someone just signed in to {base}/admin.\n\nAccount: {account}\nDevice: {device}\nAddress: {ip}\nTime: {}\n\n\
         If this was you, there's nothing to do.\n\
         If it wasn't, change that account's password and sign out its other devices:\n{base}/admin/settings?tab=security\n",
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

pub fn passkey_added(app: &AppState, ip: std::net::IpAddr, device: &str, account: &str, name: &str) {
    let base = &app.cfg.base_url;
    let body = format!(
        "A passkey was just added on {base}/admin. It can sign in to this account without the password.\n\n\
         Account: {account}\nPasskey: {name}\nAdded from: {device}, {ip}\nTime: {}\n\n\
         If this was you, there's nothing to do.\n\
         If it wasn't, remove the passkey and change that account's password:\n{base}/admin/settings?tab=security\n",
        when(app)
    );
    send(app, format!("New passkey on {}", app.site().name), body);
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

/// The link that lets someone pick a new password. It goes only to the account's own address.
pub fn reset_link(app: &AppState, to: String, link: &str) {
    let body = format!(
        "Someone asked to reset the password for your account on {}.\n\n\
         Open this link within one hour to choose a new one:\n{link}\n\n\
         If you didn't ask, ignore this e-mail. Your password stays as it is.\n",
        app.cfg.base_url
    );
    post(app, to, format!("Reset your password on {}", app.site().name), body);
}

pub fn invite(app: &AppState, to: String, name: &str, link: &str) {
    let site = app.site();
    let body = format!(
        "Hello {name},\n\nYou've been added as an author on {} ({}).\n\n\
         Open this link within seven days to choose your password:\n{link}\n\n\
         If you weren't expecting this, ignore this e-mail.\n",
        site.name, app.cfg.base_url
    );
    post(app, to, format!("You're invited to write on {}", site.name), body);
}

pub fn password_was_reset(app: &AppState, to: String) {
    let body = format!(
        "The password for your account on {} was just changed through a reset link. Every device was signed out.\n\n\
         If this wasn't you, reset it again and check who can read this inbox:\n{}/admin/forgot\n",
        app.cfg.base_url, app.cfg.base_url
    );
    post(app, to, format!("Your password on {} was changed", app.site().name), body);
}
