//! A person, their recovery words, and how two people meet. No I/O and no randomness of its own.

mod adding;
mod invite;
mod link;
mod mailbox;
mod words;

pub use adding::{
    AddLink, AddMessage, CODE_LIFE_MS, End, Met, Refusal, Scanned, Shown, Shows, Welcome,
};
pub use invite::{Asked, Card, INVITE_LIFE_MS, Invited, Progress};
pub use link::{AtticLink, DeviceLink, InviteLink, Link};
pub use mailbox::Mailbox;
pub use words::{Words, add_device, first_list};
