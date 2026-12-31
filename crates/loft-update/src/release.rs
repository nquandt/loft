use std::collections::BTreeMap;

use data_encoding::HEXLOWER;
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Error, Result};

/// So that a signature for something else is never one for a release.
const CONTEXT: &[u8] = b"loft release 1\n";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub version: Version,
    /// For each kind of computer, see `target`.
    pub archives: BTreeMap<String, Archive>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Archive {
    pub name: String,
    pub size: u64,
    sha256: String,
}

/// The signature covers the exact text, so the release travels as text.
#[derive(Serialize, Deserialize)]
struct Sealed {
    release: String,
    signature: String,
}

/// This kind of computer, such as `mac-arm64`.
#[must_use]
pub fn target() -> String {
    let system = if cfg!(target_os = "macos") { "mac" } else { std::env::consts::OS };
    let chip = if cfg!(target_arch = "aarch64") { "arm64" } else { "x64" };
    format!("{system}-{chip}")
}

impl Archive {
    #[must_use]
    pub fn of(name: String, bytes: &[u8]) -> Self {
        Self { name, size: bytes.len() as u64, sha256: HEXLOWER.encode(&Sha256::digest(bytes)) }
    }

    pub(crate) fn is(&self, bytes: &[u8]) -> bool {
        *self == Self::of(self.name.clone(), bytes)
    }
}

impl Release {
    #[must_use]
    pub fn seal(&self, key: &SigningKey) -> Vec<u8> {
        let release = serde_json::to_string(self).expect("plain data");
        let signature = HEXLOWER.encode(&key.sign(&signed(&release)).to_bytes());
        serde_json::to_vec_pretty(&Sealed { release, signature }).expect("plain data")
    }

    pub fn open(bytes: &[u8], key: &[u8; 32]) -> Result<Self> {
        let sealed: Sealed = serde_json::from_slice(bytes).map_err(|_| Error::NotGenuine)?;
        let signature = HEXLOWER
            .decode(sealed.signature.as_bytes())
            .ok()
            .and_then(|bytes| Signature::from_slice(&bytes).ok())
            .ok_or(Error::NotGenuine)?;
        VerifyingKey::from_bytes(key)
            .and_then(|key| key.verify_strict(&signed(&sealed.release), &signature))
            .map_err(|_| Error::NotGenuine)?;
        serde_json::from_str(&sealed.release).map_err(|_| Error::NotGenuine)
    }
}

fn signed(release: &str) -> Vec<u8> {
    [CONTEXT, release.as_bytes()].concat()
}
