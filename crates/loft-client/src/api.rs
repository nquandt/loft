use std::sync::{Arc, Mutex};

use loft_net::{CallId, CallSignal};

use tokio::sync::{mpsc, watch};

/// Everything the interface shows. A new one replaces the old one after each change.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    pub stage: Stage,
    pub my_name: String,
    /// Newest activity first.
    pub conversations: Vec<Arc<Conversation>>,
    pub invites: Vec<Invite>,
    pub devices: Vec<Device>,
    pub attic: Attic,
    /// This device made its person the owner of an attic. Without an owner an attic keeps no
    /// conversations.
    pub owns_attic: bool,
    /// A new device of this person needs it, next to the words.
    pub device_link: String,
    pub online: bool,
    /// The last problem worth telling the person, in plain words.
    pub problem: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Stage {
    #[default]
    Loading,
    /// No person on this device yet.
    Welcome,
    /// The person must save these words before going on. They are shown only now.
    SaveWords(Vec<String>),
    Ready,
    /// The data here is an old copy, from a backup or another computer, and was written to. The
    /// other devices cannot accept it. `StartOver` is the way out.
    OldCopy,
    /// The web app is already open in another tab.
    OpenElsewhere,
    /// loft cannot start. The text says why.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Conversation {
    pub id: ConversationId,
    pub name: String,
    pub unread: usize,
    /// One of the other person's devices is connected now.
    pub here: bool,
    /// How this device reaches the other person, while they are here.
    pub route: Option<Route>,
    /// Oldest first.
    pub messages: Arc<Vec<Message>>,
}

/// The way of the packets. Both ways are encrypted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Direct,
    Relay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ConversationId(pub [u8; 32]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MessageId(pub [u8; 32]);

#[derive(Clone, Debug, PartialEq)]
pub struct Message {
    pub id: MessageId,
    pub author: String,
    pub mine: bool,
    /// The time the sender claims, in ms since 1970.
    pub at_ms: u64,
    pub content: Content,
    /// Only for my own messages.
    pub delivery: Option<Delivery>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Content {
    Text(String),
    Deleted,
    /// Still sealed, because its key has not arrived.
    Locked,
    /// Written by a newer version of loft.
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Delivery {
    /// Only on this device.
    Waiting,
    /// In the attic, not yet with the other person.
    InAttic,
    /// On at least one device of the other person.
    Delivered,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct InviteId(pub [u8; 32]);

#[derive(Clone, Debug, PartialEq)]
pub struct Invite {
    pub id: InviteId,
    pub state: InviteState,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InviteState {
    /// I made this link. Nobody has opened it.
    Link(String),
    /// I made the link, `name` opened it. I call them and compare the words.
    Compare { name: String, words: [String; 3] },
    /// I opened someone's link and wait for them. `words` appear when both sides are ready.
    Asked { name: Option<String>, words: Option<[String; 3]> },
    /// It ended without a conversation. The text says why.
    Ended(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Device {
    pub id: [u8; 32],
    pub label: String,
    pub this_one: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Attic {
    #[default]
    None,
    Connected,
    Away,
}

#[derive(Clone, PartialEq)]
pub enum Command {
    CreatePerson {
        name: String,
        device_label: String,
    },
    /// Adds this device to an existing person. `attic_link` is needed if the app does not know the attic.
    AddThisDevice {
        words: String,
        attic_link: Option<String>,
        device_label: String,
    },
    WordsSaved,
    /// Makes an invite link. The result appears in `invites`.
    Invite,
    CancelInvite(InviteId),
    /// An invite or attic link, opened or pasted.
    OpenLink(String),
    /// The inviter's answer after comparing the words.
    WordsMatch {
        invite: InviteId,
        matches: bool,
    },
    Send {
        conversation: ConversationId,
        text: String,
    },
    /// Deletes my message for everyone.
    Delete {
        conversation: ConversationId,
        message: MessageId,
    },
    /// The person has seen this conversation up to its end.
    MarkRead(ConversationId),
    /// The browser's push subscription and the private key that its sender must use.
    EnablePush {
        endpoint: String,
        p256dh: Vec<u8>,
        auth: Vec<u8>,
        vapid_private: Vec<u8>,
    },
    /// Removes everything from this device. The person can then add it again with the words.
    StartOver,
    DismissProblem,
    /// Rings the other person of this conversation. What happens next arrives as `CallEvent`.
    Ring {
        conversation: ConversationId,
        call: CallId,
    },
    /// For the other side of a call.
    CallSignal {
        call: CallId,
        signal: CallSignal,
    },
    /// Sound for the other side. It starts with the first 4 bytes of the call's id.
    Voice(Vec<u8>),
    /// The app is visible again or the network changed: connect and sync now.
    Wake,
}

impl std::fmt::Debug for Command {
    /// Commands hold recovery words, links and texts.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Command(hidden)")
    }
}

/// For the part of the program that makes calls.
#[derive(Clone, Debug)]
pub enum CallEvent {
    Rings { conversation: ConversationId, name: String, call: CallId },
    Signal { call: CallId, signal: CallSignal },
    Voice(Vec<u8>),
}

type CallEvents = Arc<Mutex<Option<mpsc::UnboundedReceiver<CallEvent>>>>;

/// Held by the interface.
#[derive(Clone, Debug)]
pub struct Handle {
    calls: CallEvents,
    commands: mpsc::UnboundedSender<Command>,
    snapshots: watch::Receiver<Arc<Snapshot>>,
}

/// Held by whatever does the work: the real client, or a fake one for the interface.
#[derive(Debug)]
pub struct Worker {
    pub calls: mpsc::UnboundedSender<CallEvent>,
    pub commands: mpsc::UnboundedReceiver<Command>,
    pub snapshots: watch::Sender<Arc<Snapshot>>,
}

pub fn channel() -> (Handle, Worker) {
    let (send, commands) = mpsc::unbounded_channel();
    let (snapshots, receive) = watch::channel(Arc::new(Snapshot::default()));
    let (calls, events) = mpsc::unbounded_channel();
    let events = Arc::new(Mutex::new(Some(events)));
    (
        Handle { calls: events, commands: send, snapshots: receive },
        Worker { calls, commands, snapshots },
    )
}

impl Handle {
    /// Does nothing if the client has stopped.
    pub fn send(&self, command: Command) {
        let _ = self.commands.send(command);
    }

    /// Only the first caller gets them.
    pub fn take_calls(&self) -> Option<mpsc::UnboundedReceiver<CallEvent>> {
        self.calls.lock().ok()?.take()
    }

    pub fn snapshot(&self) -> Arc<Snapshot> {
        self.snapshots.borrow().clone()
    }

    /// Waits for a newer snapshot. `None` when the client has stopped.
    pub async fn changed(&mut self) -> Option<Arc<Snapshot>> {
        self.snapshots.changed().await.ok()?;
        Some(self.snapshots.borrow_and_update().clone())
    }
}
