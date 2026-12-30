//! The client as plain logic. It never waits, reads a clock or touches a disk or a network: the
//! caller passes everything in and carries out the `Effects`.

mod adding;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::Arc;

use loft_chat::{MAX_TEXT, Payload};
use loft_data::{
    Body, Control, Create, DeviceId, FileId, ListedDevice, PersonId, RecordHash, RoomId, SecretKey,
    SignedDeviceList,
};
use loft_log::Have;
use loft_net::{
    ClaimSecret, ConnectionKey, ConnectionSecret, MailboxAddress, Message as Wire, Peer,
    PushSubscription,
};
use loft_people::{
    Asked, Card, DeviceLink, INVITE_LIFE_MS, InviteLink, Invited, Link, Mailbox, Progress, Words,
    add_device, first_list,
};
use loft_seal::{RoomKey, SealSecret};

use crate::api::*;
use crate::calls::Calls;
use crate::files::{FileSend, Files};
use crate::room::{Own, Room};
use crate::rows::{self, Adding, AskedRow, Attics, Hints, InvitedRow, Keys, Marks, Me};

#[derive(Clone, Debug)]
pub struct Config {
    /// The web address in links, without a slash at the end.
    pub site: String,
    /// This program can make voice calls.
    pub calls: bool,
}

/// What the caller must do: store `file_puts` in the file store, then `puts` and `deletes` as one
/// step, then remove `file_deletes`, then send. Nothing may be sent before it is stored, or a restart
/// could write a second history. A message with a file is written only when its chunks are stored.
#[derive(Debug, Default)]
pub struct Effects {
    pub puts: Vec<(Vec<u8>, Vec<u8>)>,
    pub deletes: Vec<Vec<u8>>,
    pub sends: Vec<(DeviceId, Wire)>,
    pub calls: Vec<CallEvent>,
    pub file_puts: Vec<(Vec<u8>, Vec<u8>)>,
    pub file_deletes: Vec<Vec<u8>>,
    /// Chunks to read and to send, after everything else.
    pub file_sends: Vec<FileSend>,
}

pub(crate) struct PeerState {
    key: ConnectionKey,
    pub(crate) person: Option<PersonId>,
    /// What the other side has or was sent, for each room that it asked for.
    sent: HashMap<RoomId, Have>,
    /// The last `Have` of the other side.
    pub(crate) has: HashMap<RoomId, Have>,
    mail: HashMap<MailboxAddress, Vec<Vec<u8>>>,
    /// The addresses of other devices that this one was told.
    told: Hints,
    told_attics: Vec<ConnectionKey>,
    /// The list with which it said who it is.
    shown: Option<SignedDeviceList>,
    /// This device said who it is.
    introduced: bool,
    pub(crate) route: Option<Route>,
    /// Files that it was told about on this connection.
    pub(crate) offered: BTreeSet<FileId>,
    /// Files that it said it has.
    pub(crate) has_files: BTreeSet<FileId>,
}

pub struct Core {
    pub(crate) config: Config,
    pub(crate) calls: Calls,
    pub(crate) files: Files,
    keys: Keys,
    device: SecretKey,
    seal: SealSecret,
    pub(crate) me: Option<Me>,
    adds: adding::Adds,
    adding: Option<Adding>,
    adding_since: Option<u64>,
    name: String,
    /// With the time of each name.
    device_names: HashMap<DeviceId, (u64, String)>,
    attics: Attics,
    hints: Hints,
    /// Names from invites. They count until the person's own entry arrives.
    pub(crate) card_names: BTreeMap<PersonId, String>,
    push: Option<PushSubscription>,
    pub(crate) rooms: BTreeMap<RoomId, Room>,
    invited: BTreeMap<[u8; 32], InvitedRow>,
    asked: BTreeMap<[u8; 32], AskedRow>,
    invite_states: BTreeMap<[u8; 32], InviteState>,
    /// A link that was opened before there was a person.
    waiting_link: Option<String>,
    /// Attics that only hold a mailbox for this device: of a link that waits, or of a person who
    /// is being added. They learn nothing about the rooms.
    visited: BTreeSet<ConnectionKey>,
    /// The other device of this person that helps to add this one.
    helper: Option<ConnectionKey>,
    /// The mailboxes of the invites that this device made. Only in memory: after a restart the
    /// other side posts again.
    boxes: HashMap<[u8; 32], Vec<Vec<u8>>>,
    /// Another history of this device exists.
    old_copy: bool,
    /// The words removed this device.
    removed: bool,
    own_attics: Vec<ConnectionKey>,
    pub(crate) peers: HashMap<DeviceId, PeerState>,
    pub(crate) problem: Option<String>,
    pub(crate) now: u64,
    last_poll: u64,
    pub(crate) out: Effects,
    pub(crate) dirty: BTreeSet<RoomId>,
    shown: HashMap<RoomId, Arc<Conversation>>,
}

const POLL_MS: u64 = 2500;
const ADD_LIMIT_MS: u64 = 45_000;
/// More blobs than any honest mailbox has.
const MAX_MAIL: usize = 200;
/// Entries on their way to one device, in bytes for each room.
const WINDOW: usize = 4 * 1024 * 1024;
const MAX_HINTS: usize = 2000;
const MAX_ATTICS: usize = 5;
const MAX_BLOB: usize = 16 * 1024;
const MAX_BLOBS: usize = 64;
const NOT_SET_UP: &str =
    "loft is still setting up this device, so this did not work yet. Please try again in a moment.";
const NO_DEVICE_LINK: &str =
    "Please paste the link of your attic. The words alone do not say where your messages are.";

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut out = [0; N];
    // Without randomness no key is safe, so stopping is the only right answer.
    #[expect(clippy::expect_used)]
    getrandom::fill(&mut out).expect("the system has a random source");
    out
}

impl Core {
    /// `rows` is everything in the store, in key order.
    pub fn load(rows: Vec<(Vec<u8>, Vec<u8>)>, config: Config, now_ms: u64) -> Self {
        let mut map: BTreeMap<Vec<u8>, Vec<u8>> = rows.into_iter().collect();
        let mut out = Effects::default();
        let keys = map.get(rows::KEYS).and_then(|v| rows::decode(v)).unwrap_or_else(|| {
            let keys = Keys::new([random(), random(), random()]);
            out.puts.push((rows::KEYS.into(), rows::encode(&keys)));
            keys
        });
        let read = |key: &[u8]| map.get(key).cloned();
        let mut core = Self {
            device: keys.device(),
            seal: keys.seal(),
            keys,
            me: read(rows::ME).and_then(|v| rows::decode(&v)),
            adds: adding::Adds::load(&map),
            adding: read(rows::ADDING).and_then(|v| rows::decode(&v)),
            adding_since: None,
            name: String::new(),
            device_names: HashMap::new(),
            attics: read(rows::ATTICS).and_then(|v| rows::decode(&v)).unwrap_or_default(),
            card_names: read(rows::CARD_NAMES).and_then(|v| rows::decode(&v)).unwrap_or_default(),
            hints: read(rows::HINTS).and_then(|v| rows::decode(&v)).unwrap_or_default(),
            push: read(rows::PUSH).and_then(|v| rows::decode(&v)),
            rooms: BTreeMap::new(),
            invited: BTreeMap::new(),
            asked: BTreeMap::new(),
            invite_states: BTreeMap::new(),
            waiting_link: None,
            visited: BTreeSet::new(),
            helper: None,
            boxes: HashMap::new(),
            old_copy: read(rows::OLD_COPY).is_some(),
            removed: false,
            own_attics: read(rows::OWN_ATTICS).and_then(|v| rows::decode(&v)).unwrap_or_default(),
            peers: HashMap::new(),
            problem: None,
            now: now_ms,
            last_poll: 0,
            out,
            dirty: BTreeSet::new(),
            shown: HashMap::new(),
            config,
            calls: Calls::default(),
            files: Files::default(),
        };
        if core.adding.is_some() {
            core.adding_since = Some(now_ms);
        }
        if core.own_attics.is_empty() && map.contains_key(rows::OWNS_ATTIC) {
            core.own_attics.extend(core.attics.known.last());
        }
        core.load_rooms(&mut map);
        core.load_invites(&map);
        let files = map.range(rows::FILE.to_vec()..).take_while(|(k, _)| k.starts_with(rows::FILE));
        core.load_file_rows(files.filter_map(|(key, value)| {
            Some((FileId(key[rows::FILE.len()..].try_into().ok()?), rows::decode(value)?))
        }));
        core.upkeep();
        core
    }

    fn load_rooms(&mut self, map: &mut BTreeMap<Vec<u8>, Vec<u8>>) {
        let Some(me) = self.me.as_ref().map(|me| me.person) else { return };
        let mut stored: BTreeMap<RoomId, Vec<Vec<u8>>> = BTreeMap::new();
        for (key, value) in
            map.range(rows::ENTRY.to_vec()..).take_while(|(k, _)| k.starts_with(rows::ENTRY))
        {
            let id =
                key.get(rows::ENTRY.len()..rows::ENTRY.len() + 32).and_then(|b| b.try_into().ok());
            if let Some(id) = id {
                stored.entry(RoomId(id)).or_default().push(value.clone());
            }
        }
        // The own room first: it says which other rooms there are.
        let own = RoomId::own(me);
        self.rooms.insert(own, Room::new(own, me, None));
        self.replay(own, stored.remove(&own).unwrap_or_default());
        self.apply_own();
        self.load_marks(own, map);
        for (id, entries) in stored {
            self.replay(id, entries);
            self.load_marks(id, map);
        }
    }

    fn load_marks(&mut self, id: RoomId, map: &BTreeMap<Vec<u8>, Vec<u8>>) {
        let marks = map.get(&rows::key(rows::MARKS, &id.0)).and_then(|v| rows::decode::<Marks>(v));
        if let (Some(room), Some(marks)) = (self.rooms.get_mut(&id), marks) {
            room.marks = marks;
        }
    }

    fn replay(&mut self, id: RoomId, entries: Vec<Vec<u8>>) {
        let secrets = self.secrets();
        let Some(room) = self.rooms.get_mut(&id) else { return };
        for bytes in entries {
            let entry = rows::decode::<loft_data::SignedEntry>(&bytes).and_then(|e| e.open());
            if let Some(entry) = entry {
                // It was accepted before, so it is accepted again.
                let _ = room.insert(entry, &secrets);
            }
        }
        self.dirty.insert(id);
    }

    fn load_invites(&mut self, map: &BTreeMap<Vec<u8>, Vec<u8>>) {
        for (key, value) in map {
            if key.starts_with(rows::INVITED)
                && let Some(row) = rows::decode::<InvitedRow>(value)
            {
                let link = Link::Invite(row.invite.link.clone()).to_url(&self.config.site);
                if row.finish.is_none() {
                    self.invite_states.insert(row.invite.link.secret, InviteState::Link(link));
                }
                self.invited.insert(row.invite.link.secret, row);
            } else if key.starts_with(rows::ASKED)
                && let Some(row) = rows::decode::<AskedRow>(value)
            {
                self.invite_states
                    .insert(row.invite.link.secret, InviteState::Asked { name: None, words: None });
                self.asked.insert(row.invite.link.secret, row);
            }
        }
    }

    pub fn connection_secret(&self) -> ConnectionSecret {
        self.keys.connection()
    }

    pub fn device_key(&self) -> SecretKey {
        self.device.clone()
    }

    /// Whom to stay connected to.
    pub fn wanted(&self) -> BTreeSet<ConnectionKey> {
        let mine = self.keys.connection().public();
        {
            let asked = self.asked.values().map(|row| ConnectionKey(row.invite.link.at));
            let known = self.attics.known.iter().chain(self.hints.values()).chain(&self.visited);
            known.copied().chain(asked).chain(self.helper).chain(self.adds.wanted())
        }
        .filter(|key| *key != mine)
        .collect()
    }

    pub fn take_effects(&mut self) -> Effects {
        std::mem::take(&mut self.out)
    }

    // Storage

    fn put(&mut self, key: impl Into<Vec<u8>>, value: &impl serde::Serialize) {
        self.out.puts.push((key.into(), rows::encode(value)));
    }

    fn save_me(&mut self) {
        if let Some(me) = &self.me {
            self.out.puts.push((rows::ME.into(), rows::encode(me)));
        }
    }

    fn save_attics(&mut self) {
        self.out.puts.push((rows::ATTICS.into(), rows::encode(&self.attics)));
    }

    // Commands

    pub fn command(&mut self, command: Command, now_ms: u64) {
        self.now = now_ms;
        match command {
            Command::CreatePerson { name, device_label } => {
                self.create_person(name.trim(), device_label)
            }
            Command::AddThisDevice { words, attic_link, device_label } => {
                self.add_this_device(&words, attic_link.as_deref(), device_label);
            }
            Command::ShowAddCode { device_label } => self.show_add_code(device_label),
            Command::UseAddLink { link, device_label, sure } => {
                self.use_add_link(&link, device_label, sure);
            }
            Command::AnswerAdding(yes) => self.answer_adding(yes),
            Command::StopAddCode => self.stop_add_code(),
            Command::WordsSaved => {
                if let Some(me) = &mut self.me {
                    me.words = None;
                }
                self.save_me();
            }
            Command::RemoveDevices { devices, words } => self.remove_devices(&devices, &words),
            Command::Invite => self.invite(),
            Command::CancelInvite(InviteId(id)) => self.cancel_invite(id),
            Command::OpenLink(link) => self.open_link(&link),
            Command::WordsMatch { invite, matches } => self.words_match(invite.0, matches),
            Command::Send { conversation, text } => {
                let text = text.trim();
                if text.len() > MAX_TEXT {
                    self.problem =
                        Some("This message is too long. Please send it in parts.".into());
                } else if !text.is_empty() {
                    self.say(RoomId(conversation.0), &Payload::Text(text.into()));
                }
            }
            Command::Delete { conversation, message } => {
                let (id, message) = (RoomId(conversation.0), RecordHash(message.0));
                let me = self.me.as_ref().map(|me| me.person);
                if let (Some(me), Some(room)) = (me, self.rooms.get(&id))
                    && room.chat.can_delete(me, message)
                {
                    self.say(id, &Payload::Delete(message));
                }
            }
            Command::Pin { conversation, message, on } => {
                let (id, message) = (RoomId(conversation.0), RecordHash(message.0));
                if let Some(room) = self.rooms.get(&id)
                    && room.chat.can_pin(message)
                    && room.chat.pinned().contains(&message) != on
                {
                    self.say(id, &Payload::Pin { message, on });
                }
            }
            Command::NameDevice { device, name } => {
                let (device, name) = (DeviceId(device), short(name.trim(), 40, 100));
                let old = self.device_names.get(&device);
                if self.me.is_some() && old.map_or("", |(_, name)| name) != name {
                    // Also if the clock of the device that wrote the last one is ahead.
                    let at_ms = self.now.max(old.map_or(0, |(at, _)| at.saturating_add(1)));
                    self.tell_own(&Own::DeviceName { device, name, at_ms });
                }
            }
            Command::SendFiles { conversation, files } => {
                self.send_files(RoomId(conversation.0), &files);
            }
            Command::CancelSending(id) => self.cancel_sending(id),
            Command::GetFile { conversation, message } => {
                self.get_file(RoomId(conversation.0), RecordHash(message.0));
            }
            Command::StopFile { conversation, message } => {
                self.stop_file(RoomId(conversation.0), RecordHash(message.0));
            }
            Command::MarkRead(ConversationId(id)) => self.mark_read(RoomId(id)),
            Command::EnablePush { endpoint, p256dh, auth, vapid_private } => {
                let push = PushSubscription { endpoint, p256dh, auth, vapid_private };
                self.put(rows::PUSH, &push);
                for attic in self.connected_attics() {
                    self.send(attic, Wire::PushSubscription(Some(push.clone())));
                }
                self.push = Some(push);
            }
            Command::Ring { conversation, call } => self.ring(RoomId(conversation.0), call),
            Command::CallSignal { call, signal } => self.call_signal(call, signal),
            // `run` does these: the keys of the network change, voice is in a hurry, and the bytes of
            // files are in a store.
            Command::StartOver | Command::Voice(_) | Command::ReadFile { .. } => {}
            Command::DismissProblem => self.problem = None,
            Command::Wake => self.poll(),
        }
        self.upkeep();
    }

    fn listed_device(&self, label: String) -> ListedDevice {
        let label = short(&label, 24, 100);
        ListedDevice { device: self.device.device(), seal_key: self.seal.public(), label }
    }

    fn create_person(&mut self, name: &str, label: String) {
        if self.me.is_some() || name.is_empty() {
            return;
        }
        let entropy = random();
        let words = Words::new(entropy);
        let recovery = SealSecret::from_seed(words.recovery_secret()).public();
        let Some(list) = first_list(&words, recovery, self.listed_device(label)) else { return };
        let person = words.approval_key().person();
        self.stop_add_code();
        self.enter(Me {
            person,
            list: list.clone(),
            list_box: words.mailbox(),
            words: Some(entropy),
            recovery: None,
        });
        let own = RoomId::own(person);
        self.start_room(own, Create { random: random(), members: vec![list] });
        self.name = short(name, 40, 100);
        self.tell_own(&Own::Name(self.name.clone()));
        for attic in self.attics.known.clone() {
            self.tell_own(&Own::Attic(attic));
        }
        self.greet_all();
    }

    /// This device belongs to a person now.
    fn enter(&mut self, me: Me) {
        let own = RoomId::own(me.person);
        self.rooms.insert(own, Room::new(own, me.person, None));
        self.me = Some(me);
        self.save_me();
        self.adding = None;
        self.adding_since = None;
        self.out.deletes.push(rows::ADDING.into());
    }

    /// Writes the first two entries: who belongs to the room, and its key.
    fn start_room(&mut self, id: RoomId, create: Create) {
        if let Some(body) = Control::Create(create).to_body() {
            self.write(id, body);
        }
        let key = RoomKey::new(random());
        let body = self
            .rooms
            .get(&id)
            .and_then(|room| room.key_body(&key, self.device.device(), &room.members.seal_keys()));
        if let Some(body) = body {
            self.write(id, body);
        }
    }

    fn add_this_device(&mut self, words: &str, attic_link: Option<&str>, label: String) {
        if self.me.is_some() {
            return;
        }
        if Words::parse(words).is_none() {
            self.problem = Some(
                "These are not 24 correct words. Please check the spelling and the order.".into(),
            );
            return;
        }
        match attic_link.map(Link::parse) {
            Some(Some(link)) => self.visit(&link),
            Some(None) => {
                self.problem = Some("This link is not complete.".into());
                return;
            }
            None => {}
        }
        if self.attics.known.is_empty() && self.visited.is_empty() && self.helper.is_none() {
            self.problem = Some(NO_DEVICE_LINK.into());
            return;
        }
        self.problem = None;
        self.stop_add_code();
        let adding =
            Adding { words: Words::parse(words).map(|w| w.entropy()).unwrap_or_default(), label };
        self.put(rows::ADDING, &adding);
        self.adding = Some(adding);
        self.adding_since = Some(self.now);
        self.poll();
    }

    /// Reads the person's device list from an attic and signs the next one with this device.
    fn finish_adding(&mut self, host: ConnectionKey, list_blobs: &[Vec<u8>]) {
        let Some(adding) = &self.adding else { return };
        let words = Words::new(adding.words);
        let (person, mailbox) = (words.approval_key().person(), words.mailbox());
        let newest = newest_list(&mailbox, list_blobs, person).and_then(|list| list.open());
        let Some(mut current) = newest else { return };
        // Two devices may have been added at the same moment, each without the other. What the words
        // did not sign themselves has been checked against `removed` already.
        for list in lists(&mailbox, list_blobs, person).filter_map(|list| list.root()?.open()) {
            for device in list.devices {
                if !current.contains(device.device) && !current.removed.contains(&device.device) {
                    current.devices.push(device);
                }
            }
        }
        let Some(list) = add_device(&words, &current, self.listed_device(adding.label.clone()))
        else {
            self.stop_adding("This device could not be added. You may have too many devices.");
            return;
        };
        self.enter(Me {
            person,
            list,
            list_box: mailbox,
            words: None,
            recovery: Some(words.recovery_secret()),
        });
        // From here on this is one of the person's devices, and no longer a guest anywhere.
        self.visited.clear();
        if self.helper.take() != Some(host) {
            self.learn_attic(host);
        } else if let Some((device, _)) = self.peers.iter().find(|(_, peer)| peer.key == host) {
            self.hints.insert(*device, host);
        }
        self.greet_all();
    }

    fn stop_adding(&mut self, why: &str) {
        self.adding = None;
        self.adding_since = None;
        self.out.deletes.push(rows::ADDING.into());
        self.problem = Some(why.into());
    }

    fn invite(&mut self) {
        let Some(me) = &self.me else { return };
        if self.name.is_empty() {
            self.problem = Some(NOT_SET_UP.into());
            return;
        }
        let link =
            InviteLink { from: me.person, at: self.keys.connection().public().0, secret: random() };
        let card = self.card(me);
        let url = Link::Invite(link.clone()).to_url(&self.config.site);
        let id = link.secret;
        let row = InvitedRow { invite: Invited::new(link, card, random(), self.now), finish: None };
        self.put(rows::key(rows::INVITED, &id), &row);
        self.invited.insert(id, row);
        self.invite_states.insert(id, InviteState::Link(url));
        self.poll();
    }

    fn card(&self, me: &Me) -> Card {
        Card { name: self.name.clone(), devices: me.list.for_device(self.device.device()) }
    }

    fn cancel_invite(&mut self, id: [u8; 32]) {
        self.invite_states.remove(&id);
        if self.asked.remove(&id).is_some() {
            self.out.deletes.push(rows::key(rows::ASKED, &id));
        }
        if self.invited.get(&id).is_some_and(|row| row.finish.is_none()) {
            self.finish_invite(id, None);
        }
    }

    fn open_link(&mut self, text: &str) {
        let Some(link) = Link::parse(text) else {
            self.problem = Some("This is not a complete loft link.".into());
            return;
        };
        if !self.can_open_links() {
            // Already useful: a new device can find its person there.
            self.visit(&link);
            self.waiting_link = Some(text.into());
            return;
        }
        let Some(me) = &self.me else { return };
        match link {
            Link::Attic(link) => {
                self.learn_attic(ConnectionKey(link.attic));
                if !self.attics.claims.contains(&link) {
                    self.attics.claims.push(link);
                }
                self.save_attics();
                self.claim();
            }
            Link::Device(_) => {
                self.problem = Some(
                    "This link is for a new device of yours. Paste it there, together with your 24 words."
                        .into(),
                );
            }
            // The interface sends these another way, because it knows the name of the device.
            Link::Add(_) => {}
            Link::Invite(link) if link.from == me.person => {
                self.problem =
                    Some("This is your own invite link. Send it to the other person.".into());
            }
            Link::Invite(link) => {
                if self.asked.contains_key(&link.secret) {
                    return;
                }
                let card = self.card(me);
                let id = link.secret;
                let row = AskedRow { invite: Asked::new(link, card, random(), self.now) };
                self.put(rows::key(rows::ASKED, &id), &row);
                self.asked.insert(id, row);
                self.invite_states.insert(id, InviteState::Asked { name: None, words: None });
                self.poll();
            }
        }
    }

    fn visit(&mut self, link: &Link) {
        match link {
            Link::Invite(_) => {}
            Link::Attic(link) => {
                self.visited.insert(ConnectionKey(link.attic));
            }
            Link::Device(link) => {
                self.helper = Some(ConnectionKey(link.at));
                self.visited.extend(link.attics.iter().copied().map(ConnectionKey));
            }
            Link::Add(link) => self.helper = Some(ConnectionKey(link.at)),
        }
    }

    /// A card without a name is no use to the other person, and a new device learns the name late.
    fn can_open_links(&self) -> bool {
        self.me.as_ref().is_some_and(|me| me.words.is_none()) && !self.name.is_empty()
    }

    fn words_match(&mut self, id: [u8; 32], matches: bool) {
        let Some(row) = self.invited.get_mut(&id).filter(|row| row.finish.is_none()) else {
            return;
        };
        let blobs = self.boxes.get(&id).cloned().unwrap_or_default();
        let Progress::Compare { other, .. } = row.invite.step(&blobs) else {
            self.problem = Some("loft is not connected. Please try again in a moment.".into());
            return;
        };
        if !matches {
            self.invite_states.insert(
                id,
                InviteState::Ended("The words were different, so someone else may have opened the link. Nobody was added. Please make a new link and send it another way.".into()),
            );
            self.finish_invite(id, None);
            return;
        }
        let (Some(me), Some(theirs)) = (&self.me, other.devices.open()) else { return };
        let create = Create {
            random: random(),
            members: vec![self.card(me).devices, other.devices.clone()],
        };
        let (Some(room), person) = (create.room(), me.person) else { return };
        self.rooms.insert(room, Room::new(room, person, Some(theirs.person)));
        self.learn_card_name(theirs.person, other.name);
        self.start_room(room, create);
        self.tell_own(&Own::Conversation { room, with: theirs.person });
        self.invite_states.remove(&id);
        self.finish_invite(id, Some(room));
        self.offer_room(room);
    }

    fn learn_card_name(&mut self, person: PersonId, name: String) {
        self.card_names.insert(person, name);
        self.out.puts.push((rows::CARD_NAMES.into(), rows::encode(&self.card_names)));
    }

    fn finish_invite(&mut self, id: [u8; 32], room: Option<RoomId>) {
        let Some(row) = self.invited.get_mut(&id) else { return };
        row.finish = row.invite.finish(room);
        self.out.puts.push((rows::key(rows::INVITED, &id), rows::encode(row)));
        self.poll();
    }

    fn mark_read(&mut self, id: RoomId) {
        let Some(room) = self.rooms.get_mut(&id) else { return };
        if !room.has_unread() {
            return;
        }
        let have = room.log.have();
        if room.read.merge(&have) {
            self.dirty.insert(id);
            self.tell_own(&Own::Read { room: id, have });
        }
    }

    // Writing

    pub(crate) fn say(&mut self, id: RoomId, payload: &Payload) {
        let Some(plain) = payload.to_bytes() else { return };
        let quiet = matches!(payload, Payload::Pin { .. });
        let kind = if quiet { Body::QUIET } else { Body::SEALED };
        if self.rooms.get(&id).is_some_and(|room| room.with.is_none()) {
            return self.write_sealed(id, kind, &rows::encode(&Own::Note(plain)));
        }
        self.write_sealed(id, kind, &plain);
    }

    fn tell_own(&mut self, own: &Own) {
        if let Some(me) = &self.me {
            self.write_sealed(RoomId::own(me.person), Body::SEALED, &rows::encode(own));
        }
    }

    fn write_sealed(&mut self, id: RoomId, kind: u16, plain: &[u8]) {
        self.renew_key(id);
        let room = self.rooms.get(&id);
        let body = room.and_then(|r| r.seal(kind, self.device.device(), plain, random()));
        match body {
            Some(body) => self.write(id, body),
            None => self.problem = Some(NOT_SET_UP.into()),
        }
    }

    fn write(&mut self, id: RoomId, body: Body) {
        let entry =
            self.rooms.get(&id).and_then(|room| room.log.next(&self.device, self.now, body));
        if !entry.is_some_and(|entry| self.insert(id, entry)) {
            self.problem = Some(NOT_SET_UP.into());
        }
    }

    /// Adds an entry from here or from outside, stores what became valid and passes it on.
    /// Returns `false` for an entry that is refused.
    fn insert(&mut self, id: RoomId, entry: loft_data::Entry) -> bool {
        let secrets = self.secrets();
        let Some(room) = self.rooms.get_mut(&id) else { return false };
        let before = room.log.entries().len() as u64;
        let mine = entry.header().device == self.device.device();
        let accepted = match room.insert(entry, &secrets) {
            Ok(accepted) => accepted,
            Err(refused) => {
                if mine && refused == loft_log::Refused::Forked {
                    self.old_copy = true;
                    self.put(rows::OLD_COPY, &true);
                }
                return false;
            }
        };
        if accepted.is_empty() {
            return true;
        }
        for (index, entry) in (before..).zip(&accepted) {
            self.out.puts.push((rows::entry(id, index), rows::encode(entry.signed())));
        }
        self.dirty.insert(id);
        if accepted.iter().any(|entry| entry.header().body.kind == Body::CONTROL) {
            // Before anything of this goes to them.
            self.shut_out();
        }
        self.pass_on(id);
        true
    }

    fn secrets(&self) -> Vec<SealSecret> {
        let recovery = self.me.as_ref().and_then(|me| me.recovery).map(SealSecret::from_seed);
        [self.seal.clone()].into_iter().chain(recovery).collect()
    }

    /// Learns from the own room, and writes what other devices still need.
    pub(crate) fn upkeep(&mut self) {
        self.apply_own();
        self.learn_own_list();
        self.introduce_to_new_friends();
        if let Some(me) = self.me.take()
            && let Some(mine) = me.list.open()
        {
            let ids: Vec<_> = self.rooms.keys().copied().collect();
            for id in ids {
                // Each round fixes one thing. The limit only guards against a mistake here.
                for _ in 0..20 {
                    let body = self
                        .rooms
                        .get_mut(&id)
                        .and_then(|r| r.upkeep(&me, &mine, &self.device, &self.name, random()));
                    let Some(body) = body else { break };
                    self.write(id, body);
                }
            }
            self.me = Some(me);
        }
        self.forget_recovery();
        self.share_addresses();
        if self.can_open_links()
            && let Some(link) = self.waiting_link.take()
        {
            self.open_link(&link);
        }
        self.sync_files();
    }

    /// Remembers where the devices of this person and of friends are, and tells these people about
    /// the person's other devices. So they find each other without an attic.
    fn share_addresses(&mut self) {
        let Some(me) = self.me.as_ref().map(|me| me.person) else { return };
        let friends: BTreeSet<_> = self.rooms.values().filter_map(|room| room.with).collect();
        let near: Vec<_> = self
            .peers
            .iter()
            .filter_map(|(device, peer)| Some((*device, peer.key, peer.person?)))
            .filter(|(_, _, person)| *person == me || friends.contains(person))
            .collect();
        let mut changed = false;
        for (device, key, _) in &near {
            changed |= self.hints.insert(*device, *key) != Some(*key);
        }
        if changed {
            self.out.puts.push((rows::HINTS.into(), rows::encode(&self.hints)));
        }
        let mine = self.me.as_ref().and_then(|me| me.list.open());
        for (to, _, person) in near {
            let own = |device: &DeviceId| mine.as_ref().is_some_and(|list| list.contains(*device));
            let tell: Hints = self
                .hints
                .iter()
                .filter(|(device, _)| **device != to && (person == me || own(device)))
                .map(|(device, key)| (*device, *key))
                .collect();
            let Some(peer) = self.peers.get_mut(&to) else { continue };
            if peer.told_attics != self.own_attics {
                peer.told_attics.clone_from(&self.own_attics);
                let attics = self.own_attics.clone();
                self.out.sends.push((to, Wire::ShareAttics { attics }));
            }
            if peer.told == tell {
                continue;
            }
            peer.told = tell.clone();
            let peers = tell
                .into_iter()
                .map(|(device, connection_key)| Peer { device, connection_key })
                .collect();
            self.send(to, Wire::SharePeers { peers });
        }
    }

    /// Another device of this person may have written a newer device list into a room.
    fn learn_own_list(&mut self) {
        let Some(me) = &self.me else { return };
        let Some(mine) = me.list.open() else { return };
        let lists = self.rooms.values().filter_map(|room| room.members.list(me.person));
        let new: Vec<_> =
            lists.filter(|(list, _)| list.adds_to(&mine)).map(|(_, s)| s.clone()).collect();
        for list in new {
            self.learn_list(&list);
        }
    }

    fn learn_list(&mut self, other: &SignedDeviceList) {
        let Some(me) = &mut self.me else { return };
        let list = me.list.join(other);
        if list.open().is_some_and(|list| list.removed.contains(&self.device.device())) {
            self.removed = true;
            return;
        }
        // A list without this device would shut it out.
        if list != me.list && list.open().is_some_and(|list| list.contains(self.device.device())) {
            me.list = list;
            self.save_me();
            self.shut_out();
        }
    }

    /// The person removed this device with the words, on another one. Nothing may stay here.
    pub fn is_removed(&self) -> bool {
        self.removed
    }

    /// For the start after that.
    pub fn say_removed(&mut self) {
        self.problem = Some(
            "You removed this device, so loft erased everything here. You can add it again.".into(),
        );
    }

    fn remove_devices(&mut self, devices: &[[u8; 32]], words: &str) {
        let gone: Vec<_> = devices.iter().copied().map(DeviceId).collect();
        let Some(me) = &mut self.me else { return };
        if gone.is_empty() || gone.contains(&self.device.device()) {
            return;
        }
        let words = Words::parse(words).filter(|w| w.approval_key().person() == me.person);
        let Some(words) = words else {
            self.problem = Some(
                "These are not your 24 words. Please check the spelling and the order.".into(),
            );
            return;
        };
        let Some(list) = me.list.without(&gone, &words.approval_key()) else { return };
        me.list = list;
        self.problem = None;
        self.save_me();
        self.shut_out();
        // The rooms must know it before they get new keys.
        self.upkeep();
        for id in self.rooms.keys().copied().collect::<Vec<_>>() {
            self.renew_key(id);
        }
        // For a device that has only the words.
        for attic in self.connected_attics() {
            self.greet(attic);
        }
    }

    /// Removed devices know the key of this room until there is a new one.
    fn renew_key(&mut self, id: RoomId) {
        let Some(room) = self.rooms.get(&id).filter(|room| room.needs_new_key()) else { return };
        let key = RoomKey::new(random());
        if let Some(body) = room.key_body(&key, self.device.device(), &room.members.seal_keys()) {
            self.write(id, body);
        }
    }

    /// After news about devices: those that are gone become strangers.
    fn shut_out(&mut self) {
        for device in self.peers.keys().copied().collect::<Vec<_>>() {
            self.refuse_if_gone(device);
        }
        let before = self.hints.len();
        let gone: Vec<_> = self.hints.keys().copied().filter(|d| self.is_gone(*d)).collect();
        for device in gone {
            self.hints.remove(&device);
        }
        if self.hints.len() != before {
            self.out.puts.push((rows::HINTS.into(), rows::encode(&self.hints)));
        }
    }

    fn is_gone(&self, device: DeviceId) -> bool {
        let mine = self.me.as_ref().and_then(|me| me.list.open());
        mine.is_some_and(|list| list.removed.contains(&device))
            || self.rooms.values().any(|room| room.members.is_gone(device))
    }

    /// A removed device can still show the list from before. It is told why nobody answers.
    fn refuse_if_gone(&mut self, device: DeviceId) -> bool {
        let Some(peer) = self.peers.get(&device) else { return false };
        let (Some(person), Some(shown)) = (peer.person, &peer.shown) else { return false };
        let mine = self.me.as_ref().filter(|me| me.person == person).map(|me| &me.list);
        let in_rooms = self.rooms.values().filter_map(|room| Some(room.members.list(person)?.1));
        let newer = mine.into_iter().chain(in_rooms).find(|list| list.shuts_out(device, shown));
        let Some(devices) = newer.and_then(SignedDeviceList::root) else { return false };
        self.end_calls_with(device);
        self.files_disconnected(device);
        if let Some(peer) = self.peers.get_mut(&device) {
            peer.person = None;
            peer.shown = None;
            peer.has.clear();
        }
        self.send(device, Wire::Removed { devices });
        true
    }

    fn apply_own(&mut self) {
        let Some(me) = self.me.as_ref().map(|me| me.person) else { return };
        let own = self.rooms.get_mut(&RoomId::own(me)).map(Room::take_own).unwrap_or_default();
        for event in own {
            match event {
                Own::Name(name) => self.name = name,
                Own::Attic(attic) => self.learn_attic(attic),
                Own::Conversation { room, with } => {
                    if with != me && !self.rooms.contains_key(&room) {
                        self.rooms.insert(room, Room::new(room, me, Some(with)));
                        self.offer_room(room);
                    }
                }
                Own::DeviceName { device, name, at_ms } => {
                    // Two names of the same moment: the same one wins everywhere.
                    let new = (at_ms, short(&name, 40, 100));
                    let old = self.device_names.entry(device).or_default();
                    if new > *old {
                        *old = new;
                    }
                }
                // The room keeps these itself.
                Own::Note(_) => {}
                Own::Read { room, have } => {
                    if let Some(r) = self.rooms.get_mut(&room)
                        && r.read.merge(&have)
                    {
                        self.dirty.insert(room);
                    }
                }
            }
        }
    }

    /// Drops the recovery secret once this device has its own copy of every key.
    fn forget_recovery(&mut self) {
        let seal = self.seal.public();
        // An attic or another own device must also have confirmed that nothing more is on its way.
        let me = self.me.as_ref().map(|me| me.person);
        let complete = |room: &Room| {
            self.peers.values().any(|peer| {
                (self.attics.known.contains(&peer.key) || (me.is_some() && peer.person == me))
                    && peer.has.get(&room.id()).is_some_and(|has| !room.log.have().lacks(has))
            })
        };
        let done = self.rooms.values().all(|room| room.is_open_for(seal) && complete(room));
        if let Some(me) = &mut self.me
            && me.recovery.is_some()
            && done
        {
            me.recovery = None;
            self.save_me();
        }
    }

    fn learn_attic(&mut self, attic: ConnectionKey) {
        if self.attics.known.contains(&attic) {
            return;
        }
        self.attics.known.push(attic);
        self.save_attics();
        if self.rooms.values().any(|room| room.with.is_none() && room.can_write()) {
            self.tell_own(&Own::Attic(attic));
        }
        // It may be connected already, as a stranger.
        let connected: Vec<_> =
            self.peers.iter().filter(|(_, p)| p.key == attic).map(|(d, _)| *d).collect();
        for device in connected {
            self.greet(device);
        }
    }

    // Peers

    pub fn connected(&mut self, peer: Peer, now_ms: u64) {
        self.now = now_ms;
        let state = PeerState {
            key: peer.connection_key,
            person: None,
            shown: None,
            sent: HashMap::new(),
            has: HashMap::new(),
            mail: HashMap::new(),
            told: Hints::new(),
            told_attics: Vec::new(),
            route: None,
            introduced: false,
            offered: BTreeSet::new(),
            has_files: BTreeSet::new(),
        };
        self.peers.insert(peer.device, state);
        self.greet(peer.device);
        self.add_connected(peer.device, peer.connection_key);
        self.upkeep();
    }

    pub fn disconnected(&mut self, device: DeviceId) {
        self.files_disconnected(device);
        if let Some(person) = self.peers.remove(&device).and_then(|p| p.person) {
            self.dirty.extend(self.rooms_with(person));
        }
    }

    /// The conversation with this person. With oneself those are the notes.
    fn rooms_with(&self, person: PersonId) -> Vec<RoomId> {
        let me = self.me.as_ref().map(|me| me.person);
        self.rooms.values().filter(|r| r.with.or(me) == Some(person)).map(Room::id).collect()
    }

    /// How each connected device is reached now.
    pub fn routes(&mut self, mut routes: HashMap<DeviceId, loft_net::Route>) {
        for (device, peer) in &mut self.peers {
            let route = routes.remove(device).map(|route| match route {
                loft_net::Route::Direct => Route::Direct,
                loft_net::Route::Relay => Route::Relay,
            });
            if std::mem::replace(&mut peer.route, route) != route {
                let me = self.me.as_ref().map(|me| me.person);
                let shown = self
                    .rooms
                    .values()
                    .filter(|r| peer.person.is_some() && r.with.or(me) == peer.person);
                self.dirty.extend(shown.map(Room::id));
            }
        }
    }

    pub(crate) fn is_attic(&self, device: DeviceId) -> bool {
        self.peers.get(&device).is_some_and(|p| self.attics.known.contains(&p.key))
    }

    /// Attics and devices that hold a mailbox which this device reads.
    fn mail_hosts(&self) -> Vec<DeviceId> {
        let asked: BTreeSet<_> =
            self.asked.values().map(|row| ConnectionKey(row.invite.link.at)).collect();
        let host = |peer: &PeerState| {
            self.attics.known.contains(&peer.key)
                || self.visited.contains(&peer.key)
                || asked.contains(&peer.key)
                || self.helper == Some(peer.key)
        };
        self.peers.iter().filter(|(_, peer)| host(peer)).map(|(device, _)| *device).collect()
    }

    fn connected_attics(&self) -> Vec<DeviceId> {
        self.peers.keys().copied().filter(|device| self.is_attic(*device)).collect()
    }

    pub(crate) fn send(&mut self, to: DeviceId, message: Wire) {
        self.out.sends.push((to, message));
    }

    fn greet_all(&mut self) {
        for device in self.peers.keys().copied().collect::<Vec<_>>() {
            self.greet(device);
        }
    }

    fn greet(&mut self, device: DeviceId) {
        self.introduce(device);
        if self.is_attic(device) {
            self.claim();
            if let Some(push) = self.push.clone() {
                self.send(device, Wire::PushSubscription(Some(push)));
            }
            if let Some(me) = &self.me {
                let address = MailboxAddress(me.list_box.address());
                self.read_mail(device, address);
            }
        }
        self.poll();
        self.send_have(device);
    }

    /// Shows the person's devices to friends, to the person's other devices and to attics. Anyone
    /// else who found the address of this device learns nothing: not who holds an invite, and not
    /// who saw the code for a new device.
    fn introduce(&mut self, device: DeviceId) -> bool {
        let known = self.peers.get(&device).is_some_and(|peer| {
            self.attics.known.contains(&peer.key) || self.hints.values().any(|key| *key == peer.key)
        });
        if !known && !self.is_near(device) {
            return false;
        }
        let (Some(me), Some(peer)) = (&self.me, self.peers.get_mut(&device)) else { return false };
        peer.introduced = true;
        let devices = me.list.for_device(self.device.device());
        self.send(device, Wire::Introduce { devices });
        true
    }

    /// Someone who connected as a stranger can turn out to be a friend.
    fn introduce_to_new_friends(&mut self) {
        let strangers: Vec<_> =
            self.peers.iter().filter(|(_, peer)| !peer.introduced).map(|(d, _)| *d).collect();
        for device in strangers {
            if self.introduce(device) {
                self.send_have(device);
            }
        }
    }

    fn claim(&mut self) {
        for link in self.attics.claims.clone() {
            let attic = self.peers.iter().find(|(_, p)| p.key.0 == link.attic).map(|(d, _)| *d);
            if let Some(attic) = attic
                && self.me.is_some()
            {
                self.send(attic, Wire::Claim { secret: ClaimSecret(link.secret) });
            }
        }
    }

    /// May this peer know about this room?
    pub(crate) fn shares(&self, device: DeviceId, room: &Room) -> bool {
        let Some(me) = self.me.as_ref().map(|me| me.person) else { return false };
        self.is_attic(device)
            || match self.peers.get(&device).and_then(|p| p.person) {
                Some(person) if person == me => true,
                Some(person) => room.with == Some(person),
                None => false,
            }
    }

    fn send_have(&mut self, device: DeviceId) {
        let rooms: Vec<_> = self
            .rooms
            .values()
            .filter(|r| self.shares(device, r))
            .map(|r| (r.id(), r.log.have()))
            .collect();
        if !rooms.is_empty() {
            self.send(device, Wire::Have { rooms });
        }
    }

    /// Tells everyone who shares this room what is here. That also asks for what is missing.
    fn offer_room(&mut self, id: RoomId) {
        let Some(room) = self.rooms.get(&id) else { return };
        let have = room.log.have();
        let to: Vec<_> =
            self.peers.keys().copied().filter(|device| self.shares(*device, room)).collect();
        for device in to {
            self.send(device, Wire::Have { rooms: vec![(id, have.clone())] });
        }
    }

    /// Sends new entries to everyone who asked for this room.
    fn pass_on(&mut self, id: RoomId) {
        for device in self.peers.keys().copied().collect::<Vec<_>>() {
            self.send_missing(device, id);
        }
    }

    fn send_missing(&mut self, device: DeviceId, id: RoomId) {
        let Some(room) = self.rooms.get(&id) else { return };
        if !self.shares(device, room) {
            return;
        }
        let Some(peer) = self.peers.get_mut(&device) else { return };
        let (Some(has), Some(sent)) = (peer.has.get(&id), peer.sent.get_mut(&id)) else { return };
        let entries = room.log.next_for(has, sent, WINDOW);
        self.out.sends.extend(Wire::entries(id, entries).map(|m| (device, m)));
    }

    /// Shows the entry that stands here to someone with another one for the same place. So a
    /// device that runs on an old copy of its data learns it.
    fn show_fork(&mut self, to: DeviceId, id: RoomId, device: DeviceId, seq: u64) {
        let Some(room) = self.rooms.get(&id).filter(|_| device == to) else { return };
        if let Some(entry) = room.log.proof_of_fork(device, seq) {
            let entries = vec![entry.signed().clone()];
            self.send(to, Wire::Entries { room: id, entries });
        }
    }

    pub fn message(&mut self, from: DeviceId, message: Wire, now_ms: u64) {
        self.now = now_ms;
        match message {
            Wire::Introduce { devices } => self.introduced(from, &devices),
            Wire::Have { rooms } => {
                for (id, have) in rooms {
                    self.peer_has(from, id, have);
                }
            }
            Wire::Entries { room: id, entries } => {
                if self.rooms.get(&id).is_none_or(|room| !self.shares(from, room)) {
                    return;
                }
                for entry in entries.into_iter().filter_map(|e| e.open()) {
                    let (device, seq) = (entry.header().device, entry.header().seq);
                    // The sender has it, so it must not come back to them.
                    if let Some(sent) = self.peers.get_mut(&from).and_then(|p| p.sent.get_mut(&id))
                    {
                        sent.add_next(device, seq);
                    }
                    if !self.insert(id, entry) {
                        self.show_fork(from, id, device, seq);
                    }
                }
                let have = self.rooms.get(&id).map(|room| room.log.have()).unwrap_or_default();
                self.upkeep();
                self.send(from, Wire::Have { rooms: vec![(id, have)] });
            }
            Wire::Receipts { room, stored } => {
                if self.is_attic(from) {
                    self.mark(room, |marks| marks.delivered.merge(&stored));
                }
            }
            Wire::MailboxBlobs { address, from: start, blobs } => {
                self.mail(from, address, start, blobs)
            }
            Wire::MailboxAppended { address, stored } => {
                if stored {
                    self.read_mail(from, address);
                } else {
                    self.invite_is_gone(address);
                }
            }
            Wire::Claimed { accepted } => {
                let key = self.peers.get(&from).map(|p| p.key.0);
                let before = self.attics.claims.len();
                self.attics.claims.retain(|link| Some(link.attic) != key);
                if self.attics.claims.len() != before {
                    self.save_attics();
                    if accepted {
                        self.own_attics.extend(key.map(ConnectionKey));
                        self.put(rows::OWN_ATTICS, &self.own_attics.clone());
                    } else {
                        self.problem = Some("This attic already belongs to someone.".into());
                    }
                    self.send_have(from);
                }
            }
            Wire::SharePeers { peers } => self.learn_hints(from, &peers),
            Wire::ShareAttics { attics } => {
                // It keeps the rooms that this person shares with the friend.
                if self.is_near(from) {
                    for attic in attics.into_iter().take(MAX_ATTICS) {
                        self.learn_attic(attic);
                    }
                }
            }
            Wire::MailboxAppend { address, blob } => {
                let stored = self.take_blob(address, blob);
                self.send(from, Wire::MailboxAppended { address, stored });
            }
            Wire::MailboxRead { address, from: start } => self.show_mailbox(from, address, start),
            Wire::AddDevice(step) => self.add_message(from, &step),
            Wire::Removed { devices } => self.learn_list(&devices),
            Wire::Call { call, signal } => return self.called(from, call, signal),
            message @ (Wire::FileOffer { .. }
            | Wire::FileHave { .. }
            | Wire::FileWant { .. }
            | Wire::FileChunk { .. }
            | Wire::FileMissing { .. }) => {
                // A large file has many of these, and none changes anything but files.
                self.file_message(from, message);
                return self.sync_files();
            }
            // Only an attic answers these.
            Wire::Claim { .. } | Wire::PushSubscription(_) | Wire::FileForget { .. } => {}
        }
        self.upkeep();
    }

    fn introduced(&mut self, from: DeviceId, signed: &SignedDeviceList) {
        let Some(list) = signed.open().filter(|list| list.contains(from)) else { return };
        // Also for a stranger, and also before this device has a person: the two may meet, or
        // turn out to belong together, while they are connected.
        if let Some(peer) = self.peers.get_mut(&from) {
            peer.person = Some(list.person);
            peer.shown = Some(signed.clone());
        }
        let Some(me) = &self.me else { return };
        if list.person == me.person {
            self.learn_list(signed);
        }
        if self.refuse_if_gone(from) {
            return;
        }
        self.dirty.extend(self.rooms_with(list.person));
        self.send_have(from);
    }

    fn peer_has(&mut self, from: DeviceId, id: RoomId, have: Have) {
        let Some(room) = self.rooms.get(&id) else { return };
        if !self.shares(from, room) {
            return;
        }
        let with = room.with.or(self.me.as_ref().map(|me| me.person));
        if self.is_attic(from) {
            self.mark(id, |marks| marks.in_attic.merge(&have));
        } else if with.is_some() && self.peers.get(&from).and_then(|p| p.person) == with {
            self.mark(id, |marks| marks.delivered.merge(&have));
        }
        let Some(peer) = self.peers.get_mut(&from) else { return };
        // What was already sent on this connection is on its way and is not sent twice.
        peer.sent.entry(id).or_default().merge(&have);
        // The other side may have ignored an earlier `Have`, because it did not know this device
        // yet. Asking again only after news keeps two devices from answering each other forever.
        let before = peer.has.insert(id, have.clone());
        let mine = self.rooms.get(&id).map(|room| room.log.have()).unwrap_or_default();
        self.send_missing(from, id);
        // The first question always gets an answer: without it the other side sends nothing.
        if before.as_ref().is_none_or(|before| *before != have && mine.lacks(&have)) {
            self.send(from, Wire::Have { rooms: vec![(id, mine)] });
        }
        self.offer_files(from, id);
    }

    fn mark(&mut self, id: RoomId, change: impl FnOnce(&mut Marks) -> bool) {
        let Some(room) = self.rooms.get_mut(&id) else { return };
        if change(&mut room.marks) {
            self.out.puts.push((rows::key(rows::MARKS, &id.0), rows::encode(&room.marks)));
            self.dirty.insert(id);
        }
    }

    /// Is this a device of the same person or of a friend?
    fn is_near(&self, device: DeviceId) -> bool {
        let Some(me) = self.me.as_ref().map(|me| me.person) else { return false };
        self.peers.get(&device).and_then(|p| p.person).is_some_and(|person| {
            person == me || self.rooms.values().any(|room| room.with == Some(person))
        })
    }

    /// Connected devices that may learn the network addresses of this one: its own person's and
    /// those of friends, but nobody who is only invited, and no attic.
    pub fn may_be_direct(&self) -> BTreeSet<DeviceId> {
        let near = |device: &DeviceId| self.is_near(*device) && !self.is_attic(*device);
        self.peers.keys().copied().filter(near).collect()
    }

    fn learn_hints(&mut self, from: DeviceId, peers: &[Peer]) {
        let near = self.is_near(from);
        if !near && !self.is_attic(from) {
            return;
        }
        let mine = self.device.device();
        let mut changed = false;
        for peer in peers.iter().filter(|p| p.device != mine) {
            // People can name a device before its entry arrives here. It is only a place to try.
            let known = near && self.hints.len() < MAX_HINTS
                || self.rooms.values().any(|r| r.members.person_of(peer.device).is_some());
            if known
                && !self.is_gone(peer.device)
                && self.hints.insert(peer.device, peer.connection_key) != Some(peer.connection_key)
            {
                changed = true;
            }
        }
        if changed {
            self.out.puts.push((rows::HINTS.into(), rows::encode(&self.hints)));
        }
    }

    // Mailboxes

    /// Call about once a second.
    pub fn tick(&mut self, now_ms: u64) {
        self.now = now_ms;
        if self.adding_since.is_some_and(|since| now_ms.saturating_sub(since) > ADD_LIMIT_MS) {
            let why = if self.mail_hosts().is_empty() {
                "loft could not reach your attic. Please check that it runs, then try again."
            } else {
                "These words do not fit this link. Please check both."
            };
            self.stop_adding(why);
        }
        self.tick_adding();
        self.end_old_invites();
        if now_ms.saturating_sub(self.last_poll) >= POLL_MS {
            self.poll();
        }
        self.upkeep();
    }

    fn end_old_invites(&mut self) {
        let old = |made: u64| self.now.saturating_sub(made) > INVITE_LIFE_MS;
        let invited: Vec<_> = self
            .invited
            .iter()
            .filter(|(_, r)| old(r.invite.made_at_ms))
            .map(|(id, _)| *id)
            .collect();
        let asked: Vec<_> = self
            .asked
            .iter()
            .filter(|(_, r)| old(r.invite.opened_at_ms))
            .map(|(id, _)| *id)
            .collect();
        for id in invited {
            self.invited.remove(&id);
            self.boxes.remove(&id);
            self.out.deletes.push(rows::key(rows::INVITED, &id));
            if self.invite_states.contains_key(&id) {
                self.invite_states
                    .insert(id, InviteState::Ended("This link was not used for 7 days.".into()));
            }
        }
        for id in asked {
            self.asked.remove(&id);
            self.out.deletes.push(rows::key(rows::ASKED, &id));
            self.invite_states
                .insert(id, InviteState::Ended("The invite is older than 7 days.".into()));
        }
    }

    /// Reads every mailbox in which something can be new.
    fn poll(&mut self) {
        self.last_poll = self.now;
        let mut boxes: Vec<_> = self
            .asked
            .values()
            .map(|row| &row.invite.link)
            .map(|link| (Some(ConnectionKey(link.at)), MailboxAddress(link.mailbox().address())))
            .collect();
        if let Some(adding) = &self.adding {
            boxes.push((None, MailboxAddress(Words::new(adding.words).mailbox().address())));
        }
        for device in self.mail_hosts() {
            let key = self.peers.get(&device).map(|p| p.key);
            for (host, address) in &boxes {
                if host.is_none() || *host == key {
                    self.read_mail(device, *address);
                }
            }
        }
    }

    fn read_mail(&mut self, device: DeviceId, address: MailboxAddress) {
        let from = self.peers.get(&device).and_then(|p| p.mail.get(&address)).map_or(0, Vec::len);
        self.send(
            device,
            Wire::MailboxRead { address, from: u32::try_from(from).unwrap_or(u32::MAX) },
        );
    }

    fn mail(&mut self, from: DeviceId, address: MailboxAddress, start: u32, blobs: Vec<Vec<u8>>) {
        if !self.mail_hosts().contains(&from) {
            return;
        }
        let Some(peer) = self.peers.get_mut(&from) else { return };
        let key = peer.key;
        let known = peer.mail.entry(address).or_default();
        if known.len() != start as usize {
            // The answer to an older question.
            return;
        }
        if !blobs.is_empty() && known.len() < MAX_MAIL {
            known.extend(blobs);
            // There may be more than fits into one answer. The next, empty answer ends this.
            self.read_mail(from, address);
            return;
        }
        let blobs = known.clone();
        if let Some(blob) = self.unposted_list(address, &blobs) {
            self.send(from, Wire::MailboxAppend { address, blob });
        }
        if self
            .adding
            .as_ref()
            .is_some_and(|a| Words::new(a.words).mailbox().address() == address.0)
        {
            self.finish_adding(key, &blobs);
        }
        let asked = self.asked.iter().find(|(_, r)| r.invite.link.mailbox().address() == address.0);
        if let Some(id) = asked.map(|(id, _)| *id) {
            self.step_asked(from, address, id, &blobs);
        }
    }

    // The mailboxes on this device

    /// What stands at an address here. `None`: there is no such mailbox.
    fn mailbox(&self, address: MailboxAddress) -> Option<Vec<Vec<u8>>> {
        if let Some(me) = self.me.as_ref().filter(|me| me.list_box.address() == address.0) {
            // Versions of loft before the additions can read only the root.
            let root = me.list.root().filter(|root| *root != me.list);
            let lists = root.iter().chain([&me.list]);
            return Some(lists.filter_map(|l| me.list_box.seal(&rows::encode(l))).collect());
        }
        let (id, row) =
            self.invited.iter().find(|(_, r)| r.invite.link.mailbox().address() == address.0)?;
        let blobs = self.boxes.get(id).into_iter().flatten();
        Some(blobs.chain(&row.finish).cloned().collect())
    }

    fn show_mailbox(&mut self, to: DeviceId, address: MailboxAddress, start: u32) {
        let Some(blobs) = self.mailbox(address) else {
            // Not open any more. Attics answer the same way when they do not take a blob.
            return self.send(to, Wire::MailboxAppended { address, stored: false });
        };
        let mut size = 0;
        let part: Vec<_> = blobs
            .iter()
            .skip(start as usize)
            .take_while(|blob| {
                size += blob.len();
                size <= 512 * 1024
            })
            .cloned()
            .collect();
        self.send(to, Wire::MailboxBlobs { address, from: start, blobs: part });
    }

    fn take_blob(&mut self, address: MailboxAddress, blob: Vec<u8>) -> bool {
        let open = self.invited.iter().find(|(_, row)| {
            row.finish.is_none() && row.invite.link.mailbox().address() == address.0
        });
        let Some(id) = open.map(|(id, _)| *id) else { return false };
        let blobs = self.boxes.entry(id).or_default();
        if !blobs.contains(&blob) {
            if blob.len() > MAX_BLOB || blobs.len() >= MAX_BLOBS {
                return false;
            }
            blobs.push(blob);
        }
        let blobs = blobs.clone();
        self.step_invited(id, &blobs);
        true
    }

    /// The person's list, if the attic does not have the newest one.
    fn unposted_list(&self, address: MailboxAddress, blobs: &[Vec<u8>]) -> Option<Vec<u8>> {
        let me = self.me.as_ref().filter(|me| me.list_box.address() == address.0)?;
        let news = newest_list(&me.list_box, blobs, me.person)
            .is_none_or(|there| there.join(&me.list) != there);
        news.then(|| me.list_box.seal(&rows::encode(&me.list)))?
    }

    fn step_invited(&mut self, id: [u8; 32], blobs: &[Vec<u8>]) {
        let Some(row) = self.invited.get_mut(&id) else { return };
        let before = rows::encode(row);
        let progress = row.invite.step(blobs);
        let after = rows::encode(row);
        // These are asked for every few seconds. A phone must not write each time.
        if before != after {
            self.out.puts.push((rows::key(rows::INVITED, &id), after));
        }
        let post = match progress {
            Progress::Waiting { post } => post,
            Progress::Compare { other, words, post } => {
                self.invite_states.insert(id, InviteState::Compare { name: other.name, words });
                post
            }
            Progress::Broken | Progress::Declined | Progress::Accepted { .. } => {
                self.invite_states.insert(
                    id,
                    InviteState::Ended(
                        "Something was wrong with the answer. Please make a new link.".into(),
                    ),
                );
                self.finish_invite(id, None);
                None
            }
        };
        if let Some(blob) = post {
            self.boxes.entry(id).or_default().push(blob);
        }
    }

    /// The inviter's device does not know this invite any more.
    fn invite_is_gone(&mut self, address: MailboxAddress) {
        let asked = self.asked.iter().find(|(_, r)| r.invite.link.mailbox().address() == address.0);
        let Some(id) = asked.map(|(id, _)| *id) else { return };
        self.asked.remove(&id);
        self.out.deletes.push(rows::key(rows::ASKED, &id));
        let why = "This link does not work any more. Please ask for a new one.";
        self.invite_states.insert(id, InviteState::Ended(why.into()));
    }

    fn step_asked(
        &mut self,
        host: DeviceId,

        address: MailboxAddress,
        id: [u8; 32],
        blobs: &[Vec<u8>],
    ) {
        let Some(row) = self.asked.get_mut(&id) else { return };
        let link = row.invite.link.clone();
        let before = rows::encode(row);
        let progress = row.invite.step(blobs);
        let after = rows::encode(row);
        // These are asked for every few seconds. A phone must not write each time.
        if before != after {
            self.out.puts.push((rows::key(rows::ASKED, &id), after));
        }
        let ended = match progress {
            Progress::Waiting { post } | Progress::Compare { post, .. } if post.is_some() => {
                if let Some(blob) = post {
                    self.send(host, Wire::MailboxAppend { address, blob });
                }
                return;
            }
            Progress::Waiting { .. } => return,
            Progress::Compare { other, words, .. } => {
                self.invite_states
                    .insert(id, InviteState::Asked { name: Some(other.name), words: Some(words) });
                return;
            }
            Progress::Accepted { inviter, room } => {
                if let Some(list) = inviter.devices.open() {
                    // Which of the devices it is shows only when it is connected. Until then the
                    // address stands under its own number.
                    self.hints.insert(DeviceId(link.at), ConnectionKey(link.at));
                    self.out.puts.push((rows::HINTS.into(), rows::encode(&self.hints)));
                    self.tell_own(&Own::Conversation { room, with: list.person });
                    self.learn_card_name(list.person, inviter.name);
                }
                None
            }
            Progress::Declined => Some("The other person ended this invite."),
            Progress::Broken => {
                Some("Something was wrong with this invite. Please ask for a new link.")
            }
        };
        self.asked.remove(&id);
        self.out.deletes.push(rows::key(rows::ASKED, &id));
        // The inviter was only a mailbox until now.
        let inviter: Vec<_> =
            self.peers.iter().filter(|(_, p)| p.key.0 == link.at).map(|(d, _)| *d).collect();
        for device in inviter {
            self.greet(device);
        }
        match ended {
            Some(why) => self.invite_states.insert(id, InviteState::Ended(why.into())),
            None => self.invite_states.remove(&id),
        };
    }

    // Showing

    pub fn snapshot(&mut self) -> Snapshot {
        self.refresh_conversations();
        let stage = match (&self.me, &self.adding) {
            _ if self.old_copy => Stage::OldCopy,
            (Some(Me { words: Some(words), .. }), _) => Stage::SaveWords(Words::new(*words).list()),
            (Some(_), _) => Stage::Ready,
            (None, Some(_)) => Stage::Loading,
            (None, None) => Stage::Welcome,
        };
        let mut conversations: Vec<_> = self.shown.values().filter(|c| !c.notes).cloned().collect();
        let notes = self.shown.values().find(|c| c.notes).cloned();
        conversations.sort_by_key(|c| {
            (std::cmp::Reverse(c.messages.last().map_or(u64::MAX, |m| m.at_ms)), c.id.0)
        });
        let mine = self.device.device();
        let list = self.me.as_ref().map(|me| &me.list);
        let devices = list.and_then(|list| list.open()).map(|l| l.devices).unwrap_or_default();
        let added = |device: DeviceId| {
            let added = list.map(|list| list.added_through(device)).unwrap_or_default();
            added.into_iter().map(|device| device.0).collect()
        };
        Snapshot {
            stage,
            my_name: self.name.clone(),
            conversations,
            notes,
            invites: self
                .invite_states
                .iter()
                .map(|(id, state)| Invite { id: InviteId(*id), state: state.clone() })
                .collect(),
            devices: devices
                .into_iter()
                .map(|d| Device {
                    id: d.device.0,
                    added: added(d.device),
                    label: match self.device_names.get(&d.device) {
                        Some((_, name)) if !name.is_empty() => name.clone(),
                        _ => d.label.clone(),
                    },
                    kind: d.label,
                    this_one: d.device == mine,
                })
                .collect(),
            attic: if self.attics.known.is_empty() {
                Attic::None
            } else if self.connected_attics().is_empty() {
                Attic::Away
            } else {
                Attic::Connected
            },
            owns_attic: !self.own_attics.is_empty(),
            device_link: Link::Device(DeviceLink {
                at: self.keys.connection().public().0,
                attics: self.attics.known.iter().take(9).map(|attic| attic.0).collect(),
            })
            .to_url(&self.config.site),
            adding: self.adds.state(),
            online: !self.peers.is_empty(),
            problem: self.problem.clone(),
        }
    }

    fn refresh_conversations(&mut self) {
        let Some(me) = self.me.as_ref().map(|me| me.person) else { return };
        let this = self.device.device();
        for id in std::mem::take(&mut self.dirty) {
            let Some(room) = self.rooms.get(&id) else { continue };
            let (with, notes) = (room.with.unwrap_or(me), room.with.is_none());
            // Its first entries have not arrived.
            if room.log.entries().is_empty() {
                continue;
            }
            let name = room.chat.name(with).or(self.card_names.get(&with).map(String::as_str));
            let name =
                if notes { "Just you" } else { name.unwrap_or("New conversation") }.to_owned();
            let mut unread = 0;
            let messages = room
                .chat
                .messages()
                .map(|m| {
                    let mine = m.author == me;
                    let place = room.place(m.position.hash);
                    let in_ =
                        |have: &Have| place.is_some_and(|(device, seq)| have.includes(device, seq));
                    unread += usize::from(room.is_unread(m));
                    Message {
                        id: MessageId(m.position.hash.0),
                        author: if mine { self.name.clone() } else { name.clone() },
                        mine,
                        at_ms: m.at_ms,
                        content: self.show_content(id, m),
                        delivery: mine.then(|| {
                            // A note from another device is on that device too.
                            let elsewhere = notes && place.is_some_and(|(d, _)| d != this);
                            if elsewhere || in_(&room.marks.delivered) {
                                Delivery::Delivered
                            } else if in_(&room.marks.in_attic) {
                                Delivery::InAttic
                            } else {
                                Delivery::Waiting
                            }
                        }),
                    }
                })
                .collect();
            let theirs = || self.peers.values().filter(|p| p.person == Some(with));
            let here = !notes && theirs().next().is_some();
            // They may have two devices here. The better way counts.
            let route =
                theirs().filter_map(|p| p.route).min_by_key(|route| *route != Route::Direct);
            if !notes {
                self.out.puts.push((
                    rows::key(rows::PUSH_ROOM, &id.0),
                    rows::encode(&room.push_room(name.clone())),
                ));
            }
            let shown = Conversation {
                id: ConversationId(id.0),
                name,
                notes,
                unread,
                here,
                route: route.filter(|_| here),
                messages: Arc::new(messages),
                pinned: room.chat.pinned().into_iter().map(|hash| MessageId(hash.0)).collect(),
                sending: self.sending(id),
            };
            self.shown.insert(id, Arc::new(shown));
        }
    }
}

/// What the valid lists of `person` in a mailbox say together.
fn newest_list(mailbox: &Mailbox, blobs: &[Vec<u8>], person: PersonId) -> Option<SignedDeviceList> {
    lists(mailbox, blobs, person).reduce(|all, list| all.join(&list))
}

fn lists(
    mailbox: &Mailbox,
    blobs: &[Vec<u8>],
    person: PersonId,
) -> impl Iterator<Item = SignedDeviceList> {
    blobs.iter().filter_map(move |blob| {
        let signed: SignedDeviceList = rows::decode(&mailbox.open(blob)?)?;
        signed.open().is_some_and(|list| list.person == person).then_some(signed)
    })
}

/// Cuts a text to a number of characters and of bytes.
fn short(text: &str, characters: usize, bytes: usize) -> String {
    let mut out = String::new();
    for c in text.chars().take(characters) {
        if out.len() + c.len_utf8() > bytes {
            break;
        }
        out.push(c);
    }
    out
}
