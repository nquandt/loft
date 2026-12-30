//! What is stored, and under which key.

use std::collections::{BTreeMap, BTreeSet};

use loft_data::{DeviceId, KeyId, PersonId, RoomId, SecretKey, SignedDeviceList};
use loft_log::Have;
use loft_net::{ConnectionKey, ConnectionSecret};
use loft_people::{Asked, AtticLink, Invited, Mailbox};
use loft_seal::{RoomKey, SealSecret};
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub const KEYS: &[u8] = b"keys";
pub const ME: &[u8] = b"me";
pub const ADDING: &[u8] = b"adding";
pub const ATTICS: &[u8] = b"attics";
pub const HINTS: &[u8] = b"hints";
pub const CARD_NAMES: &[u8] = b"card names";
pub const PUSH: &[u8] = b"push";
pub const OLD_COPY: &[u8] = b"old copy";
pub const OWNS_ATTIC: &[u8] = b"owns attic";
pub const OWN_ATTICS: &[u8] = b"own attics";
pub const ENTRY: &[u8] = b"e/";
pub const INVITED: &[u8] = b"i/";
pub const ASKED: &[u8] = b"a/";
pub const MARKS: &[u8] = b"m/";
/// One for each file about which there is something to remember.
pub const FILE: &[u8] = b"f/";
pub const PUSH_ROOM: &[u8] = b"w/";

pub fn key(prefix: &[u8], id: &[u8; 32]) -> Vec<u8> {
    [prefix, id].concat()
}

/// Entries keep the order of acceptance.
pub fn entry(room: RoomId, index: u64) -> Vec<u8> {
    [ENTRY, &room.0, &index.to_be_bytes()].concat()
}

pub fn encode(value: &impl Serialize) -> Vec<u8> {
    // Fails only for types that postcard cannot hold, and there are none here.
    postcard::to_allocvec(value).unwrap_or_default()
}

pub fn decode<T: DeserializeOwned>(bytes: &[u8]) -> Option<T> {
    postcard::from_bytes(bytes).ok()
}

/// The secrets of this device. They never leave it.
#[derive(Serialize, Deserialize)]
pub struct Keys {
    device: [u8; 32],
    seal: [u8; 32],
    connection: [u8; 32],
}

impl Keys {
    pub fn new(random: [[u8; 32]; 3]) -> Self {
        let [device, seal, connection] = random;
        Self { device, seal, connection }
    }

    pub fn device(&self) -> SecretKey {
        SecretKey::from_seed(self.device)
    }

    pub fn seal(&self) -> SealSecret {
        SealSecret::from_seed(self.seal)
    }

    pub fn connection(&self) -> ConnectionSecret {
        ConnectionSecret::from_seed(self.connection)
    }
}

#[derive(Serialize, Deserialize)]
pub struct Me {
    pub person: PersonId,
    pub list: SignedDeviceList,
    /// Where the list waits for the person's next device.
    pub list_box: Mailbox,
    /// Kept only until the person has saved the words.
    pub words: Option<[u8; 32]>,
    /// Kept only while a new device fetches the older rooms.
    pub recovery: Option<[u8; 32]>,
}

/// This device is joining a person. Kept so that a restart does not lose the way.
#[derive(Serialize, Deserialize)]
pub struct Adding {
    pub words: [u8; 32],
    pub label: String,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Attics {
    pub known: Vec<ConnectionKey>,
    /// Attics that this person still wants to become the owner of.
    pub claims: Vec<AtticLink>,
}

pub type Hints = BTreeMap<DeviceId, ConnectionKey>;

/// What others have stored. Only for the delivery marks.
#[derive(Default, Serialize, Deserialize)]
pub struct Marks {
    pub in_attic: Have,
    pub delivered: Have,
}

#[derive(Default, Serialize, Deserialize)]
pub struct FileRow {
    pub wish: Wish,
    /// Devices and attics that said that they have the whole file.
    pub holders: BTreeSet<DeviceId>,
    /// Its message is deleted, but an attic still has to hear of it.
    pub deleted: Option<RoomId>,
}

/// What the person said about fetching a file.
#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wish {
    #[default]
    None,
    Get,
    Stop,
}

/// Enough for the service worker to open a push without reading the whole log.
#[derive(Serialize, Deserialize)]
pub struct PushRoom {
    pub name: String,
    pub others: Vec<DeviceId>,
    pub keys: Vec<(KeyId, RoomKey)>,
}

#[derive(Serialize, Deserialize)]
pub struct InvitedRow {
    pub invite: Invited,
    /// The last message, after the person compared the words.
    pub finish: Option<Vec<u8>>,
}

#[derive(Serialize, Deserialize)]
pub struct AskedRow {
    pub invite: Asked,
}
