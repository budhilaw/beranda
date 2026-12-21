use std::{env, net::SocketAddr, path::PathBuf};

pub struct Config {
    pub addr: SocketAddr,
    pub data_dir: PathBuf,
    pub base_url: String,
    pub trust_proxy: bool,
    pub max_upload_bytes: u64,
    /// Where to POST a short JSON note when a comment arrives. Telegram, Slack, Discord and ntfy all take this shape.
    pub notify_url: Option<String>,
    pub mail: Option<Mail>,
    pub turnstile: Option<Turnstile>,
    pub storage: Option<Storage>,
    /// Off by default: video goes on YouTube and is embedded by its link.
    pub video_uploads: bool,
    /// Opens the read-only status report under `/ops/` to whoever sends this token. Unset, the report doesn't exist.
    pub ops_token: Option<String>,
}

/// S3-compatible storage (Cloudflare R2). Photos go to one public bucket, database backups to a private one.
pub struct Storage {
    pub endpoint: String,
    pub region: String,
    pub access_key: String,
    pub secret_key: String,
    /// The public bucket for photos, with the address visitors load them from.
    pub media: Option<(String, String)>,
    pub backup_bucket: Option<String>,
}

/// A mail server set in the environment. It wins over the one on the Settings page.
pub struct Mail {
    pub smtp_url: String,
    pub from: String,
    /// Empty means the e-mail address in Settings.
    pub to: String,
}

/// Cloudflare Turnstile keys. With them set, sign-in and comments both need the check.
pub struct Turnstile {
    pub site_key: String,
    pub secret: String,
}

impl Config {
    pub fn from_env() -> anyhow::Result<Self> {
        let addr = var("BERANDA_ADDR", "127.0.0.1:8080").parse()?;
        let base_url = var("BERANDA_BASE_URL", "http://localhost:8080").trim_end_matches('/').to_string();
        let max_mb: u64 = var("BERANDA_MAX_UPLOAD_MB", "200").parse()?;
        let notify_url = Some(var("BERANDA_NOTIFY_URL", "")).filter(|u| !u.is_empty());
        if let Some(url) = &notify_url {
            anyhow::ensure!(
                url.starts_with("https://") || url.starts_with("http://"),
                "BERANDA_NOTIFY_URL must start with https:// or http://"
            );
        }
        let (smtp_url, from) = (var("BERANDA_SMTP_URL", ""), var("BERANDA_MAIL_FROM", ""));
        anyhow::ensure!(smtp_url.is_empty() == from.is_empty(), "set BERANDA_SMTP_URL and BERANDA_MAIL_FROM together, or neither");
        let mail = (!smtp_url.is_empty()).then(|| Mail { smtp_url, from, to: var("BERANDA_MAIL_TO", "") });
        let (site_key, secret) = (var("BERANDA_TURNSTILE_SITE_KEY", ""), var("BERANDA_TURNSTILE_SECRET", ""));
        anyhow::ensure!(
            site_key.is_empty() == secret.is_empty(),
            "set BERANDA_TURNSTILE_SITE_KEY and BERANDA_TURNSTILE_SECRET together, or neither"
        );
        let turnstile = (!site_key.is_empty()).then_some(Turnstile { site_key, secret });
        let endpoint = var("BERANDA_S3_ENDPOINT", "").trim_end_matches('/').to_string();
        let storage = if endpoint.is_empty() {
            None
        } else {
            anyhow::ensure!(
                endpoint.starts_with("https://") || endpoint.starts_with("http://"),
                "BERANDA_S3_ENDPOINT must start with https://"
            );
            let (access_key, secret_key) = (var("BERANDA_S3_ACCESS_KEY", ""), var("BERANDA_S3_SECRET_KEY", ""));
            anyhow::ensure!(
                !access_key.is_empty() && !secret_key.is_empty(),
                "BERANDA_S3_ENDPOINT needs BERANDA_S3_ACCESS_KEY and BERANDA_S3_SECRET_KEY"
            );
            let (bucket, url) = (var("BERANDA_MEDIA_BUCKET", ""), var("BERANDA_MEDIA_URL", "").trim_end_matches('/').to_string());
            anyhow::ensure!(bucket.is_empty() == url.is_empty(), "set BERANDA_MEDIA_BUCKET and BERANDA_MEDIA_URL together, or neither");
            anyhow::ensure!(
                url.is_empty() || url.starts_with("https://") || url.starts_with("http://"),
                "BERANDA_MEDIA_URL must start with https://"
            );
            Some(Storage {
                endpoint,
                region: var("BERANDA_S3_REGION", "auto"),
                access_key,
                secret_key,
                media: (!bucket.is_empty()).then_some((bucket, url)),
                backup_bucket: Some(var("BERANDA_BACKUP_BUCKET", "")).filter(|b| !b.is_empty()),
            })
        };
        let ops_token = Some(var("BERANDA_OPS_TOKEN", "")).filter(|t| !t.is_empty());
        anyhow::ensure!(ops_token.as_ref().is_none_or(|t| t.len() >= 32), "BERANDA_OPS_TOKEN must be at least 32 characters");
        Ok(Self {
            addr,
            data_dir: PathBuf::from(var("BERANDA_DATA", "data")),
            base_url,
            trust_proxy: matches!(var("BERANDA_TRUST_PROXY", "0").as_str(), "1" | "true"),
            max_upload_bytes: max_mb * 1024 * 1024,
            notify_url,
            mail,
            turnstile,
            storage,
            video_uploads: matches!(var("BERANDA_VIDEO_UPLOADS", "0").as_str(), "1" | "true"),
            ops_token,
        })
    }

    pub fn secure_cookies(&self) -> bool {
        self.base_url.starts_with("https://")
    }

    pub fn s3(&self) -> Option<crate::s3::S3> {
        let s = self.storage.as_ref()?;
        Some(crate::s3::S3 {
            endpoint: s.endpoint.clone(),
            region: s.region.clone(),
            access_key: s.access_key.clone(),
            secret_key: s.secret_key.clone(),
        })
    }

    /// The photo bucket and its public address, when photos live in object storage.
    pub fn media_bucket(&self) -> Option<&(String, String)> {
        self.storage.as_ref()?.media.as_ref()
    }

    pub fn backup_bucket(&self) -> Option<&str> {
        self.storage.as_ref()?.backup_bucket.as_deref()
    }

    pub fn media_dir(&self) -> PathBuf {
        self.data_dir.join("media")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.data_dir.join("tmp")
    }
}

fn var(key: &str, default: &str) -> String {
    env::var(key).ok().filter(|v| !v.is_empty()).unwrap_or_else(|| default.to_string())
}
