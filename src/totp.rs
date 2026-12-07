//! Time-based one-time codes (RFC 6238, SHA-1, 6 digits, 30 seconds): what authenticator apps speak.

use crate::util;
use sha1::{Digest, Sha1};

const PERIOD: i64 = 30;
const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

pub fn new_secret() -> String {
    base32(&util::random_bytes::<20>())
}

fn base32(bytes: &[u8]) -> String {
    let mut out = String::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for byte in bytes {
        buffer = (buffer << 8) | u32::from(*byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn unbase32(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut buffer, mut bits) = (0u32, 0);
    for ch in text.bytes().filter(|b| *b != b'=' && *b != b' ') {
        let value = ALPHABET.iter().position(|a| *a == ch.to_ascii_uppercase())? as u32;
        buffer = (buffer << 5) | value;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

fn hmac_sha1(key: &[u8], message: &[u8]) -> [u8; 20] {
    let mut block = [0u8; 64];
    if key.len() > 64 {
        block[..20].copy_from_slice(&Sha1::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let inner = Sha1::new().chain_update(block.map(|b| b ^ 0x36)).chain_update(message).finalize();
    Sha1::new().chain_update(block.map(|b| b ^ 0x5c)).chain_update(inner).finalize().into()
}

fn code_at(key: &[u8], step: i64) -> u32 {
    let mac = hmac_sha1(key, &(step as u64).to_be_bytes());
    let at = (mac[19] & 15) as usize;
    let value = u32::from_be_bytes([mac[at] & 0x7f, mac[at + 1], mac[at + 2], mac[at + 3]]);
    value % 1_000_000
}

/// The time step a code belongs to, if it is right for now or the step either side and newer
/// than `last_step`. Saving the returned step stops the same code being used twice.
pub fn verify(secret: &str, input: &str, now: i64, last_step: i64) -> Option<i64> {
    let digits: String = input.chars().filter(char::is_ascii_digit).collect();
    if digits.len() != 6 {
        return None;
    }
    let key = unbase32(secret)?;
    let current = now / PERIOD;
    (current - 1..=current + 1).find(|step| *step > last_step && util::ct_eq(&format!("{:06}", code_at(&key, *step)), &digits))
}

/// The link an authenticator app reads from the QR code.
pub fn uri(secret: &str, account: &str, issuer: &str) -> String {
    let clean = |s: &str| s.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '.').collect::<String>();
    let (account, issuer) = (clean(account), clean(issuer));
    format!("otpauth://totp/{issuer}:{account}?secret={secret}&issuer={issuer}&algorithm=SHA1&digits=6&period=30")
}

/// Eight one-time codes for when the phone is gone. Shown once; only their hashes are kept.
pub fn recovery_codes() -> Vec<String> {
    (0..8)
        .map(|_| {
            let raw = util::hex(&util::random_bytes::<5>());
            format!("{}-{}", &raw[..5], &raw[5..])
        })
        .collect()
}

pub fn recovery_hash(code: &str) -> String {
    let clean: String = code.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
    util::sha256_hex(&[b"recovery:", clean.as_bytes()])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_rfc_6238_vectors() {
        let key = b"12345678901234567890";
        assert_eq!(code_at(key, 59 / 30), 287_082);
        assert_eq!(code_at(key, 1_111_111_109 / 30), 81_804);
        assert_eq!(code_at(key, 2_000_000_000 / 30), 279_037);
    }

    #[test]
    fn base32_round_trips() {
        assert_eq!(base32(b"12345678901234567890"), "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ");
        assert_eq!(unbase32("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap(), b"12345678901234567890");
    }

    #[test]
    fn a_code_works_once() {
        let secret = base32(b"12345678901234567890");
        let step = verify(&secret, "287 082", 59, 0).expect("the code for this step");
        assert_eq!(step, 1);
        assert!(verify(&secret, "287082", 59, step).is_none());
        assert!(verify(&secret, "000000", 59, 0).is_none());
        assert!(verify(&secret, "287082", 59 + 120, 0).is_none());
    }
}
