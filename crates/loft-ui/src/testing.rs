//! A client that only pretends: for tests, screenshots and the demo. It answers every command, and
//! its friends answer too, so that each screen can be reached by hand. `SCENES` jump straight there.

use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use gpui::{App, Context, Window};
use loft_client::{
    AddState, Attic, Command, Content, Conversation, ConversationId, Delivery, Device, Handle,
    Invite, InviteId, InviteState, Message, MessageId, Route, Snapshot, Stage, channel,
};

use crate::{
    Call, CallPhase,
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
    "ringing",
    "calling",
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
    count: u8,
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
        "talk" | "states" => first_conversation.map(Place::Conversation),
        "ringing" | "calling" => {
            let calls = scene == "ringing";
            crate::set_call(
                first_conversation.map(|conversation| Call {
                    conversation,
                    phase: if calls { CallPhase::Ringing } else { CallPhase::Talking },
                    route: (!calls).then_some(Route::Direct),
                    muted: false,
                    paused: false,
                    they_are_muted: false,
                    speaker: Some(true),
                    seconds: 134,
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
        self.count = self.count.wrapping_add(1);
        [self.count; 32]
    }

    /// The person exists on this device.
    fn enter(&mut self, name: &str, with_friends: bool) {
        self.snapshot.stage = Stage::Ready;
        self.snapshot.my_name = name.into();
        self.snapshot.devices =
            vec![Device { id: [1; 32], label: "This device".into(), this_one: true }];
        if !with_friends {
            return;
        }
        self.snapshot.devices.push(Device { id: [2; 32], label: "iPhone".into(), this_one: false });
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
            unread: 0,
            here,
            route: here.then_some(Route::Direct),
            messages: Arc::new(messages),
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
                let device = Device { id: [9; 32], label: "Mac".into(), this_one: false };
                self.snapshot.devices.push(device);
            }
            Command::AnswerAdding(false) => {
                self.snapshot.adding = AddState::Ended("You said no, so nothing was added.".into());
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
