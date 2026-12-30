use serde::{Deserialize, Serialize};

use crate::{DeviceId, Position, Purpose, RecordHash, RoomId, SecretKey, Sig, verify};

/// One record in the log of one device in one room.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Header {
    pub room: RoomId,
    pub device: DeviceId,
    /// Place in the log of this device in this room, from 0.
    pub seq: u64,
    /// The entry before it in the same log. `None` only for the first.
    pub previous: Option<RecordHash>,
    /// The newest entries of the other devices that the author had seen.
    pub after: Vec<RecordHash>,
    pub clock: u64,
    /// The time that the author claims, in ms since 1970. For display only.
    pub at_ms: u64,
    pub body: Body,
}

/// The kind is a number and not an enum, so that an old version of loft can keep and pass on
/// what a newer version wrote.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Body {
    pub kind: u16,
    pub data: Vec<u8>,
}

impl Body {
    /// A change of members or keys. The attic can read it.
    pub const CONTROL: u16 = 1;
    /// Sealed with a room key.
    pub const SEALED: u16 = 2;
    /// Sealed too, but it only changes how something else shows. Nobody gets told about it, and
    /// versions that do not know this kind show nothing in its place.
    pub const QUIET: u16 = 3;
}

/// An entry as it is sent and stored: the exact bytes that were signed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedEntry {
    bytes: Vec<u8>,
    sig: Sig,
}

/// An entry whose signature was checked. Only `SignedEntry::open` and `Header::sign` make one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    header: Header,
    hash: RecordHash,
    signed: SignedEntry,
}

pub const MAX_ENTRY: usize = 256 * 1024;
const MAX_AFTER: usize = 1000;

impl Header {
    /// `None` if `key` is not the key of `self.device`, or the entry is too large.
    pub fn sign(self, key: &SecretKey) -> Option<Entry> {
        if key.device() != self.device {
            return None;
        }
        let bytes = postcard::to_allocvec(&self).ok()?;
        let sig = key.sign(Purpose::Entry, &bytes);
        Entry::from_parts(self, SignedEntry { bytes, sig })
    }
}

impl SignedEntry {
    pub fn size(&self) -> usize {
        self.bytes.len()
    }

    /// The entry, if the device that it names signed it.
    pub fn open(self) -> Option<Entry> {
        if self.bytes.len() > MAX_ENTRY {
            return None;
        }
        let header: Header = postcard::from_bytes(&self.bytes).ok()?;
        verify(&header.device.0, Purpose::Entry, &self.bytes, &self.sig).then_some(())?;
        Entry::from_parts(header, self)
    }
}

impl Entry {
    fn from_parts(header: Header, signed: SignedEntry) -> Option<Self> {
        let first = header.seq == 0;
        let sound = signed.bytes.len() <= MAX_ENTRY
            && header.after.len() <= MAX_AFTER
            && first == header.previous.is_none();
        let hash = RecordHash(blake3::derive_key("loft/1 entry hash", &signed.bytes));
        sound.then_some(Self { header, hash, signed })
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    pub fn hash(&self) -> RecordHash {
        self.hash
    }

    pub fn signed(&self) -> &SignedEntry {
        &self.signed
    }

    pub fn position(&self) -> Position {
        Position { clock: self.header.clock, hash: self.hash }
    }

    /// Entries that must be known before this one.
    pub fn causes(&self) -> impl Iterator<Item = RecordHash> + '_ {
        self.header.previous.into_iter().chain(self.header.after.iter().copied())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn header(key: &SecretKey) -> Header {
        Header {
            room: RoomId([7; 32]),
            device: key.device(),
            seq: 0,
            previous: None,
            after: vec![],
            clock: 0,
            at_ms: 1,
            body: Body { kind: 99, data: b"from the future".to_vec() },
        }
    }

    #[test]
    fn a_signed_entry_survives_sending_even_with_an_unknown_kind() {
        let key = SecretKey::from_seed([1; 32]);
        let entry = header(&key).sign(&key).unwrap();
        let bytes = postcard::to_allocvec(entry.signed()).unwrap();
        let received: SignedEntry = postcard::from_bytes(&bytes).unwrap();
        assert_eq!(received.open(), Some(entry));
    }

    #[test]
    fn a_changed_or_foreign_entry_is_refused() {
        let (key, thief) = (SecretKey::from_seed([1; 32]), SecretKey::from_seed([2; 32]));
        assert_eq!(header(&key).sign(&thief), None);
        let signed = header(&key).sign(&key).unwrap().signed().clone();
        for at in 0..signed.bytes.len() {
            let mut bad = signed.clone();
            bad.bytes[at] ^= 1;
            assert_eq!(bad.open(), None, "byte {at}");
        }
    }

    #[test]
    fn only_the_first_entry_has_no_previous_one() {
        let key = SecretKey::from_seed([1; 32]);
        assert_eq!(Header { seq: 1, ..header(&key) }.sign(&key), None);
        assert_eq!(Header { previous: Some(RecordHash([0; 32])), ..header(&key) }.sign(&key), None);
    }
}
