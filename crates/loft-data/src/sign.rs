use std::fmt;

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};

use crate::{DeviceId, PersonId};

/// What a signature is for. A signature made for one purpose is not valid for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Purpose {
    Entry,
    DeviceList,
    /// One device lets another one in.
    AddDevice,
    Hello,
}

impl Purpose {
    fn message(self, bytes: &[u8]) -> Vec<u8> {
        let context: &[u8] = match self {
            Purpose::Entry => b"loft/1 entry\0",
            Purpose::DeviceList => b"loft/1 device list\0",
            Purpose::AddDevice => b"loft/1 add device\0",
            Purpose::Hello => b"loft/1 hello\0",
        };
        [context, bytes].concat()
    }
}

/// An Ed25519 secret key: the key of a device, or the approval key of a person.
#[derive(Clone)]
pub struct SecretKey(SigningKey);

impl SecretKey {
    /// `seed` must be random, or derived from a secret with full strength.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&seed))
    }

    pub fn seed(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn device(&self) -> DeviceId {
        DeviceId(self.0.verifying_key().to_bytes())
    }

    pub fn person(&self) -> PersonId {
        PersonId(self.0.verifying_key().to_bytes())
    }

    pub fn sign(&self, purpose: Purpose, bytes: &[u8]) -> Sig {
        let bytes = self.0.sign(&purpose.message(bytes)).to_bytes();
        let (a, b) = bytes.split_at(32);
        Sig(a.try_into().unwrap_or_default(), b.try_into().unwrap_or_default())
    }
}

impl fmt::Debug for SecretKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretKey(hidden)")
    }
}

/// An Ed25519 signature, in two halves because serde has no 64-byte arrays.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Sig([u8; 32], [u8; 32]);

impl Sig {
    /// Valid for nothing.
    pub(crate) const NONE: Self = Self([0; 32], [0; 32]);
}

/// `key` is the public key inside a `DeviceId` or `PersonId`.
pub fn verify(key: &[u8; 32], purpose: Purpose, bytes: &[u8], sig: &Sig) -> bool {
    let Ok(key) = VerifyingKey::from_bytes(key) else { return false };
    let sig = Signature::from_components(sig.0, sig.1);
    // Strict: also refuses weak keys, for which one signature fits many messages.
    key.verify_strict(&purpose.message(bytes), &sig).is_ok()
}
