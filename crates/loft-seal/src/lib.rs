//! Sealing. A room key seals what people write; HPKE (RFC 9180) seals the room key to devices.
//!
//! What this gives: only people in the room can read, and a change is noticed. What it does not
//! give: whoever gets a device key or the recovery words can read the whole history, because
//! new devices are meant to be able to do so.

use std::fmt;

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305, XNonce,
    aead::{Aead, Payload},
};
use hpke::{
    Deserializable, Kem, OpModeR, OpModeS, Serializable, aead::ChaCha20Poly1305, kdf::HkdfSha256,
    kem::X25519HkdfSha256, single_shot_open, single_shot_seal,
};
use loft_data::{DeviceId, KeyId, RoomId, SealKey, SealedKey};
use serde::{Deserialize, Serialize};

/// The secret half of a `SealKey`.
#[derive(Clone)]
pub struct SealSecret([u8; 32]);

impl SealSecret {
    /// `seed` must be random, or derived from a secret with full strength.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(seed)
    }

    pub fn seed(&self) -> [u8; 32] {
        self.0
    }

    pub fn public(&self) -> SealKey {
        SealKey(X25519HkdfSha256::derive_keypair(&self.0).1.to_bytes().into())
    }
}

/// Seals the texts of one room.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomKey([u8; 32]);

/// A text sealed with a room key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sealed {
    pub key: KeyId,
    nonce: [u8; 24],
    data: Vec<u8>,
}

/// Seals the chunks of one file. Each file has its own key, so the number of a chunk is enough for
/// its nonce. Never seal two versions of a file with one key.
pub struct FileKey(XChaCha20Poly1305);

impl FileKey {
    /// What sealing adds to a chunk.
    pub const EXTRA: usize = 16;

    pub fn new(key: &[u8; 32]) -> Self {
        Self(XChaCha20Poly1305::new(key.into()))
    }

    pub fn seal(&self, chunk: u32, plain: &[u8]) -> Option<Vec<u8>> {
        self.0.encrypt(&Self::nonce(chunk), plain).ok()
    }

    pub fn open(&self, chunk: u32, sealed: &[u8]) -> Option<Vec<u8>> {
        self.0.decrypt(&Self::nonce(chunk), sealed).ok()
    }

    fn nonce(chunk: u32) -> XNonce {
        let mut nonce = [0; 24];
        nonce[..4].copy_from_slice(&chunk.to_le_bytes());
        XNonce::from(nonce)
    }
}

/// Lengths are rounded up to this, so that the attic learns less from the size.
const PAD: usize = 64;

impl RoomKey {
    /// `random` must come from the system's random source.
    pub fn new(random: [u8; 32]) -> Self {
        Self(random)
    }

    pub fn id(&self) -> KeyId {
        let hash = blake3::derive_key("loft/1 room key id", &self.0);
        let mut id = [0; 16];
        id.copy_from_slice(&hash[..16]);
        KeyId(id)
    }

    /// `random` must be new for each call. `author` and `room` are bound to the text, so nobody
    /// can present it as written by someone else or elsewhere.
    pub fn seal(
        &self,
        room: RoomId,
        author: DeviceId,
        plain: &[u8],
        random: [u8; 24],
    ) -> Option<Sealed> {
        let mut msg = plain.to_vec();
        msg.push(0x80);
        msg.resize(msg.len().next_multiple_of(PAD), 0);
        let aad = [room.0, author.0].concat();
        let data = XChaCha20Poly1305::new((&self.0).into())
            .encrypt(&XNonce::from(random), Payload { msg: &msg, aad: &aad })
            .ok()?;
        Some(Sealed { key: self.id(), nonce: random, data })
    }

    pub fn open(&self, room: RoomId, author: DeviceId, sealed: &Sealed) -> Option<Vec<u8>> {
        let aad = [room.0, author.0].concat();
        let mut msg = XChaCha20Poly1305::new((&self.0).into())
            .decrypt(&XNonce::from(sealed.nonce), Payload { msg: &sealed.data, aad: &aad })
            .ok()?;
        let end = msg.iter().rposition(|b| *b != 0).filter(|i| msg.get(*i) == Some(&0x80))?;
        msg.truncate(end);
        Some(msg)
    }

    /// Seals this key to someone. `None` if `to` is not a valid key.
    pub fn seal_to(&self, room: RoomId, author: DeviceId, to: SealKey) -> Option<SealedKey> {
        let public = <X25519HkdfSha256 as Kem>::PublicKey::from_bytes(&to.0).ok()?;
        let (encapsulated, sealed) = single_shot_seal::<
            ChaCha20Poly1305,
            HkdfSha256,
            X25519HkdfSha256,
        >(
            &OpModeS::Base, &public, &info(room, author), &self.0, b""
        )
        .ok()?;
        Some(SealedKey { to, encapsulated: encapsulated.to_bytes().into(), sealed })
    }

    /// Finds and opens the copy for `secret`. `author` wrote the entry that holds it.
    pub fn open_from(
        room: RoomId,
        author: DeviceId,
        id: KeyId,
        sealed: &[SealedKey],
        secret: &SealSecret,
    ) -> Option<Self> {
        let (private, _) = X25519HkdfSha256::derive_keypair(&secret.0);
        let mine = secret.public();
        sealed.iter().filter(|s| s.to == mine).find_map(|s| {
            let encapsulated =
                <X25519HkdfSha256 as Kem>::EncappedKey::from_bytes(&s.encapsulated).ok()?;
            let key = single_shot_open::<ChaCha20Poly1305, HkdfSha256, X25519HkdfSha256>(
                &OpModeR::Base,
                &private,
                &encapsulated,
                &info(room, author),
                &s.sealed,
                b"",
            )
            .ok()?;
            Some(Self(key.try_into().ok()?)).filter(|key| key.id() == id)
        })
    }
}

/// Binds the author, so that nobody can pass on a sealed key as their own.
fn info(room: RoomId, author: DeviceId) -> Vec<u8> {
    [b"loft/1 room key\0".as_slice(), &room.0, &author.0].concat()
}

impl fmt::Debug for SealSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SealSecret(hidden)")
    }
}

impl fmt::Debug for FileKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("FileKey(hidden)")
    }
}

impl fmt::Debug for RoomKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RoomKey(hidden)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: RoomId = RoomId([1; 32]);
    const ME: DeviceId = DeviceId([2; 32]);

    #[test]
    fn a_text_opens_only_with_its_key_room_and_author() {
        let key = RoomKey::new([5; 32]);
        for text in [&b""[..], b"hi", &[0; 200], &[0x80; 63], &[7; 64]] {
            let sealed = key.seal(ROOM, ME, text, [3; 24]).unwrap();
            assert_eq!(key.open(ROOM, ME, &sealed).as_deref(), Some(text));
            assert_eq!(key.open(RoomId([9; 32]), ME, &sealed), None);
            assert_eq!(key.open(ROOM, DeviceId([9; 32]), &sealed), None);
            assert_eq!(RoomKey::new([6; 32]).open(ROOM, ME, &sealed), None);
            let mut bad = sealed.clone();
            bad.data[0] ^= 1;
            assert_eq!(key.open(ROOM, ME, &bad), None);
        }
    }

    #[test]
    fn short_texts_have_the_same_size() {
        let key = RoomKey::new([5; 32]);
        let size = |text: &[u8]| key.seal(ROOM, ME, text, [3; 24]).unwrap().data.len();
        assert_eq!(size(b"yes"), size(b"a somewhat longer answer"));
    }

    #[test]
    fn a_chunk_opens_only_with_its_key_and_in_its_place() {
        let key = FileKey::new(&[5; 32]);
        let sealed = key.seal(1, b"part").unwrap();
        assert_eq!(sealed.len(), 4 + FileKey::EXTRA);
        assert_eq!(key.open(1, &sealed).as_deref(), Some(&b"part"[..]));
        assert_eq!(key.open(2, &sealed), None);
        assert_eq!(FileKey::new(&[6; 32]).open(1, &sealed), None);
    }

    #[test]
    fn a_room_key_reaches_only_its_receivers() {
        let (a, b) = (SealSecret::from_seed([1; 32]), SealSecret::from_seed([2; 32]));
        let key = RoomKey::new([5; 32]);
        let sealed = vec![key.seal_to(ROOM, ME, a.public()).unwrap()];
        assert_eq!(RoomKey::open_from(ROOM, ME, key.id(), &sealed, &a), Some(key.clone()));
        assert_eq!(RoomKey::open_from(ROOM, ME, key.id(), &sealed, &b), None);
        assert_eq!(RoomKey::open_from(RoomId([9; 32]), ME, key.id(), &sealed, &a), None);
        assert_eq!(RoomKey::open_from(ROOM, DeviceId([9; 32]), key.id(), &sealed, &a), None);
        assert_eq!(RoomKey::open_from(ROOM, ME, RoomKey::new([6; 32]).id(), &sealed, &a), None);
    }
}
