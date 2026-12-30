use std::fmt;

use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce, aead::Aead};
use serde::{Deserialize, Serialize};

/// An address in an attic and the key for the blobs there. The attic sees only the address.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mailbox {
    address: [u8; 32],
    key: [u8; 32],
}

impl Mailbox {
    pub(crate) fn from_secret(context: &'static str, secret: &[u8; 32]) -> Self {
        let mut out = [0; 64];
        blake3::Hasher::new_derive_key(context).update(secret).finalize_xof().fill(&mut out);
        let (mut address, mut key) = ([0; 32], [0; 32]);
        address.copy_from_slice(&out[..32]);
        key.copy_from_slice(&out[32..]);
        Self { address, key }
    }

    pub fn address(&self) -> [u8; 32] {
        self.address
    }

    /// The same content always gives the same blob, so posting again after a crash does no harm.
    pub fn seal(&self, plain: &[u8]) -> Option<Vec<u8>> {
        let hash = blake3::keyed_hash(&self.key, plain);
        let nonce = XNonce::from_slice(&hash.as_bytes()[..24]);
        let sealed = XChaCha20Poly1305::new((&self.key).into()).encrypt(nonce, plain).ok()?;
        Some([nonce.as_slice(), &sealed].concat())
    }

    pub fn open(&self, blob: &[u8]) -> Option<Vec<u8>> {
        let (nonce, sealed) = blob.split_at_checked(24)?;
        XChaCha20Poly1305::new((&self.key).into()).decrypt(XNonce::from_slice(nonce), sealed).ok()
    }
}

impl fmt::Debug for Mailbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Mailbox(hidden)")
    }
}
