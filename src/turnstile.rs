use crate::AppState;
use std::time::Duration;

const VERIFY: &str = "https://challenges.cloudflare.com/turnstile/v0/siteverify";

pub fn site_key(app: &AppState) -> Option<String> {
    app.cfg.turnstile.as_ref().map(|t| t.site_key.clone())
}

/// True when Turnstile is off, or Cloudflare confirms the token the widget produced.
/// A missing token or an unreachable Cloudflare both count as a failed check.
pub async fn passed(app: &AppState, token: &str) -> bool {
    let Some(keys) = &app.cfg.turnstile else { return true };
    if token.is_empty() || token.len() > 2048 {
        return false;
    }
    let (secret, token) = (keys.secret.clone(), token.to_string());
    tokio::task::spawn_blocking(move || {
        let agent: ureq::Agent = ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(8))).max_redirects(0).build().into();
        let answer = agent.post(VERIFY).send_form([("secret", secret.as_str()), ("response", token.as_str())]);
        let text = match answer.and_then(|mut res| res.body_mut().read_to_string()) {
            Ok(text) => text,
            Err(e) => {
                eprintln!("turnstile check failed: {e}");
                return false;
            }
        };
        serde_json::from_str::<serde_json::Value>(&text).is_ok_and(|v| v["success"] == true)
    })
    .await
    .unwrap_or(false)
}
