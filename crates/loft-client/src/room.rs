//! One room with everything that is known about it.

use std::collections::{BTreeSet, HashMap, HashSet};

use loft_chat::{Conversation, Opened, Payload};
use loft_data::{
    Body, Control, DeviceId, DeviceList, Entry, KeyId, PersonId, Position, RecordHash, RoomId,
    SealKey, SecretKey, SignedDeviceList,
};
use loft_log::{Have, Refused, RoomLog};
use loft_net::ConnectionKey;
use loft_rules::{Members, history_order};
use loft_seal::{RoomKey, SealSecret, Sealed};
use serde::{Deserialize, Serialize};

use crate::rows::{self, Marks, Me, PushRoom};

/// What is inside a sealed entry of a person's own room. Add new kinds only at the end.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Own {
    Name(String),
    Attic(ConnectionKey),
    Conversation {
        room: RoomId,
        with: PersonId,
    },
    Read {
        room: RoomId,
        have: Have,
    },
    /// Something for the person's notes: a `loft_chat::Payload` in bytes. Versions that do not know
    /// it skip it.
    Note(Vec<u8>),
    /// What the person calls one of their devices. An empty name takes it back. The latest counts.
    DeviceName {
        device: DeviceId,
        name: String,
        at_ms: u64,
    },
}

pub struct Room {
    pub log: RoomLog,
    pub members: Members,
    pub chat: Conversation,
    pub marks: Marks,
    pub read: Have,
    /// The other person. `None` for the own room.
    pub with: Option<PersonId>,
    me: PersonId,
    /// Each with where it first appeared, and who wrote it there.
    keys: HashMap<KeyId, (Position, DeviceId, RoomKey)>,
    /// To whom each key is sealed already.
    covered: HashMap<KeyId, BTreeSet<SealKey>>,
    locked: Vec<Entry>,
    places: HashMap<RecordHash, (DeviceId, u64)>,
    own: Vec<Own>,
}

impl Room {
    pub fn new(id: RoomId, me: PersonId, with: Option<PersonId>) -> Self {
        Self {
            log: RoomLog::new(id),
            members: Members::default(),
            chat: Conversation::default(),
            marks: Marks::default(),
            read: Have::default(),
            with,
            me,
            keys: HashMap::new(),
            covered: HashMap::new(),
            locked: Vec::new(),
            places: HashMap::new(),
            own: Vec::new(),
        }
    }

    pub fn id(&self) -> RoomId {
        self.log.room()
    }

    /// Returns the entries that must be stored.
    pub fn insert(&mut self, entry: Entry, secrets: &[SealSecret]) -> Result<Vec<Entry>, Refused> {
        let (members, me, with) = (&mut self.members, self.me, self.with);
        let accepted = self.log.insert(entry, |entry| {
            if members.people().next().is_some() {
                return members.allow(entry);
            }
            // The beginning must name exactly the people that this room is for.
            let mut first = Members::default();
            let expected: BTreeSet<_> = [Some(me), with].into_iter().flatten().collect();
            let right = first.allow(entry) && first.people().collect::<BTreeSet<_>>() == expected;
            if right {
                *members = first;
            }
            right
        })?;
        for entry in &accepted {
            self.places.insert(entry.hash(), (entry.header().device, entry.header().seq));
            self.apply(entry, secrets);
        }
        Ok(accepted)
    }

    fn apply(&mut self, entry: &Entry, secrets: &[SealSecret]) {
        let header = entry.header();
        match header.body.kind {
            Body::CONTROL => {
                let Some(Control::Key { id, sealed }) = Control::from_body(&header.body) else {
                    return;
                };
                self.covered.entry(id).or_default().extend(sealed.iter().map(|s| s.to));
                let position = entry.position();
                if let Some((first, author, _)) = self.keys.get_mut(&id) {
                    if history_order(&position, first).is_lt() {
                        (*first, *author) = (position, header.device);
                    }
                    return;
                }
                let key = secrets.iter().find_map(|secret| {
                    RoomKey::open_from(self.log.room(), header.device, id, &sealed, secret)
                });
                if let Some(key) = key {
                    self.keys.insert(id, (position, header.device, key));
                    for entry in std::mem::take(&mut self.locked) {
                        self.apply(&entry, secrets);
                    }
                }
            }
            Body::SEALED | Body::QUIET => self.apply_sealed(entry),
            _ => {}
        }
    }

    fn apply_sealed(&mut self, entry: &Entry) {
        let header = entry.header();
        let quiet = header.body.kind == Body::QUIET;
        let Some(author) = self.members.person_of(header.device) else { return };
        let sealed: Option<Sealed> = rows::decode(&header.body.data);
        let known = sealed.as_ref().and_then(|s| self.keys.get(&s.key));
        let plain = match (&sealed, known) {
            (Some(sealed), Some((_, _, key))) => key.open(header.room, header.device, sealed),
            (Some(_), None) => {
                self.locked.push(entry.clone());
                if self.with.is_some() && !quiet {
                    self.chat.add(entry.position(), author, header.at_ms, Opened::Locked);
                }
                return;
            }
            (None, _) => None,
        };
        let payload = if self.with.is_none() {
            match plain.and_then(|p| rows::decode(&p)) {
                Some(Own::Note(note)) => Payload::from_bytes(&note),
                other => return self.own.extend(other),
            }
        } else {
            plain.and_then(|p| Payload::from_bytes(&p))
        };
        // Nobody was told about a quiet entry, so nothing that a person should read may be in it.
        if quiet && !matches!(payload, Some(Payload::Pin { .. })) {
            return;
        }
        let opened = payload.map_or(Opened::Unknown, Opened::Payload);
        self.chat.add(entry.position(), author, header.at_ms, opened);
    }

    /// What arrived in the own room since the last call.
    pub fn take_own(&mut self) -> Vec<Own> {
        std::mem::take(&mut self.own)
    }

    /// The newest key that no removed device has.
    fn current_key(&self) -> Option<&RoomKey> {
        let gone = self.members.gone_keys();
        let safe = |id: &KeyId, author: &DeviceId| {
            !self.members.is_gone(*author)
                && self.covered.get(id).is_none_or(|to| gone.iter().all(|key| !to.contains(key)))
        };
        self.keys
            .iter()
            .filter(|(id, (_, author, _))| safe(id, author))
            .max_by(|(_, (a, ..)), (_, (b, ..))| history_order(a, b))
            .map(|(_, (_, _, key))| key)
    }

    /// Before anything is written here: removed devices have every key that this one knows.
    pub fn needs_new_key(&self) -> bool {
        !self.keys.is_empty() && self.current_key().is_none()
    }

    pub fn can_write(&self) -> bool {
        !self.keys.is_empty()
    }

    /// Seals `plain` with the newest room key, for a body of this kind.
    pub fn seal(
        &self,
        kind: u16,
        device: DeviceId,
        plain: &[u8],
        random: [u8; 24],
    ) -> Option<Body> {
        let sealed = self.current_key()?.seal(self.id(), device, plain, random)?;
        Some(Body { kind, data: rows::encode(&sealed) })
    }

    /// A key entry for `to`.
    pub fn key_body(&self, key: &RoomKey, author: DeviceId, to: &[SealKey]) -> Option<Body> {
        let sealed = to.iter().filter_map(|to| key.seal_to(self.id(), author, *to)).collect();
        Control::Key { id: key.id(), sealed }.to_body()
    }

    /// The next entry that this device should write so that everyone in the room, and every
    /// device of `me`, has what they need. `None` when there is nothing to do.
    pub fn upkeep(
        &mut self,
        me: &Me,
        mine: &DeviceList,
        device: &SecretKey,
        name: &str,
        random: [u8; 24],
    ) -> Option<Body> {
        if let Some(body) = self.missing_list(me, mine, device.device()) {
            return Some(body);
        }
        let wanted = self.members.seal_keys_of(me.person);
        for (id, (_, _, key)) in &self.keys {
            let covered = self.covered.entry(*id).or_default();
            let missing: Vec<_> =
                wanted.iter().copied().filter(|to| !covered.contains(to)).collect();
            if !missing.is_empty() {
                // Marked at once, so that an invalid key is not tried again and again.
                covered.extend(&missing);
                let key = key.clone();
                return self.key_body(&key, device.device(), &missing);
            }
        }
        if self.with.is_some()
            && !name.is_empty()
            && self.current_key().is_some()
            && self.chat.name(me.person) != Some(name)
        {
            let name = Payload::Name(name.into()).to_bytes()?;
            return self.seal(Body::SEALED, device.device(), &name, random);
        }
        None
    }

    /// The list of `me`, if the room does not have all of it. `mine` is the same list, opened.
    fn missing_list(&self, me: &Me, mine: &DeviceList, this: DeviceId) -> Option<Body> {
        let (listed, signed) = self.members.list(me.person)?;
        // Without its own list in the room, this device may not write there. Another device that
        // was added at the same moment may have used the same number.
        let unknown = self.members.person_of(this).is_none();
        if !unknown && !mine.adds_to(listed) {
            return None;
        }
        // A list that brings nothing to this one would be written again and again.
        let news = |list: &SignedDeviceList| unknown || signed.join(list) != *signed;
        let root = me.list.root()?;
        // The root comes first where it is new: older versions of loft understand only that.
        if root.open()?.contains(this) && (unknown || mine.number > listed.number) && news(&root) {
            return Control::Devices(root).to_body();
        }
        (root != me.list && news(&me.list)).then(|| Control::Added(me.list.clone()).to_body())?
    }

    pub fn place(&self, message: RecordHash) -> Option<(DeviceId, u64)> {
        self.places.get(&message).copied()
    }

    pub fn is_unread(&self, message: &loft_chat::Message) -> bool {
        message.author != self.me
            && message.content != loft_chat::Content::Deleted
            && self
                .place(message.position.hash)
                .is_some_and(|(device, seq)| !self.read.includes(device, seq))
    }

    pub fn has_unread(&self) -> bool {
        self.chat.messages().rev().any(|m| self.is_unread(m))
    }

    /// For the service worker.
    pub fn push_room(&self, name: String) -> PushRoom {
        let others = self.with.into_iter().flat_map(|p| self.members.authors(p)).collect();
        let mut keys: Vec<_> =
            self.keys.iter().map(|(id, (_, _, key))| (*id, key.clone())).collect();
        keys.sort_by_key(|(id, _)| *id);
        PushRoom { name, others, keys }
    }

    /// Does every key that is used in this room open with `keys` of this device?
    pub fn is_open_for(&self, device_seal: SealKey) -> bool {
        let sealed_to_me: HashSet<_> = self
            .covered
            .iter()
            .filter(|(_, to)| to.contains(&device_seal))
            .map(|(id, _)| *id)
            .collect();
        !self.keys.is_empty()
            && self.locked.is_empty()
            && self.keys.keys().all(|id| sealed_to_me.contains(id))
    }
}

#[cfg(test)]
mod tests {
    use loft_chat::Content;
    use loft_data::{Create, ListedDevice};
    use loft_people::{Words, first_list};

    use super::*;

    #[test]
    fn a_quiet_entry_shows_nothing_before_and_after_its_key_arrives() {
        let device = SecretKey::from_seed([1; 32]);
        let list = |n: u8, device: DeviceId| {
            let (words, seal_key) = (Words::new([n; 32]), SealSecret::from_seed([n; 32]).public());
            let device = ListedDevice { device, seal_key, label: "x".into() };
            first_list(&words, seal_key, device).expect("a list")
        };
        let kim = list(1, device.device());
        let sam = list(2, SecretKey::from_seed([2; 32]).device());
        let [me, with] = [&kim, &sam].map(|list| list.open().expect("signed").person);
        let create = Create { random: [0; 32], members: vec![kim, sam] };
        let id = create.room().expect("a room");
        let mut room = Room::new(id, me, Some(with));
        let secret = SealSecret::from_seed([1; 32]);
        let key = RoomKey::new([5; 32]);
        let key_body = room.key_body(&key, device.device(), &[secret.public()]).expect("sealed");
        let seal = |kind, payload: Payload| {
            let plain = payload.to_bytes().expect("bytes");
            let sealed = key.seal(id, device.device(), &plain, [6; 24]).expect("sealed");
            Body { kind, data: rows::encode(&sealed) }
        };
        let write = |room: &mut Room, body, secrets: &[SealSecret]| {
            let entry = room.log.next(&device, 0, body).expect("an entry");
            let hash = entry.hash();
            assert_eq!(room.insert(entry, secrets).map(|new| new.len()), Ok(1));
            hash
        };
        let create = Control::Create(create).to_body().expect("a body");
        write(&mut room, create, &[]);
        let hello = write(&mut room, seal(Body::SEALED, Payload::Text("hello".into())), &[]);
        let pin = Payload::Pin { message: hello, on: true };
        write(&mut room, seal(Body::QUIET, pin), &[]);
        // Nobody would be told about this one.
        write(&mut room, seal(Body::QUIET, Payload::Text("hidden".into())), &[]);
        write(&mut room, Body { kind: Body::QUIET, data: vec![1] }, &[]);
        let shown = |room: &Room| room.chat.messages().map(|m| m.content.clone()).collect();
        let locked: Vec<Content> = shown(&room);
        assert_eq!((locked, room.chat.pinned()), (vec![Content::Locked], vec![]));

        write(&mut room, key_body, &[secret]);
        let open: Vec<Content> = shown(&room);
        assert_eq!((open, room.chat.pinned()), (vec![Content::Text("hello".into())], vec![hello]));
    }
}
