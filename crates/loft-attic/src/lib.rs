//! The attic: an always-on peer that keeps logs which it cannot read. Plain logic, like the
//! client's core: the caller carries out the `Effects`.

mod run;

pub use run::{Options, run};

use std::collections::{BTreeMap, BTreeSet, HashMap};

use loft_data::{
    Body, DeviceId, Entry, PersonId, RoomId, SecretKey, SignedDeviceList, SignedEntry,
};
use loft_log::{Have, RoomLog};
use loft_net::{
    ConnectionKey, ConnectionSecret, MailboxAddress, Message as Wire, Peer, PushSubscription,
};
use loft_people::{AtticLink, Link};
use loft_rules::Members;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

const KEYS: &[u8] = b"keys";
const OWNER: &[u8] = b"owner";
const ENTRY: &[u8] = b"e/";
const MAIL: &[u8] = b"b/";
const STORED: &[u8] = b"s/";
const PUSH: &[u8] = b"p/";
const BOX: &[u8] = b"x/";
const GUEST: &[u8] = b"g/";

const MAX_BLOB: usize = 16 * 1024;
const MAX_BLOBS: usize = 64;
/// Strangers may keep a little here, because a person can set up several devices before meeting
/// the owner. Beyond these limits the oldest goes, so that nobody can block the others.
const MAX_STRANGE_BOXES: usize = 2000;
const MAX_GUESTS: usize = 200;
const MAX_GUEST_ROOM: usize = 256 * 1024;
/// One day longer than an invite lives.
const STRANGE_LIFE_MS: u64 = 8 * 24 * 60 * 60 * 1000;
const SWEEP_MS: u64 = 10 * 60 * 1000;
const MAX_WAITING_ROOMS: usize = 1000;
/// A connected phone may be asleep. Without a confirmation in this time it gets a push.
const CONFIRM_MS: u64 = 5000;
/// Entries on their way to one device, in bytes for each room.
const WINDOW: usize = 4 * 1024 * 1024;
/// Strangers may connect, because that is how a new person answers an invite. They must not take
/// the places of the people who live here.
const MAX_STRANGERS: usize = 64;

/// First store `puts` and `deletes` as one step, then send.
#[derive(Debug, Default)]
pub struct Effects {
    pub puts: Vec<(Vec<u8>, Vec<u8>)>,
    pub deletes: Vec<Vec<u8>>,
    pub sends: Vec<(DeviceId, Wire)>,
    pub pushes: Vec<Push>,
    /// Connections to close.
    pub drops: Vec<DeviceId>,
}

#[derive(Clone, Debug)]
pub struct Push {
    pub device: DeviceId,
    pub to: PushSubscription,
    /// The sealed entry, as `loft_client::read_push` expects it.
    pub payload: Vec<u8>,
}

#[derive(Serialize, Deserialize)]
struct Keys {
    device: [u8; 32],
    connection: [u8; 32],
    claim: [u8; 32],
}

struct Room {
    log: RoomLog,
    members: Members,
    /// What each device has confirmed.
    stored: BTreeMap<DeviceId, Have>,
}

struct PeerState {
    key: ConnectionKey,
    /// Counts up with each connection.
    since: u64,
    person: Option<PersonId>,
    /// Waits until the person is a friend of the owner.
    push: Option<PushSubscription>,
    /// Rooms that this device offered and that were not wanted then.
    ignored: BTreeSet<RoomId>,
    sent: HashMap<RoomId, Have>,
    has: HashMap<RoomId, Have>,
}

/// Blobs at one address.
#[derive(Default)]
struct PostBox {
    about: BoxInfo,
    blobs: Vec<Vec<u8>>,
}

#[derive(Clone, Copy, Default, Serialize, Deserialize)]
struct BoxInfo {
    made_at_ms: u64,
    /// The owner or a friend uses it, so it stays.
    kept: bool,
}

struct Pending {
    due: u64,
    device: DeviceId,
    entry: Entry,
}

pub struct Attic {
    keys: Keys,
    owner: Option<PersonId>,
    rooms: BTreeMap<RoomId, Room>,
    mail: BTreeMap<[u8; 32], PostBox>,
    /// People who are not friends of the owner yet but keep their own room here, and since when.
    guests: BTreeMap<PersonId, u64>,
    subscriptions: BTreeMap<DeviceId, PushSubscription>,
    peers: HashMap<DeviceId, PeerState>,
    pending: Vec<Pending>,
    connections: u64,
    now: u64,
    last_sweep: u64,
    out: Effects,
}

fn encode(value: &impl Serialize) -> Vec<u8> {
    postcard::to_allocvec(value).unwrap_or_default()
}

fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    postcard::from_bytes(bytes).ok()
}

fn random() -> [u8; 32] {
    let mut out = [0; 32];
    #[expect(clippy::expect_used)]
    getrandom::fill(&mut out).expect("the system has a random source");
    out
}

/// The 32 bytes after `prefix`, and the rest.
fn split<'a>(key: &'a [u8], prefix: &[u8]) -> Option<([u8; 32], &'a [u8])> {
    let (id, rest) = key.strip_prefix(prefix)?.split_at_checked(32)?;
    Some((id.try_into().ok()?, rest))
}

impl Attic {
    /// `rows` is everything in the store, in key order.
    pub fn load(rows: Vec<(Vec<u8>, Vec<u8>)>) -> Self {
        let mut out = Effects::default();
        let keys =
            rows.iter().find(|(k, _)| k == KEYS).and_then(|(_, v)| decode(v)).unwrap_or_else(
                || {
                    let keys = Keys { device: random(), connection: random(), claim: random() };
                    out.puts.push((KEYS.into(), encode(&keys)));
                    keys
                },
            );
        let mut attic = Self {
            keys,
            owner: rows.iter().find(|(k, _)| k == OWNER).and_then(|(_, v)| decode(v)),
            rooms: BTreeMap::new(),
            mail: BTreeMap::new(),
            guests: BTreeMap::new(),
            subscriptions: BTreeMap::new(),
            peers: HashMap::new(),
            pending: Vec::new(),
            connections: 0,
            now: 0,
            last_sweep: 0,
            out,
        };
        for (key, value) in &rows {
            if let Some((id, _)) = split(key, ENTRY) {
                if let Some(entry) = decode::<SignedEntry>(value).and_then(SignedEntry::open) {
                    let room =
                        attic.rooms.entry(RoomId(id)).or_insert_with(|| Room::new(RoomId(id)));
                    let members = &mut room.members;
                    // It was accepted before, so it is accepted again.
                    let _ = room.log.insert(entry, |e| members.allow(e));
                }
            } else if let Some((address, _)) = split(key, MAIL) {
                attic.mail.entry(address).or_default().blobs.push(value.clone());
            } else if let Some((address, _)) = split(key, BOX) {
                attic.mail.entry(address).or_default().about = decode(value).unwrap_or_default();
            } else if let Some((person, _)) = split(key, GUEST) {
                attic.guests.insert(PersonId(person), decode(value).unwrap_or_default());
            } else if let Some((device, _)) = split(key, PUSH) {
                attic.subscriptions.extend(decode(value).map(|s| (DeviceId(device), s)));
            }
        }
        for (key, value) in &rows {
            if let Some((id, device)) = split(key, STORED)
                && let (Some(room), Ok(device)) =
                    (attic.rooms.get_mut(&RoomId(id)), device.try_into())
            {
                room.stored.extend(decode(value).map(|have| (DeviceId(device), have)));
            }
        }
        attic
    }

    pub fn device_key(&self) -> SecretKey {
        SecretKey::from_seed(self.keys.device)
    }

    pub fn connection_secret(&self) -> ConnectionSecret {
        ConnectionSecret::from_seed(self.keys.connection)
    }

    /// The connection key as hex. It is public: apps need it to find the attic.
    pub fn public_id(&self) -> String {
        self.connection_secret().public().0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The link that makes someone the owner. `None` once there is one.
    pub fn claim_link(&self, site: &str) -> Option<String> {
        let link =
            AtticLink { attic: self.connection_secret().public().0, secret: self.keys.claim };
        self.owner.is_none().then(|| Link::Attic(link).to_url(site))
    }

    pub fn take_effects(&mut self) -> Effects {
        std::mem::take(&mut self.out)
    }

    pub fn connected(&mut self, peer: Peer) {
        self.connections += 1;
        let state = PeerState {
            key: peer.connection_key,
            since: self.connections,
            person: None,
            push: None,
            ignored: BTreeSet::new(),
            sent: HashMap::new(),
            has: HashMap::new(),
        };
        self.peers.insert(peer.device, state);
        let mut strangers: Vec<_> = self
            .peers
            .iter()
            .filter(|(_, p)| p.person.is_none_or(|person| !self.is_friend(person)))
            .map(|(device, p)| (p.since, *device))
            .collect();
        if strangers.len() > MAX_STRANGERS {
            strangers.sort();
            self.out.drops.extend(strangers.first().map(|(_, device)| *device));
        }
    }

    pub fn disconnected(&mut self, device: DeviceId) {
        self.peers.remove(&device);
    }

    /// The push service said that this subscription has ended.
    pub fn push_gone(&mut self, device: DeviceId) {
        if self.subscriptions.remove(&device).is_some() {
            self.out.deletes.push([PUSH, &device.0].concat());
        }
    }

    /// Call about once a second.
    pub fn tick(&mut self, now_ms: u64) {
        self.now = now_ms;
        if now_ms.saturating_sub(self.last_sweep) >= SWEEP_MS {
            self.last_sweep = now_ms;
            self.sweep();
        }
        let (due, later) =
            std::mem::take(&mut self.pending).into_iter().partition(|p| p.due <= now_ms);
        self.pending = later;
        let due: Vec<Pending> = due;
        for Pending { device, entry, .. } in due {
            let (room, seq) = (entry.header().room, entry.header().seq);
            let confirmed = self
                .rooms
                .get(&room)
                .and_then(|r| r.stored.get(&device))
                .is_some_and(|have| have.includes(entry.header().device, seq));
            if let Some(to) = self.subscriptions.get(&device).filter(|_| !confirmed) {
                self.out.pushes.push(Push {
                    device,
                    to: to.clone(),
                    payload: encode(entry.signed()),
                });
            }
        }
    }

    pub fn message(&mut self, from: DeviceId, message: Wire, now_ms: u64) {
        self.now = now_ms;
        match message {
            Wire::Introduce { devices } => self.introduced(from, &devices),
            Wire::Claim { secret } => self.claimed(from, &secret.0),
            Wire::Have { rooms } => {
                for (id, have) in rooms {
                    self.peer_has(from, id, have);
                }
            }
            Wire::Entries { room, entries } => self.entries(from, room, entries, now_ms),
            Wire::MailboxAppend { address, blob } => {
                let stored = self.append(from, address.0, blob);
                self.send(from, Wire::MailboxAppended { address, stored });
            }
            Wire::MailboxRead { address, from: start } => self.read_mail(from, address, start),
            Wire::PushSubscription(subscription) => {
                if subscription.is_none() {
                    self.push_gone(from);
                }
                if let Some(peer) = self.peers.get_mut(&from) {
                    peer.push = subscription;
                }
                self.keep_push(from);
            }
            Wire::MailboxAppended { .. }
            | Wire::MailboxBlobs { .. }
            | Wire::Claimed { .. }
            | Wire::Receipts { .. }
            | Wire::SharePeers { .. }
            | Wire::ShareAttics { .. } => {}
        }
    }

    fn send(&mut self, to: DeviceId, message: Wire) {
        self.out.sends.push((to, message));
    }

    /// The owner, and everyone who shares a conversation with the owner.
    fn is_friend(&self, person: PersonId) -> bool {
        let Some(owner) = self.owner else { return false };
        person == owner
            || self.rooms.values().any(|r| r.members.contains(owner) && r.members.contains(person))
    }

    fn is_friendly(&self, device: DeviceId) -> bool {
        self.peers.get(&device).and_then(|p| p.person).is_some_and(|p| self.is_friend(p))
    }

    /// Only for people whose messages are kept here.
    fn keep_push(&mut self, device: DeviceId) {
        if !self.is_friendly(device) {
            return;
        }
        if let Some(push) = self.peers.get_mut(&device).and_then(|p| p.push.take()) {
            self.out.puts.push(([PUSH, &device.0].concat(), encode(&push)));
            self.subscriptions.insert(device, push);
        }
    }

    /// Lets someone who is not a friend yet keep their own room here for some days.
    fn host(&mut self, person: PersonId) {
        if self.is_friend(person) || self.guests.contains_key(&person) {
            return;
        }
        if self.guests.len() >= MAX_GUESTS
            && let Some(oldest) =
                self.guests.iter().min_by_key(|(_, since)| **since).map(|(p, _)| *p)
        {
            self.end_guest(oldest);
        }
        self.guests.insert(person, self.now);
        self.out.puts.push(([GUEST, &person.0].concat(), encode(&self.now)));
    }

    /// Removes a guest, and their room if they did not become a friend.
    fn end_guest(&mut self, person: PersonId) {
        self.guests.remove(&person);
        self.out.deletes.push([GUEST, &person.0].concat());
        if self.is_friend(person) {
            return;
        }
        let id = RoomId::own(person);
        let Some(room) = self.rooms.remove(&id) else { return };
        for index in 0..room.log.entries().len() as u64 {
            self.out.deletes.push([ENTRY, &id.0, &index.to_be_bytes()].concat());
        }
        for device in room.stored.keys() {
            self.out.deletes.push([STORED, &id.0, &device.0].concat());
        }
    }

    fn sweep(&mut self) {
        let old = |since: u64| self.now.saturating_sub(since) > STRANGE_LIFE_MS;
        let guests: Vec<_> =
            self.guests.iter().filter(|(_, s)| old(**s)).map(|(p, _)| *p).collect();
        let boxes: Vec<_> = self
            .mail
            .iter()
            .filter(|(_, b)| !b.about.kept && old(b.about.made_at_ms))
            .map(|(address, _)| *address)
            .collect();
        for person in guests {
            self.end_guest(person);
        }
        for address in boxes {
            self.end_box(address);
        }
    }

    fn end_box(&mut self, address: [u8; 32]) {
        let Some(old) = self.mail.remove(&address) else { return };
        self.out.deletes.push([BOX, &address].concat());
        for index in 0..old.blobs.len() as u64 {
            self.out.deletes.push([MAIL, &address, &index.to_be_bytes()].concat());
        }
    }

    fn introduced(&mut self, from: DeviceId, signed: &SignedDeviceList) {
        // The Hello proved the device, and the list proves whose device it is.
        let Some(list) = signed.open().filter(|list| list.contains(from)) else { return };
        if let Some(peer) = self.peers.get_mut(&from) {
            peer.person = Some(list.person);
        }
        self.offer_all(from, list.person);
    }

    fn claimed(&mut self, from: DeviceId, secret: &[u8; 32]) {
        let Some(person) = self.peers.get(&from).and_then(|p| p.person) else { return };
        // Compared as hashes, so that the time taken says nothing about the secret.
        let right = blake3::hash(secret) == blake3::hash(&self.keys.claim);
        let accepted = right && self.owner.is_none_or(|owner| owner == person);
        if accepted {
            self.owner = Some(person);
            self.out.puts.push((OWNER.into(), encode(&person)));
        }
        self.send(from, Wire::Claimed { accepted });
        self.offer_all(from, person);
    }

    /// Tells a device about all rooms of its person. That also asks for what is missing here.
    fn offer_all(&mut self, device: DeviceId, person: PersonId) {
        self.keep_push(device);
        self.host(person);
        let own = RoomId::own(person);
        self.rooms.entry(own).or_insert_with(|| Room::new(own));
        let mut rooms = Vec::new();
        let mut receipts = Vec::new();
        for (id, room) in &self.rooms {
            if room.members.contains(person) || *id == own {
                rooms.push((*id, room.log.have()));
                receipts.push((*id, room.stored_by_others(person)));
            }
        }
        if !rooms.is_empty() {
            self.send(device, Wire::Have { rooms });
        }
        for (room, stored) in receipts.into_iter().filter(|(_, s)| !s.0.is_empty()) {
            self.send(device, Wire::Receipts { room, stored });
        }
    }

    fn may_see(&self, device: DeviceId, id: RoomId) -> bool {
        let Some(person) = self.peers.get(&device).and_then(|p| p.person) else { return false };
        id == RoomId::own(person) || self.rooms.get(&id).is_some_and(|r| r.members.contains(person))
    }

    fn peer_has(&mut self, from: DeviceId, id: RoomId, have: Have) {
        let Some(person) = self.peers.get(&from).and_then(|p| p.person) else { return };
        if !self.rooms.contains_key(&id) {
            let waiting = self.rooms.values().filter(|r| r.is_empty()).count();
            if self.owner != Some(person) || waiting >= MAX_WAITING_ROOMS {
                // The owner may offer it later: someone else made the room with them.
                if let Some(peer) = self.peers.get_mut(&from).filter(|p| p.ignored.len() < 100) {
                    peer.ignored.insert(id);
                }
                return;
            }
            // The first entry decides whether the room is really kept.
            self.rooms.insert(id, Room::new(id));
            let others: Vec<_> = self
                .peers
                .iter()
                .filter(|(_, p)| p.ignored.contains(&id))
                .map(|(d, _)| *d)
                .collect();
            for device in others {
                self.send(device, Wire::Have { rooms: vec![(id, Have::default())] });
            }
        }
        let Some(room) = self.rooms.get_mut(&id) else { return };
        let mine = room.log.have();
        if !room.is_empty() {
            if !self.may_see(from, id) {
                return;
            }
            self.confirm(from, person, id, &have);
        }
        let Some(peer) = self.peers.get_mut(&from) else { return };
        peer.sent.entry(id).or_default().merge(&have);
        let before = peer.has.insert(id, have.clone());
        self.send_missing(from, id);
        // The first question always gets an answer: without it the other side sends nothing.
        if before.as_ref().is_none_or(|before| *before != have && mine.lacks(&have)) {
            self.send(from, Wire::Have { rooms: vec![(id, mine)] });
        }
    }

    /// Remembers what a device has stored and tells the other people.
    fn confirm(&mut self, device: DeviceId, person: PersonId, id: RoomId, have: &Have) {
        let Some(room) = self.rooms.get_mut(&id) else { return };
        // A device can only confirm what exists.
        let real = room.log.have();
        let have = Have(
            have.0.iter().filter_map(|(d, n)| Some((*d, (*n).min(*real.0.get(d)?)))).collect(),
        );
        let stored = room.stored.entry(device).or_default();
        if !stored.merge(&have) {
            return;
        }
        self.out.puts.push(([STORED, &id.0, &device.0].concat(), encode(stored)));
        let others: Vec<_> = self
            .peers
            .iter()
            .filter_map(|(d, p)| Some((*d, p.person?)))
            .filter(|(_, p)| *p != person && room.members.contains(*p))
            .map(|(d, p)| (d, room.stored_by_others(p)))
            .collect();
        for (to, stored) in others {
            self.send(to, Wire::Receipts { room: id, stored });
        }
    }

    fn entries(&mut self, from: DeviceId, id: RoomId, entries: Vec<SignedEntry>, now_ms: u64) {
        let owner = self.owner;
        let friendly = self.is_friendly(from);
        let Some(person) = self.peers.get(&from).and_then(|p| p.person) else { return };
        let Some(room) = self.rooms.get_mut(&id) else { return };
        let was_empty = room.is_empty();
        if !was_empty && !room.members.contains(person) {
            return;
        }
        let size =
            |all: &mut dyn Iterator<Item = &SignedEntry>| all.map(SignedEntry::size).sum::<usize>();
        if !friendly
            && size(&mut room.log.entries().iter().map(Entry::signed)) + size(&mut entries.iter())
                > MAX_GUEST_ROOM
        {
            return;
        }
        let before = room.log.entries().len();
        let members = &mut room.members;
        let mut places = Vec::new();
        for entry in entries.into_iter().filter_map(SignedEntry::open) {
            places.push((entry.header().device, entry.header().seq));
            // Refused entries are left out. The answer below shows the sender what is missing.
            let _ = room.log.insert(entry, |entry| {
                if members.people().next().is_some() {
                    return members.allow(entry);
                }
                let mut first = Members::default();
                let kept = first.allow(entry)
                    && (id == RoomId::own(person)
                        || owner.is_some_and(|owner| first.contains(owner)));
                if kept {
                    *members = first;
                }
                kept
            });
        }
        let new: Vec<Entry> = room.log.entries().get(before..).unwrap_or_default().to_vec();
        for (index, entry) in (before as u64..).zip(&new) {
            self.out
                .puts
                .push(([ENTRY, &id.0, &index.to_be_bytes()].concat(), encode(entry.signed())));
        }
        let have = room.log.have();
        let people: Vec<_> = room.members.people().collect();
        // Someone who runs on an old copy of their data learns it from the entry that stands here.
        let proof = places
            .iter()
            .filter(|(device, _)| *device == from)
            .find_map(|(device, seq)| room.log.proof_of_fork(*device, *seq))
            .map(|entry| entry.signed().clone());
        if let Some(peer) = self.peers.get_mut(&from) {
            // The sender has these, so they must not come back.
            let sent = peer.sent.entry(id).or_default();
            for (device, seq) in places {
                sent.add_next(device, seq);
            }
        }
        if let Some(proof) = proof {
            self.send(from, Wire::Entries { room: id, entries: vec![proof] });
        }
        self.send(from, Wire::Have { rooms: vec![(id, have)] });
        if new.is_empty() {
            return;
        }
        if was_empty {
            // People who just became friends of the owner may keep their own room here too.
            let members: Vec<_> = self
                .peers
                .iter()
                .filter_map(|(d, p)| Some((*d, p.person?)))
                .filter(|(d, p)| *d != from && people.contains(p))
                .collect();
            self.keep_push(from);
            for (device, person) in members {
                self.offer_all(device, person);
            }
        }
        for device in self.peers.keys().copied().collect::<Vec<_>>() {
            if self.may_see(device, id) {
                self.send_missing(device, id);
            }
        }
        self.share_peers(id);
        self.plan_pushes(id, &new, now_ms);
    }

    fn send_missing(&mut self, device: DeviceId, id: RoomId) {
        if !self.may_see(device, id) {
            return;
        }
        let Some(room) = self.rooms.get(&id) else { return };
        let Some(peer) = self.peers.get_mut(&device) else { return };
        let (Some(has), Some(sent)) = (peer.has.get(&id), peer.sent.get_mut(&id)) else { return };
        let entries = room.log.next_for(has, sent, WINDOW);
        self.out.sends.extend(Wire::entries(id, entries).map(|m| (device, m)));
    }

    /// Helps devices that share a room to connect directly.
    fn share_peers(&mut self, id: RoomId) {
        let here: Vec<_> = self
            .peers
            .iter()
            .filter(|(device, _)| self.may_see(**device, id))
            .map(|(device, p)| Peer { device: *device, connection_key: p.key })
            .collect();
        for peer in &here {
            let peers: Vec<_> = here.iter().filter(|p| p.device != peer.device).cloned().collect();
            if !peers.is_empty() {
                self.send(peer.device, Wire::SharePeers { peers });
            }
        }
    }

    fn plan_pushes(&mut self, id: RoomId, new: &[Entry], now_ms: u64) {
        let Some(room) = self.rooms.get(&id).filter(|r| r.members.people().count() > 1) else {
            return;
        };
        for entry in new.iter().filter(|e| e.header().body.kind == Body::SEALED) {
            let author = room.members.person_of(entry.header().device);
            for person in room.members.people().filter(|p| Some(*p) != author) {
                for device in
                    room.members.devices(person).filter(|d| self.subscriptions.contains_key(d))
                {
                    let wait = if self.peers.contains_key(&device) { CONFIRM_MS } else { 0 };
                    self.pending.push(Pending { due: now_ms + wait, device, entry: entry.clone() });
                }
            }
        }
    }

    /// Finds or makes the box. Boxes that a friend uses are kept.
    fn open_box(
        &mut self,
        device: DeviceId,
        address: [u8; 32],
        make: bool,
    ) -> Option<&mut PostBox> {
        let friendly = self.is_friendly(device);
        if !self.mail.contains_key(&address) {
            if !make && !friendly {
                return None;
            }
            let strange = self.mail.iter().filter(|(_, b)| !b.about.kept);
            if !friendly
                && strange.clone().count() >= MAX_STRANGE_BOXES
                && let Some(oldest) =
                    strange.min_by_key(|(_, b)| b.about.made_at_ms).map(|(a, _)| *a)
            {
                self.end_box(oldest);
            }
            let about = BoxInfo { made_at_ms: self.now, kept: friendly };
            self.mail.insert(address, PostBox { about, blobs: Vec::new() });
            self.out.puts.push(([BOX, &address].concat(), encode(&about)));
        }
        let found = self.mail.get_mut(&address)?;
        if friendly && !found.about.kept {
            found.about.kept = true;
            self.out.puts.push(([BOX, &address].concat(), encode(&found.about)));
        }
        Some(found)
    }

    fn append(&mut self, from: DeviceId, address: [u8; 32], blob: Vec<u8>) -> bool {
        if blob.len() > MAX_BLOB {
            return false;
        }
        let Some(found) = self.open_box(from, address, true) else { return false };
        if found.blobs.contains(&blob) {
            return true;
        }
        if found.blobs.len() >= MAX_BLOBS {
            return false;
        }
        let index = found.blobs.len() as u64;
        found.blobs.push(blob.clone());
        self.out.puts.push(([MAIL, &address, &index.to_be_bytes()].concat(), blob));
        true
    }

    fn read_mail(&mut self, to: DeviceId, address: MailboxAddress, start: u32) {
        let mut size = 0;
        let blobs = self
            .open_box(to, address.0, false)
            .into_iter()
            .flat_map(|found| found.blobs.iter().skip(start as usize))
            .take_while(|blob| {
                size += blob.len();
                size <= 512 * 1024
            })
            .cloned()
            .collect();
        self.send(to, Wire::MailboxBlobs { address, from: start, blobs });
    }
}

impl Room {
    fn new(id: RoomId) -> Self {
        Self { log: RoomLog::new(id), members: Members::default(), stored: BTreeMap::new() }
    }

    fn is_empty(&self) -> bool {
        self.log.entries().is_empty()
    }

    fn stored_by_others(&self, person: PersonId) -> Have {
        let mut all = Have::default();
        for (device, have) in &self.stored {
            if self.members.person_of(*device).is_some_and(|p| p != person) {
                all.merge(have);
            }
        }
        all
    }
}
