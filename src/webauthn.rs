//! Checks what a passkey sends when it is made and when it signs in. Only ES256 keys are taken,
//! which is what phones, laptops and security keys all offer.

use crate::util;
use p256::ecdsa::{Signature, VerifyingKey, signature::Verifier};

const USER_PRESENT: u8 = 0x01;
const USER_VERIFIED: u8 = 0x04;
const HAS_CREDENTIAL: u8 = 0x40;

/// What this site asked for, to hold an answer against.
pub struct Expect<'a> {
    pub origin: &'a str,
    pub rp_id: &'a str,
    /// The challenge as it was sent: base64url without padding.
    pub challenge: &'a str,
}

/// A new passkey, ready to store.
#[derive(Debug)]
pub struct Made {
    pub credential_id: String,
    /// The public key as an uncompressed P-256 point.
    pub public_key: Vec<u8>,
    pub sign_count: u32,
}

/// The challenge inside a browser's answer, to look up which request it belongs to.
pub fn challenge_of(client_data: &[u8]) -> Option<String> {
    let data: serde_json::Value = serde_json::from_slice(client_data).ok()?;
    Some(data.get("challenge")?.as_str()?.to_string())
}

fn check_client(expect: &Expect, client_data: &[u8], kind: &str) -> Result<(), &'static str> {
    let data: serde_json::Value = serde_json::from_slice(client_data).map_err(|_| "The browser's answer couldn't be read.")?;
    let field = |name: &str| data.get(name).and_then(|v| v.as_str()).unwrap_or("");
    if field("type") != kind {
        return Err("The browser answered a different question.");
    }
    if !util::ct_eq(field("challenge"), expect.challenge) {
        return Err("That answer belongs to another request. Try again.");
    }
    if field("origin") != expect.origin {
        return Err("The passkey was used on a different address than this site's.");
    }
    Ok(())
}

struct AuthData<'a> {
    sign_count: u32,
    /// The credential id and its key in COSE form, present when a passkey is being made.
    credential: Option<(&'a [u8], &'a [u8])>,
}

fn auth_data<'a>(expect: &Expect, bytes: &'a [u8]) -> Result<AuthData<'a>, &'static str> {
    const SHORT: &str = "The passkey's answer is cut short.";
    if bytes.len() < 37 {
        return Err(SHORT);
    }
    if bytes[..32] != util::sha256(&[expect.rp_id.as_bytes()]) {
        return Err("The passkey was made for a different site.");
    }
    let flags = bytes[32];
    if flags & USER_PRESENT == 0 || flags & USER_VERIFIED == 0 {
        return Err("The device didn't check it was you. Unlock it with your fingerprint, face or PIN.");
    }
    let sign_count = u32::from_be_bytes([bytes[33], bytes[34], bytes[35], bytes[36]]);
    let credential = if flags & HAS_CREDENTIAL != 0 {
        let rest = bytes.get(37 + 16..).ok_or(SHORT)?;
        let len = usize::from(u16::from_be_bytes([*rest.first().ok_or(SHORT)?, *rest.get(1).ok_or(SHORT)?]));
        let id = rest.get(2..2 + len).filter(|id| !id.is_empty() && id.len() <= 1023).ok_or(SHORT)?;
        Some((id, &rest[2 + len..]))
    } else {
        None
    };
    Ok(AuthData { sign_count, credential })
}

/// Reads one CBOR head: the major type and its argument, and how many bytes it took.
fn cbor_head(bytes: &[u8]) -> Option<(u8, u64, usize)> {
    let first = *bytes.first()?;
    let (major, short) = (first >> 5, first & 31);
    let (value, used) = match short {
        0..=23 => (u64::from(short), 1),
        24 => (u64::from(*bytes.get(1)?), 2),
        25 => (u64::from(u16::from_be_bytes(bytes.get(1..3)?.try_into().ok()?)), 3),
        26 => (u64::from(u32::from_be_bytes(bytes.get(1..5)?.try_into().ok()?)), 5),
        _ => return None,
    };
    Some((major, value, used))
}

/// A COSE key as an uncompressed P-256 point. Anything but an ES256 key on that curve is refused.
fn cose_p256(bytes: &[u8]) -> Option<Vec<u8>> {
    let (major, pairs, mut at) = cbor_head(bytes)?;
    if major != 5 || pairs > 8 {
        return None;
    }
    let (mut kty, mut alg, mut crv) = (0i64, 0i64, 0i64);
    let (mut x, mut y) = (None, None);
    for _ in 0..pairs {
        let (major, value, used) = cbor_head(bytes.get(at..)?)?;
        at += used;
        // Keys are small integers: positive ones are major type 0, negative ones major type 1.
        let label = match major {
            0 => value as i64,
            1 => -1 - value as i64,
            _ => return None,
        };
        let (major, value, used) = cbor_head(bytes.get(at..)?)?;
        at += used;
        match major {
            0 | 1 => {
                let number = if major == 0 { value as i64 } else { -1 - value as i64 };
                match label {
                    1 => kty = number,
                    3 => alg = number,
                    -1 => crv = number,
                    _ => {}
                }
            }
            2 => {
                let data = bytes.get(at..at + value as usize)?;
                at += value as usize;
                match label {
                    -2 => x = Some(data),
                    -3 => y = Some(data),
                    _ => {}
                }
            }
            _ => return None,
        }
    }
    let (x, y) = (x.filter(|x| x.len() == 32)?, y.filter(|y| y.len() == 32)?);
    if (kty, alg, crv) != (2, -7, 1) {
        return None;
    }
    let point = [&[4u8][..], x, y].concat();
    VerifyingKey::from_sec1_bytes(&point).ok()?;
    Some(point)
}

/// Checks a newly made passkey and returns what to store.
pub fn registered(expect: &Expect, client_data: &[u8], authenticator_data: &[u8]) -> Result<Made, &'static str> {
    check_client(expect, client_data, "webauthn.create")?;
    let data = auth_data(expect, authenticator_data)?;
    let (id, key) = data.credential.ok_or("The device sent no key.")?;
    let public_key = cose_p256(key).ok_or("That passkey uses a kind of key this site doesn't take. Try another device.")?;
    Ok(Made { credential_id: util::base64url(id), public_key, sign_count: data.sign_count })
}

/// Checks a sign-in signed by a stored passkey and returns its new use count.
pub fn asserted(
    expect: &Expect,
    public_key: &[u8],
    stored_count: u32,
    client_data: &[u8],
    authenticator_data: &[u8],
    signature: &[u8],
) -> Result<u32, &'static str> {
    const WRONG: &str = "That passkey didn't match. Try again, or sign in with your password.";
    check_client(expect, client_data, "webauthn.get")?;
    let data = auth_data(expect, authenticator_data)?;
    let key = VerifyingKey::from_sec1_bytes(public_key).map_err(|_| WRONG)?;
    let signature = Signature::from_der(signature).map_err(|_| WRONG)?;
    let signed = [authenticator_data, &util::sha256(&[client_data])[..]].concat();
    key.verify(&signed, &signature).map_err(|_| WRONG)?;
    // A counter that goes backwards means the key was copied. Passkeys that sync between devices keep it at zero.
    if (data.sign_count != 0 || stored_count != 0) && data.sign_count <= stored_count {
        return Err("That passkey looks like a copy of one used before, so it was refused.");
    }
    Ok(data.sign_count)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use p256::ecdsa::{SigningKey, signature::Signer};

    const ORIGIN: &str = "https://site.test";
    const RP: &str = "site.test";

    fn expect(challenge: &str) -> Expect<'_> {
        Expect { origin: ORIGIN, rp_id: RP, challenge }
    }

    fn key() -> SigningKey {
        SigningKey::from_slice(&[7u8; 32]).unwrap()
    }

    fn client(kind: &str, challenge: &str, origin: &str) -> Vec<u8> {
        serde_json::json!({ "type": kind, "challenge": challenge, "origin": origin, "crossOrigin": false }).to_string().into_bytes()
    }

    fn cose(key: &SigningKey, alg: u8) -> Vec<u8> {
        let point = key.verifying_key().to_sec1_point(false);
        let bytes = point.as_bytes();
        let mut out = vec![0xa5, 0x01, 0x02, 0x03, alg, 0x20, 0x01, 0x21, 0x58, 0x20];
        out.extend_from_slice(&bytes[1..33]);
        out.extend_from_slice(&[0x22, 0x58, 0x20]);
        out.extend_from_slice(&bytes[33..65]);
        out
    }

    fn data(rp: &str, flags: u8, count: u32, credential: Option<(&[u8], &[u8])>) -> Vec<u8> {
        let mut out = util::sha256(&[rp.as_bytes()]).to_vec();
        out.push(flags);
        out.extend_from_slice(&count.to_be_bytes());
        if let Some((id, key)) = credential {
            out.extend_from_slice(&[0u8; 16]);
            out.extend_from_slice(&(id.len() as u16).to_be_bytes());
            out.extend_from_slice(id);
            out.extend_from_slice(key);
        }
        out
    }

    fn sign(key: &SigningKey, authenticator_data: &[u8], client_data: &[u8]) -> Vec<u8> {
        let signed = [authenticator_data, &util::sha256(&[client_data])[..]].concat();
        let signature: Signature = key.sign(&signed);
        signature.to_der().as_bytes().to_vec()
    }

    #[test]
    fn a_new_passkey_is_taken_and_its_key_read() {
        let made = registered(
            &expect("abc"),
            &client("webauthn.create", "abc", ORIGIN),
            &data(RP, 0x45, 0, Some((b"cred-1", &cose(&key(), 0x26)))),
        )
        .unwrap();
        assert_eq!(made.credential_id, util::base64url(b"cred-1"));
        assert_eq!(made.public_key, key().verifying_key().to_sec1_point(false).as_bytes());
    }

    #[test]
    fn a_new_passkey_is_refused_when_anything_is_off() {
        let good = data(RP, 0x45, 0, Some((b"cred-1", &cose(&key(), 0x26))));
        let make = |client: Vec<u8>, data: &[u8]| registered(&expect("abc"), &client, data).unwrap_err();
        make(client("webauthn.get", "abc", ORIGIN), &good);
        make(client("webauthn.create", "other", ORIGIN), &good);
        make(client("webauthn.create", "abc", "https://evil.test"), &good);
        make(b"not json".to_vec(), &good);
        let ok = || client("webauthn.create", "abc", ORIGIN);
        make(ok(), &data("evil.test", 0x45, 0, Some((b"cred-1", &cose(&key(), 0x26)))));
        // No user verification, then no key at all, then a key of another kind, then cut short.
        make(ok(), &data(RP, 0x41, 0, Some((b"cred-1", &cose(&key(), 0x26)))));
        make(ok(), &data(RP, 0x05, 0, None));
        make(ok(), &data(RP, 0x45, 0, Some((b"cred-1", &cose(&key(), 0x27)))));
        make(ok(), &good[..40]);
        make(ok(), &good[..60]);
        make(ok(), &good[..good.len() - 5]);
        make(ok(), &data(RP, 0x45, 0, Some((b"cred-1", &[0x40]))));
    }

    #[test]
    fn a_sign_in_needs_the_right_key_challenge_and_counter() {
        let public = key().verifying_key().to_sec1_point(false).as_bytes().to_vec();
        let (client_data, auth) = (client("webauthn.get", "xyz", ORIGIN), data(RP, 0x05, 9, None));
        let signature = sign(&key(), &auth, &client_data);
        assert_eq!(asserted(&expect("xyz"), &public, 8, &client_data, &auth, &signature), Ok(9));

        assert!(asserted(&expect("xyz"), &public, 9, &client_data, &auth, &signature).is_err(), "a counter that didn't move is a copy");
        assert!(asserted(&expect("zzz"), &public, 8, &client_data, &auth, &signature).is_err());
        let other = SigningKey::from_slice(&[9u8; 32]).unwrap();
        assert!(asserted(&expect("xyz"), &public, 8, &client_data, &auth, &sign(&other, &auth, &client_data)).is_err());
        assert!(asserted(&expect("xyz"), &public, 8, &client_data, &auth, b"junk").is_err());
        assert!(asserted(&expect("xyz"), b"junk", 8, &client_data, &auth, &signature).is_err());
        let unverified = data(RP, 0x01, 9, None);
        assert!(asserted(&expect("xyz"), &public, 8, &client_data, &unverified, &sign(&key(), &unverified, &client_data)).is_err());

        let synced = data(RP, 0x05, 0, None);
        assert_eq!(asserted(&expect("xyz"), &public, 0, &client_data, &synced, &sign(&key(), &synced, &client_data)), Ok(0));
        assert_eq!(challenge_of(&client_data).as_deref(), Some("xyz"));
        assert_eq!(challenge_of(b"{}"), None);
    }
}
