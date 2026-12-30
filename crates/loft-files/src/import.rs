use loft_data::{CHUNK, FileId, FileInfo, MAX_FILE, Picture, chunk_hash};
use loft_seal::FileKey;

use crate::{Format, Place, forget_place};

/// Seals a file of this device, chunk by chunk, while its bytes arrive. A photo is held back until
/// it is complete, because the place where it was taken can stand anywhere in it.
pub struct Import {
    key: [u8; 32],
    sealer: FileKey,
    size: u64,
    got: u64,
    buffer: Vec<u8>,
    /// How much of `buffer` is sealed.
    taken: usize,
    format: Option<Format>,
    ended: bool,
    place: Place,
    hashes: Vec<[u8; 32]>,
}

/// Chunks that one `take` returns, so that a large photo does not need its size a second time.
const TOGETHER: usize = 4;

impl Import {
    /// `key` must be random and new. `None` if the file is too large.
    pub fn new(key: [u8; 32], size: u64) -> Option<Self> {
        (size <= MAX_FILE).then(|| Self {
            key,
            sealer: FileKey::new(&key),
            size,
            got: 0,
            buffer: Vec::new(),
            taken: 0,
            format: None,
            ended: false,
            place: Place::None,
            hashes: Vec::new(),
        })
    }

    pub fn id(&self) -> FileId {
        FileId::of_key(&self.key)
    }

    /// The next bytes. `false` if there are more than the file should have.
    pub fn push(&mut self, bytes: &[u8]) -> bool {
        self.got += bytes.len() as u64;
        if self.got > self.size {
            return false;
        }
        let start = self.buffer.is_empty() && self.hashes.is_empty();
        self.buffer.extend_from_slice(bytes);
        if start {
            self.format = Format::of(&self.buffer);
        }
        true
    }

    /// There are no more bytes. `false` if some are missing.
    pub fn end(&mut self) -> bool {
        if self.format.is_some() && !self.ended {
            self.place = forget_place(&mut self.buffer);
        }
        self.ended = true;
        self.got == self.size
    }

    /// Whether it can go on without more bytes.
    pub fn is_busy(&self) -> bool {
        self.ended && self.taken < self.buffer.len()
    }

    pub fn is_done(&self) -> bool {
        self.ended && !self.is_busy()
    }

    /// How much is done, from 0 to 100.
    pub fn percent(&self) -> u8 {
        let done = (self.hashes.len() * CHUNK) as u64;
        u8::try_from(done.min(self.size) * 100 / self.size.max(1)).unwrap_or(100)
    }

    /// The next sealed chunks to store.
    pub fn take(&mut self) -> Vec<(u32, Vec<u8>)> {
        let mut sealed = Vec::new();
        if self.format.is_some() && !self.ended {
            return sealed;
        }
        while sealed.len() < TOGETHER {
            let rest = &self.buffer[self.taken..];
            if rest.is_empty() || (rest.len() < CHUNK && !self.ended) {
                break;
            }
            let part = &rest[..rest.len().min(CHUNK)];
            let index = u32::try_from(self.hashes.len()).unwrap_or(u32::MAX);
            let Some(chunk) = self.sealer.seal(index, part) else { break };
            self.taken += part.len();
            self.hashes.push(chunk_hash(&chunk));
            sealed.push((index, chunk));
        }
        if !self.ended || self.taken == self.buffer.len() {
            self.buffer.drain(..self.taken);
            self.taken = 0;
        }
        sealed
    }

    /// What was done about the place where a photo was taken.
    pub fn place(&self) -> Place {
        self.place
    }

    /// Call it when `is_done`. `kind` is what the system says about the file, which counts only if
    /// the bytes say nothing.
    pub fn finish(self, name: String, kind: String, picture: Option<Picture>) -> FileInfo {
        let kind = self.format.map_or(kind, |format| format.kind().into());
        let (size, key, chunks) = (self.size, self.key, self.hashes.into());
        FileInfo { name, kind, size, key, chunks, picture }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seals `file`, given in parts of `part` bytes, and opens it again.
    fn round(file: &[u8], part: usize) -> (FileInfo, Vec<u8>) {
        let mut import = Import::new([7; 32], file.len() as u64).unwrap();
        let mut stored = Vec::new();
        for bytes in file.chunks(part) {
            assert!(import.push(bytes));
            loop {
                let chunks = import.take();
                if chunks.is_empty() {
                    break;
                }
                stored.extend(chunks);
            }
        }
        assert!(import.end());
        while !import.is_done() {
            stored.extend(import.take());
        }
        let info = import.finish("a".into(), "x/y".into(), None);
        assert!(info.is_sound());
        let key = FileKey::new(&info.key);
        let mut plain = Vec::new();
        for (place, (index, sealed)) in stored.iter().enumerate() {
            assert_eq!(*index as usize, place);
            assert_eq!(info.chunks[place], chunk_hash(sealed));
            plain.extend(key.open(*index, sealed).unwrap());
        }
        (info, plain)
    }

    #[test]
    fn files_of_all_sizes_come_back_as_they_were() {
        for size in [0, 1, CHUNK - 1, CHUNK, CHUNK + 1, 7 * CHUNK + 5] {
            let file: Vec<u8> = (0..size).map(|i| (i % 251) as u8).collect();
            for part in [1000, CHUNK, 3 * CHUNK + 1] {
                let (info, plain) = round(&file, part);
                assert!(plain == file, "{size} in parts of {part}");
                assert_eq!(info.kind, "x/y");
            }
        }
    }

    #[test]
    fn a_photo_waits_for_its_end_and_gets_its_real_type() {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        png.resize(CHUNK * 6, 0);
        let mut import = Import::new([7; 32], png.len() as u64).unwrap();
        assert!(import.push(&png));
        assert!(import.take().is_empty() && !import.is_busy());
        let (info, plain) = round(&png, CHUNK);
        assert!(plain == png && info.kind == "image/png");
    }

    #[test]
    fn a_file_that_changed_meanwhile_is_noticed() {
        let mut import = Import::new([7; 32], 5).unwrap();
        assert!(import.push(b"abc") && !import.end());
        let mut import = Import::new([7; 32], 5).unwrap();
        assert!(!import.push(b"abcdef"));
        assert!(Import::new([7; 32], MAX_FILE + 1).is_none());
    }
}
