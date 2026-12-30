use serde::{Deserialize, Serialize};

use crate::{Body, PersonId, RoomId, SealKey, SignedDeviceList};

/// A change that the attic must understand. It holds no names and no texts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Control {
    /// The first entry of a room. The room id is made from it, so nobody can start a room with
    /// the same id and other members.
    Create(Create),
    /// A member has a new device list.
    Devices(SignedDeviceList),
    /// A room key, sealed to each device and to each member's recovery key.
    Key { id: KeyId, sealed: Vec<SealedKey> },
    /// A member's list with devices that others of theirs added. A kind of its own: versions of loft
    /// that do not know it keep the entry and go on, but they would refuse such a list in `Devices`
    /// and everything after it.
    Added(SignedDeviceList),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Create {
    pub random: [u8; 32],
    /// One person for their own room, two for a direct conversation.
    pub members: Vec<SignedDeviceList>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct KeyId(pub [u8; 16]);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SealedKey {
    pub to: SealKey,
    pub encapsulated: [u8; 32],
    pub sealed: Vec<u8>,
}

impl RoomId {
    /// The room that a person's own devices share.
    pub fn own(person: PersonId) -> Self {
        Self(blake3::derive_key("loft/1 own room", &person.0))
    }
}

impl Create {
    pub fn room(&self) -> Option<RoomId> {
        let bytes = postcard::to_allocvec(self).ok()?;
        Some(RoomId(blake3::derive_key("loft/1 room", &bytes)))
    }
}

impl Control {
    pub fn to_body(&self) -> Option<Body> {
        Some(Body { kind: Body::CONTROL, data: postcard::to_allocvec(self).ok()? })
    }

    /// `None` also for a control that a newer version of loft added.
    pub fn from_body(body: &Body) -> Option<Self> {
        (body.kind == Body::CONTROL).then(|| postcard::from_bytes(&body.data).ok()).flatten()
    }
}
