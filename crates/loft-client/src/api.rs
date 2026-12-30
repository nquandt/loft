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
    /// What the person writes to themselves. Only their own devices can read it.
    pub notes: Option<Arc<Conversation>>,
    pub invites: Vec<Invite>,
    pub devices: Vec<Device>,
    pub attic: Attic,
    /// This device made its person the owner of an attic. Without an owner an attic keeps no
    /// conversations.
    pub owns_attic: bool,
    /// Where a new device that has the 24 words finds this one.
    pub device_link: String,
    /// Adding a device with a code, on both devices.
    pub adding: AddState,
    pub online: bool,
    /// The last problem worth telling the person, in plain words.
    pub problem: Option<String>,
}

impl Snapshot {
    /// Also finds the notes.
    pub fn conversation(&self, id: ConversationId) -> Option<&Arc<Conversation>> {
        self.conversations.iter().chain(&self.notes).find(|c| c.id == id)
    }

    /// Everything that the person can open, with the newest activity first. Notes without anything
    /// in them stand at the end.
    pub fn all_conversations(&self) -> Vec<&Arc<Conversation>> {
        let last = |c: &Arc<Conversation>| c.messages.last().map(|m| m.at_ms);
        let mut all: Vec<_> = self.conversations.iter().collect();
        if let Some(notes) = &self.notes {
            let older = |c: &&Arc<Conversation>| last(c).is_some_and(|at| last(notes) > Some(at));
            all.insert(all.iter().position(older).unwrap_or(all.len()), notes);
        }
        all
    }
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

/// One device lets another one in. On the new device the stage is `Welcome` meanwhile.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum AddState {
    #[default]
    None,
    /// The other device scans or opens this link. A new one replaces it before it is too old.
    Code(String),
    /// This device took a link and tries to reach the other one.
    Waiting,
    /// Both devices show these words. `new_device` is the name of the new one, on the device that
    /// is in already: there the person says yes or no. `sure`: nothing more to do here, the answer
    /// comes from the other device.
    Compare { words: [String; 3], new_device: Option<String>, sure: bool },
    /// The other device is in.
    Added,
    /// It did not work. The text says why.
    Ended(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Conversation {
    pub id: ConversationId,
    pub name: String,
    /// With nobody else: the person's notes.
    pub notes: bool,
    pub unread: usize,
    /// One of the other person's devices is connected now.
    pub here: bool,
    /// How this device reaches the other person, while they are here.
    pub route: Option<Route>,
    /// Oldest first.
    pub messages: Arc<Vec<Message>>,
    /// The newest pin first. Each is one of `messages`.
    pub pinned: Vec<MessageId>,
    /// Files that are being prepared. Each becomes a message when it is ready.
    pub sending: Vec<Sending>,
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
    File(Arc<File>),
    Deleted,
    /// Still sealed, because its key has not arrived.
    Locked,
    /// Written by a newer version of loft.
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct File {
    /// Safe to show and to save under.
    pub name: String,
    /// The media type that the sender claims. Only good for a label.
    pub kind: String,
    pub size: u64,
    pub picture: Option<Picture>,
    pub state: FileState,
    /// Only for files that I sent and that the other person does not have.
    pub out: Option<FileOut>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// A small JPEG from the sender. It can be empty or broken.
    pub preview: Arc<[u8]>,
}

/// Where the bytes of a file are, seen from this device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileState {
    Here,
    /// It comes when the person asks for it.
    Offered,
    /// On its way, in percent.
    Getting(u8),
    /// Until a device that has it is connected.
    Waiting,
    /// It is too large for a relay, so it waits for a direct connection.
    NeedsDirect,
    /// This device is full. Asking again is the way on.
    NoSpace,
    /// The device that sent it does not have it any more.
    Gone,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileOut {
    /// The other person is fetching it, in percent.
    Going(u8),
    WhenBothHere,
    NeedsDirect,
}

/// A file that is being read and sealed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sending {
    pub id: SendingId,
    pub name: String,
    pub percent: u8,
}

/// The interface picks it, a new one for each file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SendingId(pub u64);

/// A file that the person chose.
#[derive(Clone, Debug, PartialEq)]
pub struct NewFile {
    pub id: SendingId,
    pub name: String,
    pub kind: String,
    pub size: u64,
    pub picture: Option<Picture>,
    /// Its bytes in order. It ends too early if they cannot be read.
    pub bytes: Bytes,
}

/// The receiving end of a stream of bytes. Whoever takes it first gets it. A full channel makes
/// the sender wait, so a large file is never in memory as a whole.
#[derive(Clone)]
pub struct Bytes(Arc<Mutex<Option<mpsc::Receiver<Vec<u8>>>>>);

impl Bytes {
    /// The sender puts in parts of a size that it likes.
    pub fn channel() -> (mpsc::Sender<Vec<u8>>, Self) {
        let (send, receive) = mpsc::channel(2);
        (send, Self(Arc::new(Mutex::new(Some(receive)))))
    }

    pub fn take(&self) -> Option<mpsc::Receiver<Vec<u8>>> {
        self.0.lock().ok()?.take()
    }
}

impl PartialEq for Bytes {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl std::fmt::Debug for Bytes {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Bytes")
    }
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
    /// What the person calls it, or `kind` as long as they did not say.
    pub label: String,
    /// What it is, such as "iPhone". It never changes.
    pub kind: String,
    pub this_one: bool,
    /// The devices that came in through this one.
    pub added: Vec<[u8; 32]>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Attic {
    #[default]
    None,
    Connected,
    Away,
}

#[derive(Clone)]
pub enum Command {
    CreatePerson {
        name: String,
        device_label: String,
    },
    /// Shows a code for adding a device: this one if it has no person yet, else another one.
    ShowAddCode {
        device_label: String,
    },
    /// A code from the other device. `sure`: the person scanned or pasted it here, and did not just
    /// open a link that someone sent.
    UseAddLink {
        link: String,
        device_label: String,
        sure: bool,
    },
    /// Whether both devices show the same words.
    AnswerAdding(bool),
    /// The person left the page with the code.
    StopAddCode,
    /// Adds this device with the 24 words. `attic_link` is any link that leads to an attic or another device.
    AddThisDevice {
        words: String,
        attic_link: Option<String>,
        device_label: String,
    },
    WordsSaved,
    /// Shuts these devices out for good. Only the 24 words can do that, so that a stolen device
    /// cannot throw out the others.
    RemoveDevices {
        devices: Vec<[u8; 32]>,
        words: String,
    },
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
    /// Each file becomes a message of its own.
    SendFiles {
        conversation: ConversationId,
        files: Vec<NewFile>,
    },
    /// Only before its message is written.
    CancelSending(SendingId),
    /// Fetches the file of a message, now or when someone who has it is there.
    GetFile {
        conversation: ConversationId,
        message: MessageId,
    },
    /// Stops fetching it, and removes the part that is here.
    StopFile {
        conversation: ConversationId,
        message: MessageId,
    },
    /// `Handle::read_file` makes it.
    ReadFile {
        conversation: ConversationId,
        message: MessageId,
        to: mpsc::Sender<Vec<u8>>,
    },
    /// Deletes my message for everyone.
    Delete {
        conversation: ConversationId,
        message: MessageId,
    },
    /// Pins a message for everyone in the conversation, or takes the pin off.
    Pin {
        conversation: ConversationId,
        message: MessageId,
        on: bool,
    },
    /// Gives one of the person's devices a name, on all of them. Without a name it is its kind again.
    NameDevice {
        device: [u8; 32],
        name: String,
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

    /// The bytes of a file that is `Here`. Fewer than its size mean that they could not be read.
    pub fn read_file(
        &self,
        conversation: ConversationId,
        message: MessageId,
    ) -> mpsc::Receiver<Vec<u8>> {
        let (to, bytes) = mpsc::channel(2);
        self.send(Command::ReadFile { conversation, message, to });
        bytes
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
