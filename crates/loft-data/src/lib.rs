//! Records and IDs that are stored or sent. No I/O.

mod additions;
mod control;
mod device_list;
mod entry;
mod file;
mod sign;

pub use control::*;
pub use device_list::*;
pub use entry::*;
pub use file::*;
pub use sign::*;

use serde::{Deserialize, Serialize};

/// A person. It stays the same when their keys or devices change.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct PersonId(pub [u8; 32]);

/// One device of a person. A removed device never returns under the same ID.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct DeviceId(pub [u8; 32]);

/// A conversation or a room of a space.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RoomId(pub [u8; 32]);

/// The public X25519 key to which room keys for a device are sealed.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct SealKey(pub [u8; 32]);

/// The hash of a signed record.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RecordHash(pub [u8; 32]);

/// The place of a record in the merged history of a room.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Position {
    /// Logical clock: one more than the highest value the author had seen in the room.
    pub clock: u64,
    pub hash: RecordHash,
}

/// What a person is in a space.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    Founder,
    Admin,
    Member,
}

/// Who may bring new people into a space.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum InvitePolicy {
    /// Members may only suggest people.
    #[default]
    Admins,
    /// Any member may invite and approve people. Only admins remove them.
    Members,
}

/// Short hex, enough to tell IDs apart in a log.
macro_rules! short_debug {
    ($($name:ident),*) => {$(
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                let [a, b, c, d, ..] = self.0;
                write!(f, "{}({a:02x}{b:02x}{c:02x}{d:02x})", stringify!($name))
            }
        }
    )*};
}
short_debug!(PersonId, DeviceId, RoomId, SealKey, RecordHash, FileId);
