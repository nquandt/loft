//! Records and IDs that are stored or sent. No I/O.

/// A person. It stays the same when their keys or devices change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PersonId(pub [u8; 32]);

/// One device of a person. A removed device never returns under the same ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct DeviceId(pub [u8; 32]);

/// The hash of a signed record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
