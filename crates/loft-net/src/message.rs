use std::fmt;

use loft_data::{FileId, RoomId, SignedDeviceList, SignedEntry};
use loft_log::Have;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

use crate::{ConnectionKey, Peer, wire::MAX_FRAME};

/// What two devices say to each other after the Hello.
///
/// On the wire a message is its kind as a number, then its fields. A reader skips kinds that it
/// does not know and ignores bytes after the last field that it knows. So a newer version can
/// add kinds, and can add fields at the end.
#[derive(Clone, Debug)]
pub enum Message {
    /// The devices of the sender's person. It is not checked here.
    Introduce {
        devices: SignedDeviceList,
    },
    /// What the sender has stored. It also confirms delivery.
    Have {
        rooms: Vec<(RoomId, Have)>,
    },
    /// Oldest first. `Message::entries` makes batches of a good size.
    Entries {
        room: RoomId,
        entries: Vec<SignedEntry>,
    },
    /// From the attic: what at least one device of the other members has stored. So "delivered"
    /// works for people who are never online together.
    Receipts {
        room: RoomId,
        stored: Have,
    },
    MailboxAppend {
        address: MailboxAddress,
        blob: Vec<u8>,
    },
    /// The mailbox has limits, so the sender must learn whether the blob is stored.
    MailboxAppended {
        address: MailboxAddress,
        stored: bool,
    },
    /// Asks for the blobs from number `from` on.
    MailboxRead {
        address: MailboxAddress,
        from: u32,
    },
    /// Blobs from number `from` on, as many as fit in one message. None: there are no more.
    MailboxBlobs {
        address: MailboxAddress,
        from: u32,
        blobs: Vec<Vec<u8>>,
    },
    /// Asks to become the owner of the attic.
    Claim {
        secret: ClaimSecret,
    },
    Claimed {
        accepted: bool,
    },
    /// Where to send a Web Push for this device. `None` ends it.
    PushSubscription(Option<PushSubscription>),
    /// Devices that share a room with the receiver. These are hints: only a Hello proves which
    /// device a key belongs to.
    SharePeers {
        peers: Vec<Peer>,
    },
    /// About one voice call. Nobody stores it. An attic has no part in calls.
    Call {
        call: CallId,
        signal: CallSignal,
    },
    /// The attics that the sender's person owns. They keep the rooms of that person.
    ShareAttics {
        attics: Vec<ConnectionKey>,
    },
    /// One step of adding a device, as `loft_people::AddMessage` writes it.
    AddDevice(Vec<u8>),
    /// The receiver is no device of its person any more. This newer list proves it.
    Removed {
        devices: SignedDeviceList,
    },
    /// Files of the sender's person that the receiver may not have, with their sizes. The answer
    /// is `FileHave` for those that it has, and `FileWant` for those that it wants.
    FileOffer {
        room: RoomId,
        files: Vec<(FileId, u64)>,
    },
    /// The sender has these from the first to the last byte.
    FileHave {
        room: RoomId,
        files: Vec<FileId>,
    },
    /// Asks for one chunk. The receiver of a file sets the pace: it asks for a few at a time.
    FileWant {
        room: RoomId,
        file: FileId,
        chunk: u32,
    },
    FileChunk {
        file: FileId,
        chunk: u32,
        data: Vec<u8>,
    },
    /// The answer to a `FileWant` that gets no chunk.
    FileMissing {
        room: RoomId,
        file: FileId,
        why: Missing,
    },
    /// The messages of these files were deleted. It asks an attic to delete the bytes.
    FileForget {
        room: RoomId,
        files: Vec<FileId>,
    },
}

/// Why a chunk does not come.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// It is not there.
    NotHere,
    /// The file is too large for the relay between the two.
    TooLargeForRelay,
}

/// The caller picks it at random.
pub type CallId = [u8; 16];

/// Whoever answers makes the offer, so nobody learns an address before that.
#[derive(Clone, PartialEq, Eq)]
pub enum CallSignal {
    Ring,
    /// SDP of WebRTC. The fingerprint in it is what makes the sound private.
    Offer(String),
    Answer(String),
    /// An ICE candidate as JSON, in the form of the browsers.
    Candidate(String),
    /// Whether the sender's voice is on.
    Mic(bool),
    /// What the sender shows: "none", "camera" or "screen". The picture itself is WebRTC.
    Picture(String),
    /// Measures the way there and back, only while someone looks at the numbers.
    Ping(u32),
    Pong(u32),
    /// The reason, such as "declined".
    End(String),
}

/// Who knows the address may read the mailbox and append to it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct MailboxAddress(pub [u8; 32]);

/// The one-time secret from the claim link of an attic. No `PartialEq`, because a plain
/// comparison leaks the secret through its duration.
#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct ClaimSecret(pub [u8; 32]);

/// What the browser returns from `pushManager.subscribe`, and the key to push with.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PushSubscription {
    pub endpoint: String,
    pub p256dh: Vec<u8>,
    pub auth: Vec<u8>,
    /// Each device makes its own VAPID pair. The attic signs the pushes for it with this half.
    pub vapid_private: Vec<u8>,
}

mod kind {
    pub const HAVE: u16 = 1;
    pub const ENTRIES: u16 = 2;
    pub const INTRODUCE: u16 = 3;
    pub const RECEIPTS: u16 = 4;
    pub const MAILBOX_APPEND: u16 = 10;
    pub const MAILBOX_APPENDED: u16 = 11;
    pub const MAILBOX_READ: u16 = 12;
    pub const MAILBOX_BLOBS: u16 = 13;
    pub const CLAIM: u16 = 14;
    pub const CLAIMED: u16 = 15;
    pub const PUSH_SUBSCRIPTION: u16 = 16;
    pub const SHARE_PEERS: u16 = 20;
    pub const SHARE_ATTICS: u16 = 21;
    pub const CALL_RING: u16 = 30;
    pub const CALL_OFFER: u16 = 31;
    pub const CALL_ANSWER: u16 = 32;
    pub const CALL_CANDIDATE: u16 = 33;
    pub const CALL_MIC: u16 = 34;
    pub const CALL_END: u16 = 35;
    pub const CALL_PICTURE: u16 = 36;
    pub const CALL_PING: u16 = 37;
    pub const CALL_PONG: u16 = 38;
    // 40 to 49 are for `direct::Signal`.
    pub const ADD_DEVICE: u16 = 60;
    pub const REMOVED: u16 = 61;
    pub const FILE_OFFER: u16 = 50;
    pub const FILE_HAVE: u16 = 51;
    pub const FILE_WANT: u16 = 52;
    pub const FILE_CHUNK: u16 = 53;
    pub const FILE_NOT_HERE: u16 = 54;
    pub const FILE_TOO_LARGE: u16 = 55;
    pub const FILE_FORGET: u16 = 56;
}

/// Known kind, but the fields do not decode.
#[derive(Debug)]
pub(crate) struct Malformed;

/// Large enough for the largest entry, small enough that live entries do not wait long.
const BATCH: usize = 512 * 1024;

impl Message {
    /// Splits entries into messages that are not too large, in the same order.
    pub fn entries(
        room: RoomId,
        entries: impl IntoIterator<Item = SignedEntry>,
    ) -> impl Iterator<Item = Message> {
        let mut entries = entries.into_iter().peekable();
        std::iter::from_fn(move || {
            let mut batch = Vec::new();
            let mut size = 0;
            while let Some(next) = entries.peek() {
                size += postcard::experimental::serialized_size(next).unwrap_or(BATCH);
                if size > BATCH && !batch.is_empty() {
                    break;
                }
                batch.extend(entries.next());
            }
            (!batch.is_empty()).then_some(Message::Entries { room, entries: batch })
        })
    }

    /// `None` if the message is larger than 1 MiB.
    pub(crate) fn encode(&self) -> Option<Vec<u8>> {
        fn fields(kind: u16, fields: &impl Serialize) -> Option<Vec<u8>> {
            let bytes = postcard::to_allocvec(&kind).ok()?;
            postcard::to_extend(fields, bytes).ok()
        }
        let bytes = match self {
            Self::Introduce { devices } => fields(kind::INTRODUCE, devices),
            Self::Have { rooms } => fields(kind::HAVE, rooms),
            Self::Entries { room, entries } => fields(kind::ENTRIES, &(room, entries)),
            Self::Receipts { room, stored } => fields(kind::RECEIPTS, &(room, stored)),
            Self::MailboxAppend { address, blob } => fields(kind::MAILBOX_APPEND, &(address, blob)),
            Self::MailboxAppended { address, stored } => {
                fields(kind::MAILBOX_APPENDED, &(address, stored))
            }
            Self::MailboxRead { address, from } => fields(kind::MAILBOX_READ, &(address, from)),
            Self::MailboxBlobs { address, from, blobs } => {
                fields(kind::MAILBOX_BLOBS, &(address, from, blobs))
            }
            Self::Claim { secret } => fields(kind::CLAIM, secret),
            Self::Claimed { accepted } => fields(kind::CLAIMED, accepted),
            Self::PushSubscription(subscription) => fields(kind::PUSH_SUBSCRIPTION, subscription),
            Self::SharePeers { peers } => fields(kind::SHARE_PEERS, peers),
            Self::ShareAttics { attics } => fields(kind::SHARE_ATTICS, attics),
            Self::AddDevice(step) => fields(kind::ADD_DEVICE, step),
            Self::Removed { devices } => fields(kind::REMOVED, devices),
            Self::FileOffer { room, files } => fields(kind::FILE_OFFER, &(room, files)),
            Self::FileHave { room, files } => fields(kind::FILE_HAVE, &(room, files)),
            Self::FileWant { room, file, chunk } => fields(kind::FILE_WANT, &(room, file, chunk)),
            Self::FileChunk { file, chunk, data } => fields(kind::FILE_CHUNK, &(file, chunk, data)),
            Self::FileMissing { room, file, why } => match why {
                Missing::NotHere => fields(kind::FILE_NOT_HERE, &(room, file)),
                Missing::TooLargeForRelay => fields(kind::FILE_TOO_LARGE, &(room, file)),
            },
            Self::FileForget { room, files } => fields(kind::FILE_FORGET, &(room, files)),
            Self::Call { call, signal } => match signal {
                CallSignal::Ring => fields(kind::CALL_RING, call),
                CallSignal::Offer(sdp) => fields(kind::CALL_OFFER, &(call, sdp)),
                CallSignal::Answer(sdp) => fields(kind::CALL_ANSWER, &(call, sdp)),
                CallSignal::Candidate(json) => fields(kind::CALL_CANDIDATE, &(call, json)),
                CallSignal::Mic(on) => fields(kind::CALL_MIC, &(call, on)),
                CallSignal::Picture(shows) => fields(kind::CALL_PICTURE, &(call, shows)),
                CallSignal::Ping(number) => fields(kind::CALL_PING, &(call, number)),
                CallSignal::Pong(number) => fields(kind::CALL_PONG, &(call, number)),
                CallSignal::End(reason) => fields(kind::CALL_END, &(call, reason)),
            },
        }?;
        (bytes.len() <= MAX_FRAME).then_some(bytes)
    }

    /// `Ok(None)` for an unknown kind.
    pub(crate) fn decode(bytes: &[u8]) -> Result<Option<Self>, Malformed> {
        fn fields<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, Malformed> {
            postcard::from_bytes(bytes).map_err(|_| Malformed)
        }
        fn call<T: DeserializeOwned>(
            bytes: &[u8],
            signal: impl FnOnce(T) -> CallSignal,
        ) -> Result<Message, Malformed> {
            let (call, field) = fields(bytes)?;
            Ok(Message::Call { call, signal: signal(field) })
        }
        let (kind, rest) = postcard::take_from_bytes::<u16>(bytes).map_err(|_| Malformed)?;
        Ok(Some(match kind {
            kind::INTRODUCE => Self::Introduce { devices: fields(rest)? },
            kind::HAVE => Self::Have { rooms: fields(rest)? },
            kind::ENTRIES => {
                let (room, entries) = fields(rest)?;
                Self::Entries { room, entries }
            }
            kind::RECEIPTS => {
                let (room, stored) = fields(rest)?;
                Self::Receipts { room, stored }
            }
            kind::MAILBOX_APPEND => {
                let (address, blob) = fields(rest)?;
                Self::MailboxAppend { address, blob }
            }
            kind::MAILBOX_APPENDED => {
                let (address, stored) = fields(rest)?;
                Self::MailboxAppended { address, stored }
            }
            kind::MAILBOX_READ => {
                let (address, from) = fields(rest)?;
                Self::MailboxRead { address, from }
            }
            kind::MAILBOX_BLOBS => {
                let (address, from, blobs) = fields(rest)?;
                Self::MailboxBlobs { address, from, blobs }
            }
            kind::CLAIM => Self::Claim { secret: fields(rest)? },
            kind::CLAIMED => Self::Claimed { accepted: fields(rest)? },
            kind::PUSH_SUBSCRIPTION => Self::PushSubscription(fields(rest)?),
            kind::SHARE_PEERS => Self::SharePeers { peers: fields(rest)? },
            kind::SHARE_ATTICS => Self::ShareAttics { attics: fields(rest)? },
            kind::ADD_DEVICE => Self::AddDevice(fields(rest)?),
            kind::REMOVED => Self::Removed { devices: fields(rest)? },
            kind::CALL_RING => Self::Call { call: fields(rest)?, signal: CallSignal::Ring },
            kind::CALL_OFFER => call(rest, CallSignal::Offer)?,
            kind::CALL_ANSWER => call(rest, CallSignal::Answer)?,
            kind::CALL_CANDIDATE => call(rest, CallSignal::Candidate)?,
            kind::CALL_MIC => call(rest, CallSignal::Mic)?,
            kind::CALL_PICTURE => call(rest, CallSignal::Picture)?,
            kind::CALL_PING => call(rest, CallSignal::Ping)?,
            kind::CALL_PONG => call(rest, CallSignal::Pong)?,
            kind::CALL_END => call(rest, CallSignal::End)?,
            kind::FILE_OFFER => {
                let (room, files) = fields(rest)?;
                Self::FileOffer { room, files }
            }
            kind::FILE_HAVE => {
                let (room, files) = fields(rest)?;
                Self::FileHave { room, files }
            }
            kind::FILE_WANT => {
                let (room, file, chunk) = fields(rest)?;
                Self::FileWant { room, file, chunk }
            }
            kind::FILE_CHUNK => {
                let (file, chunk, data) = fields(rest)?;
                Self::FileChunk { file, chunk, data }
            }
            kind::FILE_NOT_HERE => {
                let (room, file) = fields(rest)?;
                Self::FileMissing { room, file, why: Missing::NotHere }
            }
            kind::FILE_TOO_LARGE => {
                let (room, file) = fields(rest)?;
                Self::FileMissing { room, file, why: Missing::TooLargeForRelay }
            }
            kind::FILE_FORGET => {
                let (room, files) = fields(rest)?;
                Self::FileForget { room, files }
            }
            _ => return Ok(None),
        }))
    }
}

macro_rules! hidden_debug {
    ($($name:ident),*) => {$(
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(concat!(stringify!($name), "(hidden)"))
            }
        }
    )*};
}
hidden_debug!(MailboxAddress, ClaimSecret, PushSubscription, CallSignal);
