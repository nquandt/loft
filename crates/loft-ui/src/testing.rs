//! A client that only pretends: for tests, screenshots and the demo. It answers every command, and
//! its friends answer too, so that each screen can be reached by hand. `SCENES` jump straight there.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui::{App, Context, ImageFrame, RenderImage, Task, Window};
use loft_client::{
    AddState, Attic, Bytes, Command, Content, Conversation, ConversationId, Delivery, Device, File,
    FileOut, FileState, Handle, Invite, InviteId, InviteState, Message, MessageId, Picture, Route,
    Sending, SendingId, Snapshot, Stage, channel,
};

use crate::{
    Call, CallPhase, Chosen, Files, Held, Saved,
    app::{Contact, Loft, Place},
    views::start::Way,
};

/// Names for `--demo=` and `?demo=`. Any other name starts at the welcome screen.
pub const SCENES: &[&str] = &[
    "loading",
    "welcome",
    "add-this",
    "add-words",
    "add-same",
    "add-other",
    "words",
    "check",
    "empty",
    "home",
    "talk",
    "states",
    "files",
    "ringing",
    "calling",
    "watching",
    "watching-large",
    "new",
    "before",
    "link",
    "compare",
    "asked",
    "asked-words",
    "ended",
    "attic",
    "attic-on",
    "settings",
    "notes",
    "search",
    "search-empty",
    "search-here",
    "pinned",
    "found",
    "name-device",
    "remove-device",
    "add-device",
    "add-wait",
    "add-compare",
    "add-done",
    "add-ended",
    "offline",
    "problem",
    "elsewhere",
    "oldcopy",
    "failed",
];

const WORDS: &str = "river candle orbit velvet timber gospel lemon anchor puzzle winter copper \
                     meadow signal harbor ticket garden silver planet basket rocket mirror saddle \
                     cousin umbrella";

type Later = (u64, Box<dyn FnOnce(&mut Fake)>);

struct Fake {
    snapshot: Snapshot,
    count: u32,
    meeting: bool,
}

/// Starts a fake client on the app's own executor.
pub fn start(scene: &str, cx: &mut App) -> Handle {
    let (handle, mut worker) = channel();
    let fake = Rc::new(RefCell::new(Fake::new(scene)));
    let publish = Rc::new(worker.snapshots);
    publish.send_replace(Arc::new(fake.borrow().snapshot.clone()));
    cx.spawn(async move |cx| {
        while let Some(command) = worker.commands.recv().await {
            let later = fake.borrow_mut().take(command);
            publish.send_replace(Arc::new(fake.borrow().snapshot.clone()));
            for (ms, event) in later {
                let (fake, publish) = (fake.clone(), publish.clone());
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(Duration::from_millis(ms)).await;
                    event(&mut fake.borrow_mut());
                    publish.send_replace(Arc::new(fake.borrow().snapshot.clone()));
                })
                .detach();
            }
        }
    })
    .detach();
    handle
}

/// Moves the interface to the screen of a scene.
pub fn visit(loft: &mut Loft, scene: &str, window: &mut Window, cx: &mut Context<Loft>) {
    let first_conversation = loft.snapshot.conversations.first().map(|c| c.id);
    let first_invite = loft.snapshot.invites.first().map(|i| i.id);
    let place = match scene {
        "add-this" | "add-same" | "add-other" => return loft.start.jump(Way::Code, false),
        "add-words" => return loft.start.jump(Way::Words, false),
        "check" => return loft.start.jump(Way::New, true),
        "search" => {
            loft.open_finder(false, true, window, cx);
            return write(loft, "the", window, cx);
        }
        "search-empty" => return loft.open_finder(false, true, window, cx),
        "search-here" | "pinned" => {
            if let Some(id) = first_conversation {
                loft.go(Place::Conversation(id), window, cx);
            }
            loft.open_finder(true, scene == "search-here", window, cx);
            if scene == "search-here" {
                write(loft, "again", window, cx);
            }
            return;
        }
        "found" => {
            let long = loft.snapshot.conversations[0].clone();
            loft.go(Place::Conversation(long.id), window, cx);
            if let Some(view) = loft.conversation(long.id, window, cx) {
                view.update(cx, |view, cx| view.jump(long.messages[120].id, cx));
            }
            return;
        }
        "talk" | "states" | "files" => first_conversation.map(Place::Conversation),
        "ringing" | "calling" | "watching" | "watching-large" => {
            let calls = scene == "ringing";
            let they_show = scene.starts_with("watching");
            if they_show {
                crate::set_call_picture(shared_screen(), cx);
            }
            if scene == "watching-large" {
                loft.watching.update(cx, |it, cx| it.resize(true, window, cx));
            }
            crate::set_call(
                first_conversation.map(|conversation| Call {
                    conversation,
                    phase: if calls { CallPhase::Ringing } else { CallPhase::Talking },
                    route: (!calls).then_some(Route::Direct),
                    muted: false,
                    paused: false,
                    they_are_muted: false,
                    they_show,
                    speaker: Some(true),
                    camera: (!calls).then_some(true),
                    screen: None,
                    seconds: 134,
                    numbers: (!calls).then_some(crate::CallNumbers {
                        trip: Some(38.),
                        lost: Some(0.4),
                        delay: Some(92.),
                        picture: they_show.then_some(crate::PictureNumbers {
                            size: (1920, 1080),
                            frames: 60.,
                            rate: 7.4e6,
                            lost: Some(0.),
                            delay: Some(43.),
                        }),
                    }),
                }),
                cx,
            );
            (!calls).then_some(first_conversation).flatten().map(Place::Conversation)
        }
        "link" | "compare" | "asked" | "asked-words" | "ended" => first_invite.map(Place::Invite),
        "new" => Some(Place::New),
        "before" => return loft.contact(Contact::Invite, window, cx),
        "attic" | "attic-on" => Some(Place::Attic),
        "settings" => Some(Place::Settings),
        "add-device" => Some(Place::AddDevice),
        "notes" => loft.snapshot.notes.as_ref().map(|c| Place::Conversation(c.id)),
        "name-device" => Some(Place::NameDevice([2; 32])),
        "remove-device" => Some(Place::Device([2; 32])),
        "add-wait" | "add-compare" | "add-done" | "add-ended" => {
            // Without asking for a code, which would replace the state of the scene.
            loft.place = Place::AddDevice;
            return cx.notify();
        }
        _ => None,
    };
    if let Some(place) = place {
        loft.go(place, window, cx);
    }
}

fn write(loft: &Loft, text: &str, window: &mut Window, cx: &mut Context<Loft>) {
    if let Some(finder) = loft.finder().cloned() {
        finder.update(cx, |finder, cx| finder.write(text, window, cx));
    }
}

fn now() -> u64 {
    jiff::Timestamp::now().as_millisecond().unsigned_abs()
}

impl Fake {
    fn new(scene: &str) -> Self {
        let mut fake = Self {
            snapshot: Snapshot { stage: Stage::Welcome, online: true, ..Snapshot::default() },
            count: 100,
            meeting: false,
        };
        let words = || Stage::SaveWords(WORDS.split_whitespace().map(String::from).collect());
        match scene {
            "loading" => fake.snapshot.stage = Stage::Loading,
            "oldcopy" => fake.snapshot.stage = Stage::OldCopy,
            "elsewhere" => fake.snapshot.stage = Stage::OpenElsewhere,
            "failed" => {
                fake.snapshot.stage = Stage::Failed(
                    "The browser does not let loft store anything. Private windows do that.".into(),
                );
            }
            "words" | "check" => fake.snapshot.stage = words(),
            "empty" | "before" | "attic" => fake.enter("Sam", false),
            _ if !SCENES.contains(&scene)
                || matches!(
                    scene,
                    "welcome" | "add-this" | "add-words" | "add-same" | "add-other"
                ) => {}
            _ => fake.enter("Sam", true),
        }
        let invite = match scene {
            "link" => Some(InviteState::Link(link())),
            "compare" => Some(InviteState::Compare { name: "Kim".into(), words: three() }),
            "asked" => Some(InviteState::Asked { name: None, words: None }),
            "asked-words" => {
                Some(InviteState::Asked { name: Some("Kim".into()), words: Some(three()) })
            }
            "ended" => Some(InviteState::Ended(
                "Nobody opened the link within 7 days. Make a new one if you still need it.".into(),
            )),
            _ => None,
        };
        if let Some(state) = invite {
            fake.invite(state);
        }
        match scene {
            "states" => fake.states(),
            "files" => fake.files(),
            "search-here" | "pinned" => fake.change(0, |c| {
                c.pinned = [7, 2].map(|at| c.messages[at].id).to_vec();
            }),
            "found" => fake.long(),
            "offline" => {
                fake.snapshot.online = false;
                fake.change(0, |c| c.here = false);
                fake.snapshot.attic = Attic::Away;
            }
            "problem" => {
                fake.snapshot.problem =
                    Some("The attic is full. Old messages stay, new ones wait here.".into());
            }
            "home" => {
                fake.snapshot.attic = Attic::None;
                fake.invite(InviteState::Compare { name: "Robin".into(), words: three() });
            }
            _ => {}
        }
        let compare = |new_device: Option<&str>, sure| AddState::Compare {
            words: three(),
            new_device: new_device.map(String::from),
            sure,
        };
        fake.snapshot.adding = match scene {
            "add-this" => AddState::Code(code(true)),
            "add-other" => compare(None, false),
            "add-same" => compare(None, true),
            "add-wait" => AddState::Waiting,
            "add-compare" => compare(Some("Mac, in a browser"), false),
            "add-done" => AddState::Added,
            "add-ended" => AddState::Ended(
                "loft could not reach your other device. Keep loft open there, then try again."
                    .into(),
            ),
            _ => AddState::None,
        };
        fake
    }

    /// This device has no person yet.
    fn is_new(&self) -> bool {
        self.snapshot.stage == Stage::Welcome
    }

    fn compare(&mut self, sure: bool) {
        let new_device = (!self.is_new()).then(|| "Mac, in a browser".into());
        self.snapshot.adding = AddState::Compare { words: three(), new_device, sure };
    }

    fn id(&mut self) -> [u8; 32] {
        self.count += 1;
        let mut id = [0; 32];
        id[..4].copy_from_slice(&self.count.to_le_bytes());
        id
    }

    /// The person exists on this device.
    fn enter(&mut self, name: &str, with_friends: bool) {
        self.snapshot.stage = Stage::Ready;
        self.snapshot.my_name = name.into();
        self.snapshot.devices = vec![Device {
            id: [1; 32],
            label: "This device".into(),
            kind: "This device".into(),
            this_one: true,
            added: vec![],
        }];
        let mut notes = Vec::new();
        if with_friends {
            for (ago, text) in [(200, "Wifi at the cabin: pinecone42"), (190, "Buy new rope")] {
                let content = Content::Text(text.into());
                notes.push(self.message(name, true, ago, content, Some(Delivery::Delivered)));
            }
        }
        self.snapshot.notes = Some(Arc::new(Conversation {
            id: ConversationId([200; 32]),
            name: "Just you".into(),
            notes: true,
            unread: 0,
            here: false,
            route: None,
            messages: Arc::new(notes),
            pinned: Vec::new(),
            sending: Vec::new(),
        }));
        if !with_friends {
            return;
        }
        self.snapshot.devices.push(Device {
            id: [2; 32],
            label: "iPhone".into(),
            kind: "iPhone".into(),
            this_one: false,
            added: vec![[1; 32], [3; 32]],
        });
        self.snapshot.devices.push(Device {
            id: [3; 32],
            label: "iPad".into(),
            kind: "iPad".into(),
            this_one: false,
            added: vec![],
        });
        self.snapshot.attic = Attic::Connected;
        const HOUR: u64 = 60;
        const DAY: u64 = 24 * HOUR;
        use Delivery::*;
        let kim = [
            (3 * DAY, false, "Did you get the recording from Sunday?", None),
            (3 * DAY - 2, true, "Not yet. Where is it?", Some(Delivered)),
            (3 * DAY - 3, false, "Here: https://example.com/tower/sunday. Watch to the end.", None),
            (DAY + 40, true, "Nobody touched the rope. I have proof.", Some(Delivered)),
            (DAY + 38, false, "The proof is you, falling.", None),
            (DAY + 37, false, "Again.", None),
            (DAY + 20, true, "We never speak of this 😄", Some(Delivered)),
            (
                95,
                false,
                "Same time tonight? I can bring the good microphone, and Priya wants to try the new map with us. It takes about two hours.",
                None,
            ),
            (62, true, "Yes. Give me ten minutes after eight.", Some(Delivered)),
            (61, true, "Maybe fifteen.", Some(Delivered)),
        ];
        self.conversation("Kim", true, &kim);
        self.conversation(
            "Alex",
            false,
            &[
                (30 * DAY, false, "New number, same me.", None),
                (26 * HOUR, false, "Can you bring the cable on Thursday?", None),
                (26 * HOUR - 1, false, "The long one.", None),
            ],
        );
        self.conversation(
            "نور",
            false,
            &[
                (9 * DAY, false, "مرحبا! هل وصلت الصورة؟", None),
                (9 * DAY - 5, true, "Yes, 写真 looks great", Some(Delivered)),
            ],
        );
        self.change(1, |c| c.unread = 2);
    }

    /// Every delivery state, and every message that is not text.
    fn states(&mut self) {
        use Delivery::*;
        let mut messages = Vec::new();
        for content in [Content::Deleted, Content::Locked, Content::Unknown] {
            messages.push(self.message("Kim", false, 55, content, None));
        }
        for (ago, text, state) in [
            (50, "On my way.", Delivered),
            (12, "The door code is 4417.", InAttic),
            (1, "Bring a coat, it is cold up there.", Waiting),
        ] {
            messages.push(self.message("Sam", true, ago, Content::Text(text.into()), Some(state)));
        }
        self.change(0, |c| c.messages = Arc::new(messages));
    }

    /// So many messages that most are far from the screen.
    fn long(&mut self) {
        let messages: Vec<_> = (0..300)
            .map(|n| {
                let text = format!("Line-{n}. {}", "It goes on. ".repeat(n as usize % 13));
                self.message("Kim", false, 3000 - n * 7, Content::Text(text), None)
            })
            .collect();
        self.change(0, |c| {
            c.pinned = [2, 120].map(|at| messages[at].id).to_vec();
            c.messages = Arc::new(messages);
        });
    }

    /// Every state that a file can be in.
    fn files(&mut self) {
        use FileState::*;
        let photo = |width, height| Some(Picture { width, height, preview: PNG.to_vec().into() });
        let mut messages = Vec::new();
        let list = [
            (false, "bridge.jpg", "image/jpeg", 2_400_000, photo(4000, 3000), Here, None),
            (false, "Tickets.pdf", "application/pdf", 184_000, None, Offered, None),
            (false, "tower.jpg", "image/jpeg", 6_100_000, photo(3000, 4000), Offered, None),
            (false, "map.zip", "application/zip", 3_400_000, None, Getting(42), None),
            (false, "roof.jpg", "image/jpeg", 1_100_000, photo(4000, 1800), Getting(70), None),
            (false, "band.wav", "audio/wav", 48_000_000, None, NeedsDirect, None),
            (false, "old.txt", "text/plain", 900, None, Gone, None),
            (false, "list.csv", "text/csv", 52_000, None, NoSpace, None),
            (true, "Answers for the long evening.docx", "", 74_000, None, Here, None),
            (
                true,
                "climb.mov",
                "video/quicktime",
                31_000_000,
                photo(1920, 1080),
                Here,
                Some(FileOut::NeedsDirect),
            ),
            (true, "keys.pdf", "application/pdf", 210_000, None, Here, Some(FileOut::WhenBothHere)),
            (true, "me.png", "image/png", 700_000, photo(900, 900), Here, Some(FileOut::Going(64))),
        ];
        for (at, (mine, name, kind, size, picture, state, out)) in list.into_iter().enumerate() {
            let (name, kind) = (name.into(), kind.into());
            let file = File { name, kind, size, picture, state, out };
            let author = if mine { "Sam" } else { "Kim" };
            let content = Content::File(Arc::new(file));
            let delivery = mine.then_some(Delivery::Delivered);
            messages.push(self.message(author, mine, 60 - at as u64, content, delivery));
        }
        self.change(0, |c| {
            c.messages = Arc::new(messages);
            c.sending =
                vec![Sending { id: SendingId(1), name: "long film.mp4".into(), percent: 35 }];
        });
    }

    fn set_file(&mut self, id: ConversationId, message: MessageId, state: FileState) {
        self.change_message(id, message, |m| {
            if let Content::File(file) = &mut m.content {
                Arc::make_mut(file).state = state;
            }
        });
    }

    fn message(
        &mut self,
        author: &str,
        mine: bool,
        minutes_ago: u64,
        content: Content,
        delivery: Option<Delivery>,
    ) -> Message {
        Message {
            id: MessageId(self.id()),
            author: author.into(),
            mine,
            at_ms: now() - minutes_ago * 60_000,
            content,
            delivery,
        }
    }

    fn conversation(
        &mut self,
        name: &str,
        here: bool,
        lines: &[(u64, bool, &str, Option<Delivery>)],
    ) {
        let me = self.snapshot.my_name.clone();
        let messages = lines
            .iter()
            .map(|&(ago, mine, text, delivery)| {
                let author = if mine { &me } else { name };
                self.message(author, mine, ago, Content::Text(text.into()), delivery)
            })
            .collect();
        let id = ConversationId(self.id());
        self.snapshot.conversations.push(Arc::new(Conversation {
            id,
            name: name.into(),
            notes: false,
            unread: 0,
            here,
            route: here.then_some(Route::Direct),
            messages: Arc::new(messages),
            pinned: Vec::new(),
            sending: Vec::new(),
        }));
    }

    fn change(&mut self, at: usize, change: impl FnOnce(&mut Conversation)) {
        if let Some(conversation) = self.snapshot.conversations.get_mut(at) {
            change(Arc::make_mut(conversation));
        }
    }

    fn change_id(&mut self, id: ConversationId, run: impl FnOnce(&mut Conversation)) {
        if let Some(at) = self.snapshot.conversations.iter().position(|c| c.id == id) {
            self.change(at, run);
        } else if let Some(notes) = self.snapshot.notes.as_mut().filter(|c| c.id == id) {
            run(Arc::make_mut(notes));
        }
    }

    fn change_message(
        &mut self,
        id: ConversationId,
        message: MessageId,
        run: impl FnOnce(&mut Message),
    ) {
        self.change_id(id, |c| {
            if let Some(m) = Arc::make_mut(&mut c.messages).iter_mut().find(|m| m.id == message) {
                run(m);
            }
        });
    }

    /// Adds a message and brings its conversation to the top.
    fn add(&mut self, id: ConversationId, message: Message) {
        let new = usize::from(!message.mine);
        self.change_id(id, |c| {
            c.unread += new;
            Arc::make_mut(&mut c.messages).push(message);
        });
        self.snapshot.conversations.sort_by_key(|c| {
            std::cmp::Reverse(c.messages.last().map_or(u64::MAX, |message| message.at_ms))
        });
    }

    fn invite(&mut self, state: InviteState) -> InviteId {
        let id = InviteId(self.id());
        self.snapshot.invites.push(Invite { id, state });
        id
    }

    fn set_invite(&mut self, id: InviteId, state: InviteState) {
        if let Some(invite) = self.snapshot.invites.iter_mut().find(|i| i.id == id) {
            invite.state = state;
        }
    }

    /// Like the real client: the invite goes first, and the conversation comes a little later.
    fn end_invite(&mut self, id: InviteId) {
        let before = self.snapshot.invites.len();
        self.snapshot.invites.retain(|i| i.id != id);
        self.meeting = self.snapshot.invites.len() < before;
    }

    fn meet(&mut self, name: &str) {
        if std::mem::take(&mut self.meeting) {
            self.conversation(name, true, &[]);
            self.snapshot.conversations.rotate_right(1);
        }
    }

    fn take(&mut self, command: Command) -> Vec<Later> {
        match command {
            Command::CreatePerson { name, .. } => {
                self.snapshot.my_name = name;
                self.snapshot.problem = None;
                let words = WORDS.split_whitespace().map(String::from).collect();
                self.snapshot.stage = Stage::SaveWords(words);
            }
            Command::StartOver => {
                self.snapshot = Snapshot { stage: Stage::Welcome, ..Snapshot::default() }
            }
            Command::WordsSaved => {
                let name = self.snapshot.my_name.clone();
                self.enter(&name, false);
            }
            Command::ShowAddCode { .. } => {
                self.snapshot.adding = AddState::Code(code(self.is_new()));
            }
            Command::UseAddLink { link, sure, .. } => {
                if link.contains("#n=") == self.is_new() {
                    self.snapshot.adding = AddState::Ended("Scan it with the other device.".into());
                    return Vec::new();
                }
                self.snapshot.adding = AddState::Waiting;
                return vec![(500, Box::new(move |f| f.compare(sure)))];
            }
            Command::AnswerAdding(true) if self.is_new() => {
                self.compare(true);
                let join = |f: &mut Fake| {
                    f.enter("Sam", true);
                    f.snapshot.adding = AddState::None;
                };
                return vec![(1000, Box::new(join))];
            }
            Command::AnswerAdding(true) => {
                self.snapshot.adding = AddState::Added;
                let device = Device {
                    id: [9; 32],
                    label: "Mac".into(),
                    kind: "Mac".into(),
                    this_one: false,
                    added: vec![],
                };
                self.snapshot.devices.push(device);
            }
            Command::AnswerAdding(false) => {
                self.snapshot.adding = AddState::Ended("You said no, so nothing was added.".into());
            }
            Command::NameDevice { device, name } => {
                for it in self.snapshot.devices.iter_mut().filter(|d| d.id == device) {
                    it.label = if name.is_empty() { it.kind.clone() } else { name.clone() };
                }
            }
            Command::RemoveDevices { devices, words } => {
                if words.split_whitespace().count() == 24 {
                    self.snapshot.devices.retain(|d| !devices.contains(&d.id));
                } else {
                    self.snapshot.problem = Some("These are not your 24 words.".into());
                }
            }
            Command::StopAddCode => self.snapshot.adding = AddState::None,
            Command::AddThisDevice { words, .. } => {
                if words.split_whitespace().count() == 24 {
                    self.snapshot.problem = None;
                    return vec![(600, Box::new(|f| f.enter("Sam", true)))];
                }
                self.snapshot.problem =
                    Some("These are not 24 words. Look for a missing one.".into());
            }
            Command::Invite => {
                let id = self.invite(InviteState::Link(link()));
                return vec![(
                    6000,
                    Box::new(move |f| {
                        f.set_invite(
                            id,
                            InviteState::Compare { name: "Kim".into(), words: three() },
                        );
                    }),
                )];
            }
            Command::OpenLink(link) if link.contains("#a=") => {
                return vec![(500, Box::new(|f| f.snapshot.attic = Attic::Connected))];
            }
            Command::OpenLink(_) => {
                let id = self.invite(InviteState::Asked { name: None, words: None });
                let state = InviteState::Asked { name: Some("Kim".into()), words: Some(three()) };
                return vec![
                    (2000, Box::new(move |f| f.set_invite(id, state))),
                    (8000, Box::new(move |f| f.end_invite(id))),
                    (8100, Box::new(|f| f.meet("Kim"))),
                ];
            }
            Command::CancelInvite(id) => self.snapshot.invites.retain(|i| i.id != id),
            Command::WordsMatch { invite, matches: true } => {
                self.end_invite(invite);
                return vec![(100, Box::new(|f| f.meet("Kim")))];
            }
            Command::WordsMatch { invite, matches: false } => self.set_invite(
                invite,
                InviteState::Ended("The words did not match, so nobody was let in.".into()),
            ),
            Command::Send { conversation: id, text } => return self.send(id, text),
            Command::Delete { conversation, message } => {
                self.change_message(conversation, message, |m| m.content = Content::Deleted);
                self.change_id(conversation, |c| c.pinned.retain(|id| *id != message));
            }
            Command::Pin { conversation, message, on } => self.change_id(conversation, |c| {
                c.pinned.retain(|id| *id != message);
                if on {
                    c.pinned.insert(0, message);
                }
            }),
            Command::SendFiles { conversation, files } => {
                let me = self.snapshot.my_name.clone();
                for new in files {
                    let file = File {
                        name: new.name,
                        kind: new.kind,
                        size: new.size,
                        picture: new.picture,
                        state: FileState::Here,
                        out: Some(FileOut::Going(30)),
                    };
                    let content = Content::File(Arc::new(file));
                    let message = self.message(&me, true, 0, content, Some(Delivery::Waiting));
                    self.add(conversation, message);
                }
            }
            Command::CancelSending(id) => {
                for at in 0..self.snapshot.conversations.len() {
                    self.change(at, |c| c.sending.retain(|sending| sending.id != id));
                }
            }
            Command::GetFile { conversation, message } => {
                self.set_file(conversation, message, FileState::Getting(0));
                return vec![(
                    500,
                    Box::new(move |f| f.set_file(conversation, message, FileState::Here)),
                )];
            }
            Command::StopFile { conversation, message } => {
                self.set_file(conversation, message, FileState::Offered);
            }
            Command::ReadFile { conversation, message, to } => {
                let found = self.snapshot.conversations.iter().find(|c| c.id == conversation);
                let found = found.and_then(|c| c.messages.iter().find(|m| m.id == message));
                if let Some(Content::File(file)) = found.map(|m| &m.content) {
                    // Only its size matters here.
                    let mut bytes = PNG.to_vec();
                    bytes.resize(usize::try_from(file.size).unwrap_or(0), 0);
                    to.try_send(bytes).ok();
                }
            }
            Command::MarkRead(id) => self.change_id(id, |c| c.unread = 0),
            Command::DismissProblem => self.snapshot.problem = None,
            Command::EnablePush { .. }
            | Command::Wake
            | Command::Ring { .. }
            | Command::CallSignal { .. }
            | Command::Voice(_) => {}
        }
        Vec::new()
    }

    fn send(&mut self, id: ConversationId, text: String) -> Vec<Later> {
        let me = self.snapshot.my_name.clone();
        let answer = format!("You said: {text}");
        let message = self.message(&me, true, 0, Content::Text(text), Some(Delivery::Waiting));
        let sent = message.id;
        self.add(id, message);
        if !self.snapshot.online {
            return Vec::new();
        }
        let name_here = self.snapshot.conversations.iter().find(|c| c.id == id);
        let (name, here) = name_here.map_or(("".into(), false), |c| (c.name.clone(), c.here));
        let mut later: Vec<Later> = Vec::new();
        if self.snapshot.attic == Attic::Connected {
            later.push((
                400,
                Box::new(move |f| {
                    f.change_message(id, sent, |m| m.delivery = Some(Delivery::InAttic));
                }),
            ));
        }
        if here {
            later.push((
                900,
                Box::new(move |f| {
                    f.change_message(id, sent, |m| m.delivery = Some(Delivery::Delivered));
                }),
            ));
            later.push((
                2500,
                Box::new(move |f| {
                    let message = f.message(&name, false, 0, Content::Text(answer), None);
                    f.add(id, message);
                }),
            ));
        }
        later
    }
}

/// The start of a picture. `System` draws something for it.
const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x28\0\0\0\x1e";

/// Two files that a person could have chosen.
pub fn chosen() -> Vec<Chosen> {
    let file = |name: &str, kind: &str, size, picture| Chosen {
        name: name.into(),
        kind: kind.into(),
        size,
        picture,
        open: Box::new(|_| Bytes::channel().1),
    };
    let picture = Picture { width: 1200, height: 900, preview: PNG.to_vec().into() };
    vec![
        file("window.jpg", "image/jpeg", 1_900_000, Some(picture)),
        file("Notes from the attic.pdf", "application/pdf", 96_000, None),
    ]
}

/// A system that has pictures of its own, and counts what is saved.
#[derive(Default)]
pub struct System {
    pub picked: Cell<usize>,
    pub saved: Rc<RefCell<Vec<String>>>,
    /// Saving works only at the second tap.
    pub slow: Rc<Cell<bool>>,
}

struct Holds {
    name: String,
    saved: Rc<RefCell<Vec<String>>>,
    slow: Rc<Cell<bool>>,
}

impl Files for System {
    fn pick(&self, _: &mut App) {
        self.picked.set(self.picked.get() + 1);
    }

    fn hold(&self, name: &str, _: &str) -> Rc<dyn Held> {
        let (saved, slow) = (self.saved.clone(), self.slow.clone());
        Rc::new(Holds { name: name.into(), saved, slow })
    }
}

impl Held for Holds {
    fn add(&self, _: Vec<u8>) {}

    /// A sky above a hill.
    fn picture(&self, _: u32, _: &mut App) -> Task<Option<Arc<RenderImage>>> {
        let mut pixels = Vec::new();
        for y in 0..240u32 {
            for x in 0..320u32 {
                let hill = 170 - (x.abs_diff(200) * x.abs_diff(200)) / 260;
                let shade = u8::try_from(y / 2).unwrap_or(0);
                pixels.extend(if y > hill.min(170) {
                    [70, 90 - shade / 3, 40, 255]
                } else {
                    [200, 150 + shade / 2, 90 + shade, 255]
                });
            }
        }
        let frame = ImageFrame::from_bgra(320, 240, pixels, Duration::ZERO).ok();
        Task::ready(frame.map(|frame| Arc::new(RenderImage::from_frames([frame]))))
    }

    fn save(&self, _: &mut App) -> Task<Saved> {
        if self.slow.replace(false) {
            return Task::ready(Saved::TapAgain);
        }
        self.saved.borrow_mut().push(self.name.clone());
        Task::ready(Saved::Done)
    }
}

/// Something like a page of text in a window.
fn shared_screen() -> Option<Arc<RenderImage>> {
    let (width, height) = (960, 540);
    let mut pixels = Vec::with_capacity(width * height * 4);
    for y in 0..height {
        for x in 0..width {
            let line = y > 70 && y % 24 < 9 && x > 60 && x < 300 + (y / 24 * 137) % 560;
            let light = if y < 40 {
                210
            } else if line {
                90
            } else {
                250
            };
            pixels.extend([light, light, light, 255]);
        }
    }
    let frame = ImageFrame::from_bgra(width as u32, height as u32, pixels, Duration::ZERO).ok()?;
    Some(Arc::new(RenderImage::from_frames([frame])))
}

fn link() -> String {
    "https://loft.femur.dev/#i=AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiMkJSYnKCkqKywtLi8w"
        .into()
}

fn code(new: bool) -> String {
    format!("https://loft.femur.dev/#{}={}", if new { 'n' } else { 'o' }, "Kz9x".repeat(21) + "Qw")
}

fn three() -> [String; 3] {
    ["copper", "meadow", "signal"].map(String::from)
}
