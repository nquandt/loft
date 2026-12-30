//! RFC 8291: the message is encrypted for the browser, so the push service cannot read it.

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes128Gcm, Nonce};
use hkdf::Hkdf;
use p256::elliptic_curve::sec1::ToSec1Point;
use p256::{PublicKey, SecretKey};
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::Invalid;

/// One record holds the whole message. The value is the one of the RFC and all services take it.
const RECORD: u32 = 4096;
/// Ends the last record.
const END: u8 = 2;

pub(crate) fn check_key(browser: &[u8; 65]) -> Result<(), Invalid> {
    public_key(browser).map(|_| ())
}

fn public_key(browser: &[u8; 65]) -> Result<PublicKey, Invalid> {
    PublicKey::from_sec1_bytes(browser).map_err(|_| Invalid::BrowserKey)
}

pub(crate) fn encrypt(
    browser: &[u8; 65],
    auth: &[u8; 16],
    payload: &[u8],
) -> Result<Vec<u8>, Invalid> {
    let mut salt = [0; 16];
    getrandom::fill(&mut salt).expect("the system gives random bytes");
    encrypt_with(browser, auth, payload, &random_key(), &salt)
}

fn random_key() -> SecretKey {
    loop {
        let mut bytes = Zeroizing::new([0; 32]);
        getrandom::fill(&mut *bytes).expect("the system gives random bytes");
        // Zero and numbers above the curve order are not keys. This almost never repeats.
        if let Ok(key) = SecretKey::from_slice(&*bytes) {
            return key;
        }
    }
}

/// `own` and `salt` must be new for each message.
pub(crate) fn encrypt_with(
    browser: &[u8; 65],
    auth: &[u8; 16],
    payload: &[u8],
    own: &SecretKey,
    salt: &[u8; 16],
) -> Result<Vec<u8>, Invalid> {
    let browser_key = public_key(browser)?;
    let own_public = own.public_key().to_sec1_point(false);
    let shared = p256::ecdh::diffie_hellman(own.to_nonzero_scalar(), browser_key.as_affine());
    let info = [b"WebPush: info\0", &browser[..], own_public.as_bytes()].concat();
    let input = derive::<32>(auth, shared.raw_secret_bytes(), &info);
    let key = derive::<16>(salt, &*input, b"Content-Encoding: aes128gcm\0");
    let nonce = derive::<12>(salt, &*input, b"Content-Encoding: nonce\0");

    let text = Zeroizing::new([payload, &[END]].concat());
    let sealed = Aes128Gcm::new(&(*key).into())
        .encrypt(&Nonce::from(*nonce), text.as_slice())
        .expect("the payload is far below the limit of AES-GCM");
    let mut body = salt.to_vec();
    body.extend(RECORD.to_be_bytes());
    body.push(own_public.as_bytes().len() as u8);
    body.extend(own_public.as_bytes());
    body.extend(sealed);
    Ok(body)
}

pub(crate) fn derive<const N: usize>(salt: &[u8], input: &[u8], info: &[u8]) -> Zeroizing<[u8; N]> {
    let mut out = Zeroizing::new([0; N]);
    Hkdf::<Sha256>::new(Some(salt), input)
        .expand(info, &mut *out)
        .expect("HKDF gives more than 32 bytes");
    out
}
