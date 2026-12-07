//! A small client for S3-compatible storage (Cloudflare R2): just the five calls beranda needs.

use crate::util;
use sha2::{Digest, Sha256};
use std::time::Duration;

#[derive(Clone)]
pub struct S3 {
    /// Like `https://ACCOUNT.r2.cloudflarestorage.com`, no trailing slash.
    pub endpoint: String,
    pub region: String,
    pub access_key: String,
    pub secret_key: String,
}

pub struct Object {
    pub key: String,
    pub size: i64,
}

const EMPTY_HASH: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const FOREVER: &str = "public, max-age=31536000, immutable";

fn hmac(key: &[u8], message: &[u8]) -> [u8; 32] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let inner = Sha256::new().chain_update(block.map(|b| b ^ 0x36)).chain_update(message).finalize();
    Sha256::new().chain_update(block.map(|b| b ^ 0x5c)).chain_update(inner).finalize().into()
}

/// Percent-encoding as the signature wants it: everything but unreserved characters, and `/` kept in paths.
fn encode(text: &str, keep_slash: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            b'/' if keep_slash => out.push('/'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

struct Signing<'a> {
    method: &'a str,
    /// Already encoded.
    path: &'a str,
    /// Already encoded and sorted.
    query: &'a str,
    /// Lower-case names, sorted, `host` included.
    headers: &'a [(&'a str, String)],
    payload_hash: &'a str,
    /// `20150830T123600Z`
    stamp: &'a str,
    region: &'a str,
    service: &'a str,
}

/// The `Authorization` header for a request, per AWS Signature Version 4.
fn authorization(s: &Signing, access_key: &str, secret_key: &str) -> String {
    let day = &s.stamp[..8];
    let names: Vec<&str> = s.headers.iter().map(|h| h.0).collect();
    let signed = names.join(";");
    let lines: String = s.headers.iter().map(|(name, value)| format!("{name}:{}\n", value.trim())).collect();
    let request = format!("{}\n{}\n{}\n{lines}\n{signed}\n{}", s.method, s.path, s.query, s.payload_hash);
    let scope = format!("{day}/{}/{}/aws4_request", s.region, s.service);
    let to_sign = format!("AWS4-HMAC-SHA256\n{}\n{scope}\n{}", s.stamp, util::sha256_hex(&[request.as_bytes()]));
    let mut key = hmac(format!("AWS4{secret_key}").as_bytes(), day.as_bytes());
    for part in [s.region, s.service, "aws4_request"] {
        key = hmac(&key, part.as_bytes());
    }
    let signature = util::hex(&hmac(&key, to_sign.as_bytes()));
    format!("AWS4-HMAC-SHA256 Credential={access_key}/{scope}, SignedHeaders={signed}, Signature={signature}")
}

fn amz_stamp(ts: i64) -> String {
    let c = util::civil(ts);
    format!("{:04}{:02}{:02}T{:02}{:02}{:02}Z", c.year, c.month, c.day, c.hour, c.minute, c.second)
}

impl S3 {
    fn host(&self) -> &str {
        self.endpoint.split_once("://").map_or(self.endpoint.as_str(), |(_, rest)| rest)
    }

    /// Sends one request and returns the body, or an error naming the status and what the server said.
    fn call(
        &self,
        method: &str,
        bucket: &str,
        key: &str,
        query: &str,
        extra: &[(&str, String)],
        body: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        let path = format!("/{}{}{}", encode(bucket, false), if key.is_empty() { "" } else { "/" }, encode(key, true));
        let stamp = amz_stamp(util::now());
        // Bodies go over TLS unsigned, which S3 and R2 both allow and saves hashing every upload twice.
        let payload_hash = if body.is_some() { "UNSIGNED-PAYLOAD" } else { EMPTY_HASH };
        let mut headers: Vec<(&str, String)> =
            vec![("host", self.host().to_string()), ("x-amz-content-sha256", payload_hash.to_string()), ("x-amz-date", stamp.clone())];
        headers.extend(extra.iter().filter(|h| h.0.starts_with("x-amz-")).cloned());
        headers.sort_by(|a, b| a.0.cmp(b.0));
        let signing =
            Signing { method, path: &path, query, headers: &headers, payload_hash, stamp: &stamp, region: &self.region, service: "s3" };
        let auth = authorization(&signing, &self.access_key, &self.secret_key);

        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(60)))
            .max_redirects(0)
            .http_status_as_error(false)
            .build()
            .into();
        let url = format!("{}{path}{}{query}", self.endpoint, if query.is_empty() { "" } else { "?" });
        let mut request = ureq::http::Request::builder().method(method).uri(&url).header("authorization", auth);
        for (name, value) in headers.iter().filter(|h| h.0 != "host").chain(extra.iter().filter(|h| !h.0.starts_with("x-amz-"))) {
            request = request.header(*name, value.as_str());
        }
        let request = request.body(body.unwrap_or_default()).map_err(|e| e.to_string())?;
        let mut response = agent.run(request).map_err(|e| e.to_string())?;
        let status = response.status();
        let bytes = response.body_mut().with_config().limit(64 * 1024 * 1024).read_to_vec().map_err(|e| e.to_string())?;
        if status.is_success() {
            return Ok(bytes);
        }
        let said = String::from_utf8_lossy(&bytes);
        let code = between(&said, "<Code>", "</Code>").unwrap_or("");
        let message = between(&said, "<Message>", "</Message>").unwrap_or("");
        Err(format!("{} {code} {message}", status.as_u16()).trim().to_string())
    }

    pub fn put(&self, bucket: &str, key: &str, body: &[u8], content_type: &str, cache_forever: bool) -> Result<(), String> {
        let mut extra = vec![("content-type", content_type.to_string())];
        if cache_forever {
            extra.push(("cache-control", FOREVER.to_string()));
        }
        self.call("PUT", bucket, key, "", &extra, Some(body)).map(|_| ())
    }

    pub fn get(&self, bucket: &str, key: &str) -> Result<Vec<u8>, String> {
        self.call("GET", bucket, key, "", &[], None)
    }

    pub fn delete(&self, bucket: &str, key: &str) -> Result<(), String> {
        self.call("DELETE", bucket, key, "", &[], None).map(|_| ())
    }

    /// Copies inside the same account, bucket to bucket, without the bytes passing through here.
    pub fn copy(&self, from_bucket: &str, from_key: &str, bucket: &str, key: &str) -> Result<(), String> {
        let source = format!("/{}/{}", encode(from_bucket, false), encode(from_key, true));
        self.call("PUT", bucket, key, "", &[("x-amz-copy-source", source)], None).map(|_| ())
    }

    /// Every object under a prefix, oldest name first.
    pub fn list(&self, bucket: &str, prefix: &str) -> Result<Vec<Object>, String> {
        let mut found = Vec::new();
        let mut token = String::new();
        loop {
            let mut query = String::new();
            if !token.is_empty() {
                query.push_str(&format!("continuation-token={}&", encode(&token, false)));
            }
            query.push_str(&format!("list-type=2&prefix={}", encode(prefix, false)));
            let xml = String::from_utf8_lossy(&self.call("GET", bucket, "", &query, &[], None)?).into_owned();
            for item in xml.split("<Contents>").skip(1) {
                if let Some(key) = between(item, "<Key>", "</Key>") {
                    let size = between(item, "<Size>", "</Size>").and_then(|s| s.parse().ok()).unwrap_or(0);
                    found.push(Object { key: unescape(key), size });
                }
            }
            match between(&xml, "<NextContinuationToken>", "</NextContinuationToken>") {
                Some(next) if !next.is_empty() => token = unescape(next),
                _ => break,
            }
        }
        found.sort_by(|a, b| a.key.cmp(&b.key));
        Ok(found)
    }
}

fn between<'a>(text: &'a str, open: &str, close: &str) -> Option<&'a str> {
    let start = text.find(open)? + open.len();
    Some(&text[start..start + text[start..].find(close)?])
}

fn unescape(text: &str) -> String {
    text.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_matches_the_aws_get_vanilla_vector() {
        let headers = [("host", "example.amazonaws.com".to_string()), ("x-amz-date", "20150830T123600Z".to_string())];
        let signing = Signing {
            method: "GET",
            path: "/",
            query: "",
            headers: &headers,
            payload_hash: EMPTY_HASH,
            stamp: "20150830T123600Z",
            region: "us-east-1",
            service: "service",
        };
        let auth = authorization(&signing, "AKIDEXAMPLE", "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY");
        assert_eq!(
            auth,
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20150830/us-east-1/service/aws4_request, SignedHeaders=host;x-amz-date, \
             Signature=5fa00fa31553b73ebf1942676e86291e8372ff2a2260956d9b8aae1d763fbf31"
        );
    }

    #[test]
    fn encoding_keeps_only_unreserved_characters() {
        assert_eq!(encode("db/a b+c.db", true), "db/a%20b%2Bc.db");
        assert_eq!(encode("db/", false), "db%2F");
    }
}
