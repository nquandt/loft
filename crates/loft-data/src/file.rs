use std::{fmt, sync::Arc};

use serde::{Deserialize, Serialize};

/// A file, by what decrypts it. Whoever stores the bytes knows this name and not the key.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct FileId(pub [u8; 32]);

/// What a message says about a file. The bytes are not in the log: devices ask each other for them,
/// chunk by chunk.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileInfo {
    /// As the sender named it. Never use it as a path.
    pub name: String,
    /// The media type that the sender claims.
    pub kind: String,
    pub size: u64,
    pub key: [u8; 32],
    /// The hash of each sealed chunk, so that a wrong one is noticed when it arrives, whoever
    /// sent it.
    pub chunks: Arc<[[u8; 32]]>,
    pub picture: Option<Picture>,
}

/// Enough to show a picture in its place before its bytes are here.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// A small JPEG. It can be empty.
    pub preview: Arc<[u8]>,
}

/// Small enough that a text does not wait long behind one, and large enough that 100 MB have
/// few hashes.
pub const CHUNK: usize = 128 * 1024;
/// Phones must be able to hold one.
pub const MAX_FILE: u64 = 100 * 1024 * 1024;
pub const MAX_PREVIEW: usize = 24 * 1024;
const MAX_SIDE: u32 = 100_000;

/// How many chunks a file of this size has.
pub fn chunks(size: u64) -> u32 {
    u32::try_from(size.div_ceil(CHUNK as u64)).unwrap_or(u32::MAX)
}

pub fn chunk_hash(sealed: &[u8]) -> [u8; 32] {
    blake3::derive_key("loft/1 file chunk", sealed)
}

impl FileId {
    pub fn of_key(key: &[u8; 32]) -> Self {
        Self(blake3::derive_key("loft/1 file id", key))
    }
}

impl FileInfo {
    pub fn id(&self) -> FileId {
        FileId::of_key(&self.key)
    }

    /// Whether the numbers fit together and are within the limits. Others wrote them.
    pub fn is_sound(&self) -> bool {
        self.size <= MAX_FILE
            && self.chunks.len() == chunks(self.size) as usize
            && self.name.len() <= 1024
            && self.kind.len() <= 200
            && self.picture.as_ref().is_none_or(|p| {
                p.preview.len() <= MAX_PREVIEW
                    && (1..=MAX_SIDE).contains(&p.width)
                    && (1..=MAX_SIDE).contains(&p.height)
            })
    }
}

/// It holds a key and a name.
impl fmt::Debug for FileInfo {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileInfo").field("size", &self.size).finish_non_exhaustive()
    }
}

impl fmt::Debug for Picture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Picture({} x {}, {} bytes)", self.width, self.height, self.preview.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(size: u64) -> FileInfo {
        FileInfo {
            name: "a".into(),
            kind: "image/png".into(),
            size,
            key: [1; 32],
            chunks: vec![[0; 32]; chunks(size) as usize].into(),
            picture: Some(Picture { width: 4, height: 3, preview: vec![].into() }),
        }
    }

    #[test]
    fn numbers_that_do_not_fit_are_refused() {
        let chunk = CHUNK as u64;
        for size in [0, 1, chunk, chunk + 1, MAX_FILE] {
            assert!(info(size).is_sound(), "{size}");
        }
        assert_eq!([0, 1, chunk, chunk + 1].map(chunks), [0, 1, 1, 2]);
        assert!(!info(MAX_FILE + 1).is_sound());
        assert!(!FileInfo { size: u64::MAX, ..info(1) }.is_sound());
        assert!(!FileInfo { size: chunk + 1, ..info(1) }.is_sound());
        for (width, height, preview) in [(0, 1, 0), (1, u32::MAX, 0), (1, 1, MAX_PREVIEW + 1)] {
            let picture = Some(Picture { width, height, preview: vec![0; preview].into() });
            assert!(!FileInfo { picture, ..info(1) }.is_sound());
        }
    }

    #[test]
    fn the_largest_file_fits_into_an_entry() {
        let info = info(MAX_FILE);
        assert!(postcard::to_allocvec(&info).unwrap().len() + MAX_PREVIEW < crate::MAX_ENTRY / 2);
    }
}
