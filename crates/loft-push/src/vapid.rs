//! RFC 8292: a signed statement of who sends. The browser accepts only the key that it
//! subscribed with.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use data_encoding::BASE64URL_NOPAD as BASE64;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde_json::json;

use crate::Invalid;

/// Services accept at most 24 hours. Half of it leaves room for clocks that are wrong.
const LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);

pub(crate) fn check_key(private: &[u8; 32]) -> Result<(), Invalid> {
    signing_key(private).map(|_| ())
}

fn signing_key(private: &[u8; 32]) -> Result<SigningKey, Invalid> {
    SigningKey::from_slice(private).map_err(|_| Invalid::VapidKey)
}

/// The value of the `Authorization` header for a push service at `origin`.
pub(crate) fn header(
    private: &[u8; 32],
    origin: &str,
    contact: &str,
    now: SystemTime,
) -> Result<String, Invalid> {
    let key = signing_key(private)?;
    let expires = now.duration_since(UNIX_EPOCH).unwrap_or_default() + LIFETIME;
    let head = json!({ "typ": "JWT", "alg": "ES256" }).to_string();
    let claims = json!({ "aud": origin, "exp": expires.as_secs(), "sub": contact }).to_string();
    let signed = format!("{}.{}", BASE64.encode(head.as_bytes()), BASE64.encode(claims.as_bytes()));
    let signature: Signature = key.sign(signed.as_bytes());
    let public = key.verifying_key().to_sec1_point(false);
    Ok(format!(
        "vapid t={signed}.{}, k={}",
        BASE64.encode(&signature.to_bytes()),
        BASE64.encode(public.as_bytes())
    ))
}
