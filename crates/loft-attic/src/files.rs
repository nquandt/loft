//! Small files, so that they arrive while the other person is away. The attic has no key for them
//! and does not even know their names.

use std::collections::{BTreeMap, BTreeSet};

use loft_data::{CHUNK, DeviceId, FileId, PersonId, RoomId, chunks};
use loft_files::{Ask, Pulls, chunk_key, parse_chunk_key};
use loft_net::{Message as Wire, Missing};
use loft_rules::MAX_RELAYED;
use loft_seal::FileKey;
use serde::{Deserialize, Serialize};

use crate::{Attic, decode, encode, split};

const FILE: &[u8] = b"f/";
/// How long a device is not asked again for a file that it does not have.
const AWAY_MS: u64 = 30_000;

/// A chunk to read from the file store and to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileSend {
    pub to: DeviceId,
    pub file: FileId,
    pub chunk: u32,
}

#[derive(Default)]
pub(crate) struct Files {
    /// How many bytes may be here at most. 0: no files.
    limit: u64,
    kept: BTreeMap<FileId, Kept>,
    pulls: Pulls,
}

#[derive(Serialize, Deserialize)]
struct Kept {
    room: RoomId,
    /// Only this person can have it deleted.
    from: PersonId,
    size: u64,
    since_ms: u64,
    #[serde(skip)]
    stored: BTreeSet<u32>,
}

impl Kept {
    fn is_whole(&self) -> bool {
        self.stored.len() == chunks(self.size) as usize
    }
}

fn row(file: FileId) -> Vec<u8> {
    [FILE, &file.0].concat()
}

impl Attic {
    /// Keeps files up to `limit` bytes in all. `keys` is everything in the file store.
    pub fn load_files(&mut self, rows: &[(Vec<u8>, Vec<u8>)], keys: Vec<Vec<u8>>, limit: u64) {
        self.files.limit = limit;
        for (key, value) in rows {
            if let (Some((file, _)), Some(kept)) = (split(key, FILE), decode::<Kept>(value)) {
                self.files.kept.insert(FileId(file), kept);
            }
        }
        for key in keys {
            let place = parse_chunk_key(&key)
                .and_then(|(file, chunk)| Some((self.files.kept.get_mut(&file)?, chunk)));
            match place {
                Some((kept, chunk)) => {
                    kept.stored.insert(chunk);
                }
                None => self.out.file_deletes.push(key),
            }
        }
        // Whoever has them offers them again.
        let parts: Vec<_> =
            self.files.kept.iter().filter(|(_, k)| !k.is_whole()).map(|(f, _)| *f).collect();
        for file in parts {
            self.drop_file(file);
        }
        self.make_room(0);
    }

    fn drop_file(&mut self, file: FileId) {
        self.files.pulls.stop(file);
        let Some(kept) = self.files.kept.remove(&file) else { return };
        self.out.deletes.push(row(file));
        self.out.file_deletes.extend(kept.stored.iter().map(|chunk| chunk_key(file, *chunk)));
    }

    /// Lets the oldest files go. Their people still have them.
    fn make_room(&mut self, size: u64) {
        let mut used: u64 = self.files.kept.values().map(|kept| kept.size).sum();
        while used + size > self.files.limit {
            let oldest = self.files.kept.iter().min_by_key(|(_, kept)| kept.since_ms);
            let Some((file, kept)) = oldest.map(|(file, kept)| (*file, kept.size)) else { return };
            used -= kept;
            self.drop_file(file);
        }
    }

    pub(crate) fn file_message(&mut self, from: DeviceId, message: Wire) {
        match message {
            Wire::FileOffer { room, files } => {
                for (file, size) in files {
                    self.file_offer(from, room, file, size);
                }
            }
            Wire::FileWant { room, file, chunk } if self.may_see(from, room) => {
                let kept = self.files.kept.get(&file);
                if kept.is_some_and(|kept| kept.room == room && kept.stored.contains(&chunk)) {
                    self.out.file_sends.push(FileSend { to: from, file, chunk });
                } else {
                    self.send(from, Wire::FileMissing { room, file, why: Missing::NotHere });
                }
            }
            Wire::FileChunk { file, chunk, data } => self.file_chunk(from, file, chunk, data),
            Wire::FileMissing { file, .. } => {
                self.files.pulls.refused(from, file, self.now + AWAY_MS);
            }
            Wire::FileForget { files, .. } => {
                let person = self.peers.get(&from).and_then(|peer| peer.person);
                for file in files {
                    if self.files.kept.get(&file).is_some_and(|k| Some(k.from) == person) {
                        self.drop_file(file);
                    }
                }
            }
            _ => {}
        }
        self.ask_for_chunks();
    }

    fn file_offer(&mut self, from: DeviceId, room: RoomId, file: FileId, size: u64) {
        let known = self.rooms.get(&room).is_some_and(|room| !room.is_empty());
        if !known || !self.is_friendly(from) || !self.may_see(from, room) {
            return;
        }
        if size > MAX_RELAYED.min(self.files.limit) {
            return;
        }
        let Some(person) = self.peers.get(&from).and_then(|peer| peer.person) else { return };
        if let Some(kept) = self.files.kept.get(&file) {
            if kept.is_whole() && kept.room == room {
                self.send(from, Wire::FileHave { room, files: vec![file] });
            } else {
                self.files.pulls.offered(from, file);
            }
            return;
        }
        self.make_room(size);
        let kept = Kept { room, from: person, size, since_ms: self.now, stored: BTreeSet::new() };
        self.out.puts.push((row(file), encode(&kept)));
        self.files.kept.insert(file, kept);
        self.files.pulls.start(file, 0..chunks(size));
        self.whole(file);
    }

    /// Nobody here can tell whether a chunk is right. The devices that read it can.
    fn file_chunk(&mut self, from: DeviceId, file: FileId, chunk: u32, data: Vec<u8>) {
        let person = self.peers.get(&from).and_then(|peer| peer.person);
        let Some(kept) = self.files.kept.get_mut(&file).filter(|k| Some(k.from) == person) else {
            return;
        };
        if !self.files.pulls.wants(file, chunk) {
            return;
        }
        let rest = kept.size - u64::from(chunk) * CHUNK as u64;
        if data.len() as u64 != rest.min(CHUNK as u64) + FileKey::EXTRA as u64 {
            return self.files.pulls.broke(from, file);
        }
        kept.stored.insert(chunk);
        self.out.file_puts.push((chunk_key(file, chunk), data));
        self.files.pulls.arrived(from, file, chunk, self.now);
        self.whole(file);
    }

    /// Tells everyone in the conversation about a file that is complete now.
    fn whole(&mut self, file: FileId) {
        let Some(kept) = self.files.kept.get(&file).filter(|kept| kept.is_whole()) else { return };
        let room = kept.room;
        for device in self.peers.keys().copied().collect::<Vec<_>>() {
            if self.may_see(device, room) {
                self.send(device, Wire::FileHave { room, files: vec![file] });
            }
        }
    }

    pub(crate) fn show_files(&mut self, to: DeviceId, room: RoomId) {
        let files: Vec<_> = self
            .files
            .kept
            .iter()
            .filter(|(_, kept)| kept.room == room && kept.is_whole())
            .map(|(file, _)| *file)
            .collect();
        if !files.is_empty() && self.may_see(to, room) {
            self.send(to, Wire::FileHave { room, files });
        }
    }

    pub(crate) fn ask_for_chunks(&mut self) {
        let (kept, peers) = (&self.files.kept, &self.peers);
        let asks = self.files.pulls.next(self.now, |file| {
            let from = kept.get(&file).map(|kept| kept.from);
            peers
                .iter()
                .filter(|(_, p)| p.person.is_some() && p.person == from)
                .map(|(d, _)| *d)
                .collect()
        });
        for Ask { from, file, chunk } in asks {
            if let Some(room) = self.files.kept.get(&file).map(|kept| kept.room) {
                self.send(from, Wire::FileWant { room, file, chunk });
            }
        }
    }

    pub(crate) fn files_disconnected(&mut self, device: DeviceId) {
        self.files.pulls.disconnected(device);
    }

    /// These chunks did not get into the store, such as on a full disk.
    pub fn files_not_stored(&mut self, keys: &[Vec<u8>]) {
        for (file, _) in keys.iter().filter_map(|key| parse_chunk_key(key)) {
            self.drop_file(file);
        }
    }
}
