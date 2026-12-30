//! Files of messages: who has them, who gets them, and by which way. The bytes themselves are in a
//! store of their own, so that the log stays small to load.

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::sync::Arc;

use loft_chat::{Content as ChatContent, FileChange, Payload};
use loft_data::{
    CHUNK, DeviceId, FileId, FileInfo, Picture as Preview, RecordHash, RoomId, chunk_hash,
};
use loft_files::{Ask, Import, Place, Pulls, chunk_key, parse_chunk_key, safe_name};
use loft_net::{Message as Wire, Missing};
use loft_rules::{MAX_RELAYED, may_travel};
use loft_seal::FileKey;

use crate::api::{
    Content, ConversationId, File, FileOut, FileState, NewFile, Picture, Route, Sending, SendingId,
};
use crate::core::{Core, random};
use crate::rows::{self, FileRow, Wish};

/// A chunk to read from the file store and to send.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileSend {
    pub to: DeviceId,
    pub file: FileId,
    pub chunk: u32,
}

#[derive(Default)]
pub(crate) struct Files {
    /// The file store is open, and what it holds is in `stored`.
    ready: bool,
    known: HashMap<FileId, Known>,
    stored: HashMap<FileId, BTreeSet<u32>>,
    rows: HashMap<FileId, FileRow>,
    pulls: Pulls,
    /// Files whose download moved when the conversation was last drawn.
    moving: HashSet<FileId>,
    imports: VecDeque<Outgoing>,
    /// How much of a file another device has asked for, in percent, and when.
    serving: HashMap<(FileId, DeviceId), (u8, u64)>,
    /// The device that sent the message does not have these any more.
    lost: HashSet<FileId>,
    /// The disk is full. Nothing more is fetched until the person tries again.
    full: bool,
}

struct Known {
    info: Arc<FileInfo>,
    room: RoomId,
    message: RecordHash,
    /// This person sent it, from this device or another one.
    mine: bool,
    at_ms: u64,
}

/// A file on its way into the store. Its message is written when it is all there.
struct Outgoing {
    id: SendingId,
    room: RoomId,
    name: String,
    kind: String,
    picture: Option<Preview>,
    import: Import,
}

/// Newer pictures up to the relay limit come by themselves. A new device does not fetch years of
/// them; they come on a tap.
const AUTOMATIC_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Without a question in this time the other side has stopped fetching.
const SERVING_MS: u64 = 15_000;
/// How long a device is not asked again for a file that it does not have.
const AWAY_MS: u64 = 30_000;
/// The same if only the way was wrong. The two sides can see a change of it at different times.
const NO_WAY_MS: u64 = 3000;
/// Files that a peer may say it has.
const MAX_CLAIMS: usize = 100_000;
const NO_FILES: &str = "loft cannot store files on this device.";
const NO_SPACE: &str =
    "There is no space left on this device for this file. Free some space, then try again.";

impl Files {
    fn is_complete(&self, file: FileId, info: &FileInfo) -> bool {
        self.stored.get(&file).map_or(0, BTreeSet::len) == info.chunks.len()
    }

    fn missing(&self, file: FileId, info: &FileInfo) -> Vec<u32> {
        let have = self.stored.get(&file);
        let all = 0..u32::try_from(info.chunks.len()).unwrap_or(0);
        all.filter(|chunk| have.is_none_or(|have| !have.contains(chunk))).collect()
    }

    fn percent(&self, file: FileId, info: &FileInfo) -> u8 {
        percent(self.stored.get(&file).map_or(0, BTreeSet::len), info.chunks.len())
    }

    fn wish(&self, file: FileId) -> Wish {
        self.rows.get(&file).map(|row| row.wish).unwrap_or_default()
    }

    fn by_message(&self, room: RoomId, message: RecordHash) -> Option<FileId> {
        let found = self.known.iter().find(|(_, k)| k.room == room && k.message == message);
        found.map(|(file, _)| *file)
    }
}

fn percent(part: usize, all: usize) -> u8 {
    u8::try_from(part * 100 / all.max(1)).unwrap_or(100)
}

impl Core {
    pub(crate) fn load_file_rows(&mut self, rows: impl Iterator<Item = (FileId, FileRow)>) {
        self.files.rows = rows.collect();
    }

    /// `keys` is everything in the file store. Without this call there are no files here.
    pub fn load_files(&mut self, keys: Vec<Vec<u8>>, now_ms: u64) {
        self.now = now_ms;
        for key in keys {
            match parse_chunk_key(&key) {
                Some((file, chunk)) => {
                    self.files.stored.entry(file).or_default().insert(chunk);
                }
                None => self.out.file_deletes.push(key),
            }
        }
        self.files.ready = true;
        self.sync_files();
        // Left over from a file that was never sent, or deleted just before the program ended.
        let orphans: Vec<_> = self
            .files
            .stored
            .keys()
            .filter(|f| !self.files.known.contains_key(f))
            .copied()
            .collect();
        for file in orphans {
            self.drop_chunks(file);
        }
        self.dirty.extend(self.files.known.values().map(|known| known.room));
    }

    /// Learns which files came and went with messages, and asks for the next chunks.
    pub(crate) fn sync_files(&mut self) {
        if !self.files.ready {
            return;
        }
        let me = self.me.as_ref().map(|me| me.person);
        let mut new = Vec::new();
        let changes: Vec<_> = self
            .rooms
            .values_mut()
            .flat_map(|room| {
                let id = room.id();
                room.chat.take_file_changes().into_iter().map(move |change| (id, change))
            })
            .collect();
        for (room, change) in changes {
            match change {
                FileChange::Added { message, author, at_ms, file: info } => {
                    let file = info.id();
                    let mine = Some(author) == me;
                    let known = Known { info, room, message, mine, at_ms };
                    // The first message with this file keeps it, whoever repeats it.
                    self.files.known.entry(file).or_insert(known);
                    new.push(file);
                }
                FileChange::Removed { message, file } => {
                    self.file_deleted(room, message, file.id())
                }
            }
        }
        for file in new {
            let Some(known) = self.files.known.get(&file) else { continue };
            let picture = known.info.picture.is_some() && known.info.kind.starts_with("image/");
            let recent = self.now.saturating_sub(known.at_ms) < AUTOMATIC_MS;
            let automatic = picture && recent && known.info.size <= MAX_RELAYED;
            let begun = self.files.stored.contains_key(&file);
            if match self.files.wish(file) {
                Wish::None => automatic || begun,
                Wish::Get => true,
                Wish::Stop => false,
            } {
                self.fetch(file);
            }
        }
        self.ask_for_chunks();
    }

    fn file_deleted(&mut self, room: RoomId, message: RecordHash, file: FileId) {
        if self.files.known.get(&file).is_some_and(|known| known.message != message) {
            return;
        }
        self.files.known.remove(&file);
        self.files.pulls.stop(file);
        self.drop_chunks(file);
        let near = self.near(room);
        let attics: Vec<_> = near.into_iter().filter(|device| self.is_attic(*device)).collect();
        for attic in attics {
            self.send(attic, Wire::FileForget { room, files: vec![file] });
        }
        // An attic that is away now must hear of it later. All others learn it from the log.
        if let Some(row) = self.files.rows.get_mut(&file) {
            if let Some(room) = self.rooms.get(&room) {
                row.holders.retain(|device| room.members.person_of(*device).is_none());
            }
            if row.holders.is_empty() {
                self.files.rows.remove(&file);
                self.out.deletes.push(rows::key(rows::FILE, &file.0));
            } else if row.deleted.is_none() {
                row.deleted = Some(room);
                self.save_file_row(file);
            }
        }
    }

    fn drop_chunks(&mut self, file: FileId) {
        let chunks = self.files.stored.remove(&file).unwrap_or_default();
        self.out.file_deletes.extend(chunks.into_iter().map(|chunk| chunk_key(file, chunk)));
    }

    fn save_file_row(&mut self, file: FileId) {
        let key = rows::key(rows::FILE, &file.0);
        match self.files.rows.get(&file) {
            Some(row) => self.out.puts.push((key, rows::encode(row))),
            None => self.out.deletes.push(key),
        }
    }

    /// Connected devices and attics that share this room.
    fn near(&self, room: RoomId) -> Vec<DeviceId> {
        let Some(room) = self.rooms.get(&room) else { return Vec::new() };
        self.peers.keys().copied().filter(|device| self.shares(*device, room)).collect()
    }

    /// May the bytes of a file of this size go between this device and that one now?
    fn may_pass(&self, size: u64, device: DeviceId) -> bool {
        let direct = self.peers.get(&device).is_some_and(|p| p.route == Some(Route::Direct));
        // An attic takes only small ones, whatever the way.
        may_travel(size, direct && !self.is_attic(device))
    }

    // Fetching

    fn fetch(&mut self, file: FileId) {
        let Some(known) = self.files.known.get(&file) else { return };
        let missing = self.files.missing(file, &known.info);
        if !missing.is_empty() && !self.files.full {
            self.dirty.insert(known.room);
            self.files.pulls.start(file, missing);
        }
    }

    fn ask_for_chunks(&mut self) {
        let mut pulls = std::mem::take(&mut self.files.pulls);
        let asks = pulls.next(self.now, |file| self.sources(file));
        for Ask { from, file, chunk } in asks {
            if let Some(room) = self.files.known.get(&file).map(|known| known.room) {
                self.send(from, Wire::FileWant { room, file, chunk });
            }
        }
        let moving: HashSet<_> = pulls.files().filter(|file| pulls.is_moving(*file)).collect();
        for file in moving.symmetric_difference(&self.files.moving) {
            self.dirty.extend(self.files.known.get(file).map(|known| known.room));
        }
        self.files.moving = moving;
        self.files.pulls = pulls;
        let old = |since: u64| self.now.saturating_sub(since) > SERVING_MS;
        let ended: Vec<_> =
            self.files.serving.iter().filter(|(_, (_, at))| old(*at)).map(|(k, _)| *k).collect();
        for key in ended {
            self.files.serving.remove(&key);
            self.dirty.extend(self.files.known.get(&key.0).map(|known| known.room));
        }
    }

    fn sources(&self, file: FileId) -> Vec<DeviceId> {
        let Some(known) = self.files.known.get(&file) else { return Vec::new() };
        let mut found = self.near(known.room);
        let has =
            |device: &DeviceId| self.peers.get(device).is_some_and(|p| p.has_files.contains(&file));
        found.retain(|device| {
            // An old attic keeps no files and does not answer.
            (!self.is_attic(*device) || has(device)) && self.may_pass(known.info.size, *device)
        });
        let direct = |device: &DeviceId| {
            self.peers.get(device).is_some_and(|p| p.route == Some(Route::Direct))
        };
        found
            .sort_by_key(|device| (!direct(device), !has(device), self.is_attic(*device), *device));
        found
    }

    pub(crate) fn get_file(&mut self, room: RoomId, message: RecordHash) {
        if !self.files.ready {
            self.problem = Some(NO_FILES.into());
            return;
        }
        let Some(file) = self.files.by_message(room, message) else { return };
        self.files.full = false;
        self.files.lost.remove(&file);
        self.files.rows.entry(file).or_default().wish = Wish::Get;
        self.save_file_row(file);
        self.fetch(file);
    }

    pub(crate) fn stop_file(&mut self, room: RoomId, message: RecordHash) {
        let Some(file) = self.files.by_message(room, message) else { return };
        self.files.pulls.stop(file);
        let Some(known) = self.files.known.get(&file) else { return };
        if self.files.is_complete(file, &known.info) {
            return;
        }
        self.drop_chunks(file);
        self.files.rows.entry(file).or_default().wish = Wish::Stop;
        self.save_file_row(file);
        self.dirty.insert(room);
    }

    /// The file of a message, if all of it is here.
    pub fn whole_file(
        &self,
        conversation: ConversationId,
        message: [u8; 32],
    ) -> Option<Arc<FileInfo>> {
        let file = self.files.by_message(RoomId(conversation.0), RecordHash(message))?;
        let info = &self.files.known.get(&file)?.info;
        self.files.is_complete(file, info).then(|| info.clone())
    }

    // Messages

    pub(crate) fn file_message(&mut self, from: DeviceId, message: Wire) {
        if !self.files.ready {
            return;
        }
        match message {
            Wire::FileOffer { room, files } => self.file_offer(from, room, files),
            Wire::FileHave { room, files } => self.file_have(from, room, files),
            Wire::FileWant { room, file, chunk } => self.file_want(from, room, file, chunk),
            Wire::FileChunk { file, chunk, data } => self.file_chunk(from, file, chunk, data),
            Wire::FileMissing { file, why, .. } => self.file_missing(from, file, why),
            _ => {}
        }
    }

    fn is_shared(&self, device: DeviceId, room: RoomId) -> bool {
        self.rooms.get(&room).is_some_and(|room| self.shares(device, room))
    }

    fn file_offer(&mut self, from: DeviceId, room: RoomId, files: Vec<(FileId, u64)>) {
        if !self.is_shared(from, room) {
            return;
        }
        let mut here = Vec::new();
        for (file, _) in files {
            let Some(known) = self.files.known.get(&file).filter(|k| k.room == room) else {
                continue;
            };
            if self.files.is_complete(file, &known.info) {
                here.push(file);
            } else {
                self.files.lost.remove(&file);
                self.files.pulls.offered(from, file);
            }
        }
        if !here.is_empty() {
            self.send(from, Wire::FileHave { room, files: here });
        }
    }

    fn file_have(&mut self, from: DeviceId, room: RoomId, files: Vec<FileId>) {
        if !self.is_shared(from, room) {
            return;
        }
        for file in files {
            // Also before the message is here: that can take a moment.
            if let Some(peer) = self.peers.get_mut(&from).filter(|p| p.has_files.len() < MAX_CLAIMS)
            {
                peer.has_files.insert(file);
            }
            self.files.pulls.offered(from, file);
            if self.files.known.get(&file).is_some_and(|known| known.room == room && known.mine) {
                self.files.serving.remove(&(file, from));
                if self.files.rows.entry(file).or_default().holders.insert(from) {
                    self.save_file_row(file);
                }
                self.dirty.insert(room);
            }
        }
    }

    fn file_want(&mut self, from: DeviceId, room: RoomId, file: FileId, chunk: u32) {
        if !self.is_shared(from, room) {
            return;
        }
        let known = self.files.known.get(&file).filter(|known| known.room == room);
        let here = self.files.stored.get(&file).is_some_and(|have| have.contains(&chunk));
        let Some(known) = known.filter(|_| here) else {
            return self.send(from, Wire::FileMissing { room, file, why: Missing::NotHere });
        };
        if !self.may_pass(known.info.size, from) {
            let why = Missing::TooLargeForRelay;
            return self.send(from, Wire::FileMissing { room, file, why });
        }
        let part = percent(chunk as usize, known.info.chunks.len());
        let before = self.files.serving.insert((file, from), (part, self.now));
        if before.is_none_or(|(before, _)| before != part) {
            self.dirty.insert(room);
        }
        self.out.file_sends.push(FileSend { to: from, file, chunk });
    }

    fn file_chunk(&mut self, from: DeviceId, file: FileId, chunk: u32, data: Vec<u8>) {
        let Some(known) = self.files.known.get(&file) else { return };
        if !self.files.pulls.wants(file, chunk) || !self.is_shared(from, known.room) {
            return;
        }
        let (info, room) = (known.info.clone(), known.room);
        if !self.may_pass(info.size, from) {
            return self.files.pulls.refused(from, file, self.now + NO_WAY_MS);
        }
        let right = data.len() <= CHUNK + FileKey::EXTRA
            && info.chunks.get(chunk as usize) == Some(&chunk_hash(&data));
        if !right {
            return self.files.pulls.broke(from, file);
        }
        let before = self.files.percent(file, &info);
        self.files.stored.entry(file).or_default().insert(chunk);
        self.out.file_puts.push((chunk_key(file, chunk), data));
        if self.files.percent(file, &info) != before {
            self.dirty.insert(room);
        }
        if self.files.pulls.arrived(from, file, chunk, self.now) {
            self.dirty.insert(room);
            for device in self.near(room) {
                self.send(device, Wire::FileHave { room, files: vec![file] });
            }
        }
    }

    fn file_missing(&mut self, from: DeviceId, file: FileId, why: Missing) {
        let wait = if why == Missing::NotHere { AWAY_MS } else { NO_WAY_MS };
        self.files.pulls.refused(from, file, self.now + wait);
        let Some(known) = self.files.known.get(&file) else {
            // An attic confirms that it forgot a deleted file.
            if let Some(row) = self.files.rows.get_mut(&file)
                && row.holders.remove(&from)
            {
                if row.holders.is_empty() {
                    self.files.rows.remove(&file);
                }
                self.save_file_row(file);
            }
            return;
        };
        let room = known.room;
        if why == Missing::NotHere {
            let author = self.rooms.get(&room).and_then(|r| r.place(known.message));
            if author.is_some_and(|(device, _)| device == from) {
                self.files.lost.insert(file);
            }
            if let Some(peer) = self.peers.get_mut(&from) {
                peer.has_files.remove(&file);
            }
            if self.files.rows.get_mut(&file).is_some_and(|row| row.holders.remove(&from)) {
                self.save_file_row(file);
            }
        }
        self.dirty.insert(room);
    }

    /// Tells a device about the files of this person in a room, as far as it knows their messages
    /// and has not confirmed the files.
    pub(crate) fn offer_files(&mut self, to: DeviceId, id: RoomId) {
        let (Some(room), Some(peer)) = (self.rooms.get(&id), self.peers.get(&to)) else { return };
        let Some(has) = peer.has.get(&id) else { return };
        let attic = self.is_attic(to);
        let mut deleted = Vec::new();
        if attic {
            let gone = |row: &FileRow| row.deleted == Some(id) && row.holders.contains(&to);
            deleted.extend(self.files.rows.iter().filter(|(_, r)| gone(r)).map(|(file, _)| *file));
        }
        let new = |file: &FileId, known: &Known| {
            known.mine
                && known.room == id
                && !peer.offered.contains(file)
                && (!attic || known.info.size <= MAX_RELAYED)
                && self.files.rows.get(file).is_none_or(|row| !row.holders.contains(&to))
                && room.place(known.message).is_some_and(|(d, seq)| has.includes(d, seq))
                && self.files.is_complete(*file, &known.info)
        };
        let files: Vec<_> = self
            .files
            .known
            .iter()
            .filter(|(file, known)| new(file, known))
            .map(|(file, known)| (*file, known.info.size))
            .collect();
        if let Some(peer) = self.peers.get_mut(&to) {
            peer.offered.extend(files.iter().map(|(file, _)| *file));
        }
        if !files.is_empty() {
            self.send(to, Wire::FileOffer { room: id, files });
        }
        if !deleted.is_empty() {
            self.send(to, Wire::FileForget { room: id, files: deleted });
        }
    }

    pub(crate) fn files_disconnected(&mut self, device: DeviceId) {
        self.files.pulls.disconnected(device);
        self.files.serving.retain(|(_, to), _| *to != device);
    }

    // Sending

    pub(crate) fn send_files(&mut self, room: RoomId, files: &[NewFile]) {
        if !self.files.ready {
            self.problem = Some(NO_FILES.into());
            return;
        }
        for file in files {
            let Some(import) = Import::new(random(), file.size) else {
                self.problem =
                    Some(format!("{} is larger than 100 MB, so it was not sent.", file.name));
                continue;
            };
            let picture = file.picture.as_ref().map(|picture| Preview {
                width: picture.width,
                height: picture.height,
                preview: picture.preview.clone(),
            });
            self.files.imports.push_back(Outgoing {
                id: file.id,
                room,
                name: safe_name(&file.name),
                kind: file.kind.clone(),
                picture,
                import,
            });
            self.dirty.insert(room);
        }
    }

    pub(crate) fn cancel_sending(&mut self, id: SendingId) {
        let Some(at) = self.files.imports.iter().position(|o| o.id == id) else { return };
        let Some(outgoing) = self.files.imports.remove(at) else { return };
        self.drop_chunks(outgoing.import.id());
        self.dirty.insert(outgoing.room);
    }

    /// The file that `import` must go on with, and whether it can do so without more bytes.
    pub fn importing(&self) -> Option<(SendingId, bool)> {
        self.files.imports.front().map(|o| (o.id, o.import.is_busy() || o.import.is_done()))
    }

    /// The next bytes of a file that is being sent. `None`: there are no more.
    pub fn import(&mut self, id: SendingId, bytes: Option<&[u8]>, now_ms: u64) {
        self.now = now_ms;
        let Some(outgoing) = self.files.imports.front_mut().filter(|o| o.id == id) else { return };
        let import = &mut outgoing.import;
        if import.is_done() {
            // All chunks are stored now, so the message may say that they exist.
            return self.write_file();
        }
        let good = match bytes {
            Some(bytes) => import.push(bytes),
            None => import.end(),
        };
        if !good {
            let why =
                format!("{} could not be read to its end, so it was not sent.", outgoing.name);
            self.problem = Some(why);
            return self.cancel_sending(id);
        }
        let (file, before) = (import.id(), import.percent());
        loop {
            let chunks = import.take();
            for (chunk, data) in &chunks {
                self.files.stored.entry(file).or_default().insert(*chunk);
                self.out.file_puts.push((chunk_key(file, *chunk), data.clone()));
            }
            // A photo goes on in the next step.
            if chunks.is_empty() || import.is_busy() {
                break;
            }
        }
        if import.percent() != before {
            self.dirty.insert(outgoing.room);
        }
    }

    fn write_file(&mut self) {
        let Some(outgoing) = self.files.imports.pop_front() else { return };
        let Outgoing { room, name, kind, picture, import, .. } = outgoing;
        self.dirty.insert(room);
        if import.place() == Place::Unsure {
            self.problem = Some(format!(
                "loft could not check whether {name} says where it was taken. It went out as it is."
            ));
        }
        let file = import.id();
        let info = import.finish(name, kind, picture);
        if !info.is_sound() {
            return self.drop_chunks(file);
        }
        self.say(room, &Payload::File(info));
        self.upkeep();
        // Without a message nobody would ever ask for them.
        if !self.files.known.contains_key(&file) {
            self.drop_chunks(file);
        }
    }

    /// These chunks did not get into the store.
    pub fn files_not_stored(&mut self, keys: &[Vec<u8>], full: bool) {
        for (file, chunk) in keys.iter().filter_map(|key| parse_chunk_key(key)) {
            if let Some(have) = self.files.stored.get_mut(&file) {
                have.remove(&chunk);
            }
            if let Some(id) =
                self.files.imports.iter().find(|o| o.import.id() == file).map(|o| o.id)
            {
                self.problem = Some(if full { NO_SPACE } else { NO_FILES }.into());
                self.cancel_sending(id);
            }
            self.files.pulls.stop(file);
            self.dirty.extend(self.files.known.get(&file).map(|known| known.room));
        }
        self.files.full = full;
        if full {
            for file in self.files.pulls.files().collect::<Vec<_>>() {
                self.files.pulls.stop(file);
                self.dirty.extend(self.files.known.get(&file).map(|known| known.room));
            }
        }
    }

    // Showing

    pub(crate) fn sending(&self, room: RoomId) -> Vec<Sending> {
        let mine = self.files.imports.iter().filter(|o| o.room == room);
        mine.map(|o| Sending { id: o.id, name: o.name.clone(), percent: o.import.percent() })
            .collect()
    }

    /// How a file of a message shows.
    pub(crate) fn show_file(&self, room: RoomId, message: RecordHash, info: &FileInfo) -> Content {
        let file = info.id();
        let known = self
            .files
            .known
            .get(&file)
            .filter(|known| known.message == message && known.room == room);
        let picture = info.picture.as_ref().map(|picture| Picture {
            width: picture.width,
            height: picture.height,
            preview: picture.preview.clone(),
        });
        Content::File(Arc::new(File {
            name: safe_name(&info.name),
            kind: info.kind.clone(),
            size: info.size,
            picture,
            state: known.map_or(
                // Until the file store is open nothing is known about any file.
                if self.files.ready { FileState::Gone } else { FileState::Offered },
                |known| self.file_state(file, known),
            ),
            out: known.and_then(|known| self.file_out(file, known)),
        }))
    }

    fn file_state(&self, file: FileId, known: &Known) -> FileState {
        let files = &self.files;
        if files.is_complete(file, &known.info) {
            return FileState::Here;
        }
        let lost = files.lost.contains(&file);
        if !files.pulls.contains(file) {
            return match (files.full, lost) {
                (true, _) => FileState::NoSpace,
                (_, true) => FileState::Gone,
                _ => FileState::Offered,
            };
        }
        if files.pulls.is_moving(file) {
            return FileState::Getting(files.percent(file, &known.info));
        }
        let near = self.near(known.room);
        let someone = near.iter().any(|device| !self.is_attic(*device));
        let way = near.iter().any(|device| self.may_pass(known.info.size, *device));
        match (someone, way) {
            (true, false) => FileState::NeedsDirect,
            _ if lost => FileState::Gone,
            _ => FileState::Waiting,
        }
    }

    /// What the sender should know about the way of the file, beyond that of the message.
    fn file_out(&self, file: FileId, known: &Known) -> Option<FileOut> {
        let room = self.rooms.get(&known.room).filter(|_| known.mine)?;
        let theirs = |device: &DeviceId| room.members.person_of(*device) == room.with;
        let part = self.files.serving.iter().filter(|((f, to), _)| *f == file && theirs(to));
        if let Some((_, (percent, _))) = part.max_by_key(|(_, (percent, _))| *percent) {
            return Some(FileOut::Going(*percent));
        }
        let holders = self.files.rows.get(&file).map(|row| &row.holders);
        // Attics are the only holders that are no members.
        let safe = |d: &DeviceId| theirs(d) || room.members.person_of(*d).is_none();
        if holders.is_some_and(|holders| holders.iter().any(safe)) {
            return None;
        }
        let mut here = self.peers.iter().filter(|(_, p)| p.person == room.with).peekable();
        if here.peek().is_none() {
            return Some(FileOut::WhenBothHere);
        }
        let way = here.any(|(device, _)| self.may_pass(known.info.size, *device));
        (!way).then_some(FileOut::NeedsDirect)
    }

    pub(crate) fn show_content(&self, room: RoomId, message: &loft_chat::Message) -> Content {
        match &message.content {
            ChatContent::Text(text) => Content::Text(text.clone()),
            ChatContent::File(info) => self.show_file(room, message.position.hash, info),
            ChatContent::Deleted => Content::Deleted,
            ChatContent::Locked => Content::Locked,
            ChatContent::Unknown => Content::Unknown,
        }
    }
}
