//! Room keys sealed to a device's X25519 key with HPKE (RFC 9180), base mode. No state but the key.
use hpke::aead::ChaCha20Poly1305;
use hpke::kdf::HkdfSha256;
use hpke::kem::{Kem, X25519HkdfSha256 as K};
use hpke::{Deserializable, OpModeR, OpModeS, Serializable, single_shot_open, single_shot_seal};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use super::Carrier;
use crate::rules::{DeviceId, Fail};

type Secret = Zeroizing<[u8; 32]>;

/// Newest first. More than one only between `refresh` and `forget_old`.
#[derive(Serialize, Deserialize)]
pub struct Sealed(Vec<Secret>);

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Packet {
    pub encapped: [u8; 32],
    pub text: Vec<u8>,
}

fn new_secret() -> Secret {
    Zeroizing::new(K::gen_keypair().0.to_bytes().into())
}
fn private(s: &Secret) -> Result<<K as Kem>::PrivateKey, Fail> {
    <K as Kem>::PrivateKey::from_bytes(&s[..]).map_err(|e| e.to_string())
}

impl Carrier for Sealed {
    type Address = [u8; 32];
    type Packet = Packet;
    const CAN_SEND_TO_SELF: bool = true;

    fn new() -> Self {
        Self(vec![new_secret()])
    }
    fn address(&self) -> [u8; 32] {
        let key = private(&self.0[0]).expect("our own key is valid");
        K::sk_to_pk(&key).to_bytes().into()
    }
    fn send(
        &mut self,
        _: DeviceId,
        address: &[u8; 32],
        info: &[u8; 32],
        plain: &[u8],
    ) -> Result<Packet, Fail> {
        let to = <K as Kem>::PublicKey::from_bytes(address).map_err(|e| e.to_string())?;
        let (encapped, text) = single_shot_seal::<ChaCha20Poly1305, HkdfSha256, K>(
            &OpModeS::Base,
            &to,
            info,
            plain,
            b"",
        )
        .map_err(|e| e.to_string())?;
        Ok(Packet { encapped: encapped.to_bytes().into(), text })
    }
    fn open(&mut self, _: DeviceId, info: &[u8; 32], p: &Packet) -> Result<Vec<u8>, Fail> {
        let encapped =
            <K as Kem>::EncappedKey::from_bytes(&p.encapped).map_err(|e| e.to_string())?;
        for secret in &self.0 {
            if let Ok(plain) = single_shot_open::<ChaCha20Poly1305, HkdfSha256, K>(
                &OpModeR::Base,
                &private(secret)?,
                &encapped,
                info,
                &p.text,
                b"",
            ) {
                return Ok(plain);
            }
        }
        Err("does not open".into())
    }
    fn refresh(&mut self) {
        self.0.insert(0, new_secret());
    }
    fn forget_old(&mut self) {
        self.0.truncate(1);
    }
    fn restart(&mut self, _: Option<&DeviceId>) {}
    fn long_lived_keys_only(&self) -> Self {
        Self(self.0.clone())
    }
}
