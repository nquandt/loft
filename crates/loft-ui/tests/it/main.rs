//! Walks through the screens like a person, with the fake client behind them.

use std::{cell::RefCell, rc::Rc, time::Duration};

use gpui::{
    AnyWindowHandle, AppContext as _, Bounds, ClipboardItem, ClipboardKind, Entity, LongPressEvent,
    Modifiers, MouseButton, Pixels, Point, TestAppContext, TouchPhase, VisualTestContext,
    WindowBounds, WindowOptions, px, size,
};
use loft_client::{AddState, Attic, Content, Delivery, Handle, InviteState, Stage};
use loft_ui::{
    Call, CallAction, CallPhase, Host, Loft, Update, UpdateAction, Updates, set_updates, testing,
};

type Opened = Rc<RefCell<Option<(Entity<Loft>, AnyWindowHandle)>>>;

struct Person {
    cx: VisualTestContext,
    loft: Entity<Loft>,
    client: Handle,
}

const WIDE: (f32, f32) = (1040., 720.);
const PHONE: (f32, f32) = (390., 760.);

impl Person {
    fn new(scene: &'static str, (width, height): (f32, f32), cx: &mut TestAppContext) -> Self {
        Self::with(scene, (width, height), Host::default(), cx)
    }

    fn with(
        scene: &'static str,
        (width, height): (f32, f32),
        host: Host,
        cx: &mut TestAppContext,
    ) -> Self {
        let host = Host { touch: width < 500., ..host };
        let bounds = Bounds::new(Point::default(), size(px(width), px(height)));
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            ..Default::default()
        };
        let slot: Opened = Rc::default();
        let client = cx.update(|cx| {
            let client = testing::start(scene, cx);
            let slot = slot.clone();
            loft_ui::open(client.clone(), host, options, cx, move |loft, window, cx| {
                loft.update(cx, |loft, cx| testing::visit(loft, scene, window, cx));
                *slot.borrow_mut() = Some((loft, window.window_handle()));
            });
            client
        });
        cx.run_until_parked();
        let (loft, window) = slot.borrow_mut().take().expect("the window is open");
        let mut person = Self { cx: VisualTestContext::from_window(window, cx), loft, client };
        person.cx.update(|window, _| window.activate_window());
        person.settle();
        person
    }

    /// Lets everything finish, and draws the frames that it asked for.
    fn settle(&mut self) {
        for _ in 0..3 {
            self.cx.run_until_parked_with_frame();
        }
    }

    fn find(&mut self, name: &str) -> Option<Bounds<Pixels>> {
        // Selectors are static; a test may leak a few.
        self.cx.debug_bounds(Box::leak(name.to_string().into_boxed_str()))
    }

    #[track_caller]
    fn sees(&mut self, name: &str) {
        assert!(self.find(name).is_some(), "{name:?} is not on the screen");
    }

    #[track_caller]
    fn sees_no(&mut self, name: &str) {
        assert!(self.find(name).is_none(), "{name:?} is on the screen");
    }

    #[track_caller]
    fn tap(&mut self, name: &str) {
        let Some(bounds) = self.find(name) else { panic!("{name:?} is not on the screen") };
        self.cx.simulate_click(bounds.center(), Modifiers::none());
        self.settle();
    }

    fn write(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.settle();
    }

    fn keys(&mut self, keys: &str) {
        self.cx.simulate_keystrokes(keys);
        self.settle();
    }

    fn wait(&mut self, ms: u64) {
        self.cx.advance_clock(Duration::from_millis(ms));
        self.settle();
    }

    fn open_link(&mut self, link: &str) {
        let loft = self.loft.clone();
        self.cx.update(|window, cx| loft.update(cx, |loft, cx| loft.open_link(link, window, cx)));
        self.settle();
    }

    fn message(&self, conversation: usize, at: usize) -> (Content, Option<Delivery>) {
        let message = self.client.snapshot().conversations[conversation].messages[at].clone();
        (message.content, message.delivery)
    }

    fn start(&mut self) {
        self.tap("name");
        self.write("Sam");
        self.tap("Start");
        self.sees("title Save these 24 words");
        self.tap("I saved them");
        let Stage::SaveWords(words) = self.client.snapshot().stage.clone() else {
            panic!("no words")
        };
        for (i, word) in words.iter().enumerate() {
            if self.find(&format!("word {}", i + 1)).is_some() {
                self.tap(&format!("word {}", i + 1));
                self.write(word);
            }
        }
        self.tap("Done");
        assert_eq!(self.client.snapshot().stage, Stage::Ready);
    }
}

#[gpui::test]
fn a_new_person_invites_a_friend_and_writes(cx: &mut TestAppContext) {
    let mut sam = Person::new("welcome", WIDE, cx);
    sam.start();
    sam.tap("Invite or join");
    sam.tap("Make an invite link");
    // Nothing goes out before the person knows what others can see.
    sam.sees("title Before you start");
    assert!(sam.client.snapshot().invites.is_empty());
    sam.tap("Go on");
    sam.sees("title Send this link to your friend");
    sam.tap("Copy the link");
    let InviteState::Link(link) = sam.client.snapshot().invites[0].state.clone() else {
        panic!("no link")
    };
    let copied = sam.cx.update(|_, cx| cx.read_clipboard(ClipboardKind::Standard));
    assert_eq!(copied.and_then(|item| item.text()), Some(link));

    sam.wait(6000);
    sam.sees("title Call Kim now");
    sam.tap("I called, the words match");
    sam.wait(200);
    // The new conversation opens by itself, ready to type.
    sam.sees("messages");
    sam.write("hello");
    sam.keys("enter");
    assert_eq!(sam.message(0, 0), (Content::Text("hello".into()), Some(Delivery::Waiting)));
    sam.wait(3000);
    assert_eq!(sam.message(0, 0).1, Some(Delivery::Delivered));
    sam.sees("message 1");
    assert_eq!(sam.client.snapshot().conversations[0].unread, 0, "read while it is open");
}

/// A link for adding a device, shown by a new one (`n`) or by one that is in (`o`).
fn add_link(kind: char) -> String {
    format!("https://loft.femur.dev/#{kind}={}", "A".repeat(86))
}

fn adding(person: &Person) -> AddState {
    person.client.snapshot().adding.clone()
}

#[gpui::test]
fn a_new_device_shows_a_code_and_joins(cx: &mut TestAppContext) {
    let mut sam = Person::new("welcome", PHONE, cx);
    sam.tap("I already use loft");
    sam.sees("qr");
    sam.sees_no("Scan a code instead");
    assert!(matches!(adding(&sam), AddState::Code(link) if link.contains("#n=")));

    // This device has a camera. The person scans the code of the other one.
    let scans: Rc<RefCell<u32>> = Rc::default();
    let count = scans.clone();
    sam.cx.update(|_, cx| {
        cx.global_mut::<Host>().scan = Some(Rc::new(move || *count.borrow_mut() += 1));
    });
    sam.settle();
    sam.tap("Scan a code instead");
    assert_eq!(*scans.borrow(), 1);
    let loft = sam.loft.clone();
    let link = add_link('o');
    sam.cx.update(|window, cx| loft.update(cx, |loft, cx| loft.scanned(&link, window, cx)));
    sam.settle();
    sam.sees("title Looking for your other device");
    sam.wait(600);
    // They scanned it themselves, so only the other device asks.
    sam.sees("title Tap Add on your other device");
    sam.sees_no("Yes, the same words");
}

#[gpui::test]
fn an_opened_link_asks_on_the_new_device_too(cx: &mut TestAppContext) {
    let mut sam = Person::new("welcome", WIDE, cx);
    sam.open_link(&add_link('o'));
    sam.wait(600);
    sam.sees("title Are the words the same?");
    sam.tap("Yes, the same words");
    sam.sees("title Tap Add on your other device");
    sam.wait(1100);
    assert_eq!(sam.client.snapshot().stage, Stage::Ready);
    sam.sees("row Kim");
}

#[gpui::test]
fn a_pasted_link_adds_a_device_without_a_further_tap(cx: &mut TestAppContext) {
    let mut kim = Person::new("settings", PHONE, cx);
    kim.tap("Add another device");
    kim.sees("qr");
    let item = ClipboardItem::new_string(format!(" {}\n", add_link('n')));
    kim.cx.update(|_, cx| cx.write_clipboard(ClipboardKind::Standard, item));
    kim.tap("Paste a link");
    kim.wait(600);
    kim.sees("title Add this device?");
    assert_eq!(kim.client.snapshot().devices.len(), 3, "not before the yes");
    kim.tap("Add");
    kim.sees("title Your device is in");
    assert_eq!(kim.client.snapshot().devices.len(), 4);
    kim.tap("Done");
    kim.sees("Add another device");
    assert_eq!(adding(&kim), AddState::None);
}

#[gpui::test]
fn a_new_version_comes_only_after_a_yes(cx: &mut TestAppContext) {
    let done: Rc<RefCell<Vec<UpdateAction>>> = Rc::default();
    let act = done.clone();
    let updates = |state| Updates { state, by_itself: false };
    let host = Host {
        updates: Some(updates(Update::Newest)),
        update: Some(Rc::new(move |action, _| act.borrow_mut().push(action))),
        ..Host::default()
    };
    let mut sam = Person::with("talk", WIDE, host, cx);
    sam.sees_no("Update");
    sam.cx.update(|_, cx| set_updates(updates(Update::Found("9.9.9".into())), cx));
    sam.settle();
    assert!(done.borrow().is_empty(), "loft does nothing by itself");
    sam.tap("Update");
    assert_eq!(done.take(), [UpdateAction::Install]);
    sam.cx.update(|_, cx| set_updates(updates(Update::Getting(40)), cx));
    sam.settle();
    sam.sees_no("Update");
    sam.cx.update(|_, cx| set_updates(updates(Update::Ready("9.9.9".into())), cx));
    sam.settle();
    sam.tap("Update");
    assert!(done.borrow().is_empty(), "a restart that loses a draft needs a clear yes");
    sam.sees("title Sam");
}

#[gpui::test]
fn the_words_remove_a_device_and_what_it_added(cx: &mut TestAppContext) {
    for too in [false, true] {
        let mut kim = Person::new("remove-device", PHONE, cx);
        kim.sees("title Remove “iPhone”?");
        kim.tap("Remove it");
        assert_eq!(kim.client.snapshot().devices.len(), 3, "not without words");
        kim.tap("words");
        kim.write("hello");
        kim.cx.update(|_, cx| {
            cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(String::new()));
        });
        kim.tap("Paste");
        kim.tap("Remove it");
        assert!(kim.client.snapshot().problem.is_some());
        kim.sees("title Remove “iPhone”?");
        if too {
            kim.tap("Remove too");
            kim.sees("Keep it");
        }
        let item = ClipboardItem::new_string("word\n".repeat(24));
        kim.cx.update(|_, cx| cx.write_clipboard(ClipboardKind::Standard, item));
        kim.tap("Paste");
        kim.tap("Remove it");
        kim.sees("Add another device");
        assert_eq!(kim.client.snapshot().devices.len(), if too { 1 } else { 2 });
        assert_eq!(kim.client.snapshot().problem, None);
    }
}

#[gpui::test]
fn a_no_adds_nothing_and_leaving_the_page_ends_the_code(cx: &mut TestAppContext) {
    let mut kim = Person::new("home", WIDE, cx);
    kim.open_link(&add_link('n'));
    kim.wait(600);
    kim.tap("The words are different");
    kim.sees("title That did not work");
    assert_eq!(kim.client.snapshot().devices.len(), 3);
    kim.tap("Show a new code");
    kim.sees("qr");
    kim.tap("Back");
    assert_eq!(adding(&kim), AddState::None);
}

/// The camera of an iPhone opens links in Safari, where loft has no data.
#[gpui::test]
fn safari_sends_people_to_the_app(cx: &mut TestAppContext) {
    let mut sam = Person::new("welcome", PHONE, cx);
    sam.cx.update(|_, cx| cx.global_mut::<Host>().home_screen_first = true);
    sam.open_link(&add_link('n'));
    sam.sees("title Go on in the loft app");
    sam.sees("Copy the link");
    assert_eq!(adding(&sam), AddState::None, "the code is not used up");
    sam.tap("Stay in the browser");
    assert!(matches!(adding(&sam), AddState::Ended(_)), "it needs a device that is in");
}

#[gpui::test]
fn wrong_words_do_not_pass(cx: &mut TestAppContext) {
    let mut sam = Person::new("check", PHONE, cx);
    for place in 1..=24 {
        if sam.find(&format!("word {place}")).is_some() {
            sam.tap(&format!("word {place}"));
            sam.write("wrong");
        }
    }
    sam.tap("Done");
    sam.sees("title Check your words");
    assert!(matches!(sam.client.snapshot().stage, Stage::SaveWords(_)));
}

#[gpui::test]
fn an_opened_invite_waits_for_the_new_person(cx: &mut TestAppContext) {
    let mut sam = Person::new("welcome", PHONE, cx);
    sam.open_link("https://loft.femur.dev/#i=abc");
    sam.start();
    sam.sees("title Before you start");
    sam.tap("Go on");
    sam.sees("title Waiting for your friend");
    sam.wait(2000);
    sam.sees("title Kim will call you");
    sam.sees_no("I called, the words match");
    sam.wait(6200);
    sam.sees("messages");
}

#[gpui::test]
fn an_attic_link_from_outside_asks_first(cx: &mut TestAppContext) {
    let mut sam = Person::new("empty", WIDE, cx);
    sam.open_link("https://loft.femur.dev/#a=abc");
    sam.wait(1000);
    assert_eq!(sam.client.snapshot().attic, Attic::None);
    sam.tap("Connect this attic");
    sam.wait(1000);
    assert_eq!(sam.client.snapshot().attic, Attic::Connected);
}

#[gpui::test]
fn a_pasted_link_must_be_an_invite(cx: &mut TestAppContext) {
    let mut sam = Person::new("new", PHONE, cx);
    let paste = |sam: &mut Person, text: &str| {
        let item = ClipboardItem::new_string(text.into());
        sam.cx.update(|_, cx| cx.write_clipboard(ClipboardKind::Standard, item));
        sam.tap("Paste");
        sam.tap("Open it");
    };
    paste(&mut sam, "https://example.com");
    sam.sees("Open it");
    assert!(sam.client.snapshot().invites.is_empty());
    paste(&mut sam, "https://loft.femur.dev/#i=abc");
    sam.sees("title Waiting for your friend");
}

#[gpui::test]
fn a_phone_shows_one_screen_at_a_time(cx: &mut TestAppContext) {
    let mut sam = Person::new("settings", PHONE, cx);
    sam.sees_no("row Kim");
    sam.tap("Back");
    sam.tap("row Alex");
    sam.sees_no("row Kim");
    assert_eq!(sam.client.snapshot().conversations[1].unread, 0);
    sam.tap("composer");
    sam.write("one");
    sam.keys("enter");
    sam.write("two");
    assert_eq!(sam.client.snapshot().conversations[1].messages.len(), 3, "Enter makes a line");
    sam.tap("Send");
    assert_eq!(sam.message(0, 3).0, Content::Text("one\ntwo".into()));
    sam.tap("Back");
    sam.sees("row Kim");
}

#[gpui::test]
fn calls_and_answers(cx: &mut TestAppContext) {
    let mut kim = Person::new("talk", PHONE, cx);
    kim.sees_no("Call");
    let done: Rc<RefCell<Vec<CallAction>>> = Rc::default();
    let log = done.clone();
    kim.cx.update(|_, cx| {
        cx.global_mut::<Host>().calls =
            Some(Rc::new(move |action, _| log.borrow_mut().push(action)));
    });
    kim.settle();
    kim.tap("Call");
    let Some(CallAction::Start(conversation)) = done.borrow_mut().pop() else { panic!() };
    let show = |kim: &mut Person, phase, muted| {
        let call = Call {
            conversation,
            phase,
            route: None,
            muted,
            paused: false,
            they_are_muted: false,
            they_show: false,
            speaker: Some(true),
            camera: Some(muted),
            screen: Some(!muted),
            seconds: 61,
            numbers: None,
        };
        kim.cx.update(|_, cx| loft_ui::set_call(Some(call), cx));
        kim.settle();
    };
    show(&mut kim, CallPhase::Ringing, false);
    kim.sees_no("Call");
    kim.tap("Answer");
    kim.tap("Decline");
    assert!(!kim.cx.update(|_, cx| kim.loft.read(cx).may_restart(cx)), "an update waits");
    show(&mut kim, CallPhase::Talking, false);
    kim.sees_no("call numbers");
    kim.tap("Mute");
    kim.tap("Turn the camera on");
    kim.tap("Stop sharing the screen");
    show(&mut kim, CallPhase::Talking, true);
    kim.tap("Unmute");
    kim.tap("Turn the camera off");
    kim.tap("Share the screen");
    kim.tap("Use the earpiece");
    // On other screens it is a pill, and that leads back.
    kim.sees_no("to the call");
    let loft = kim.loft.clone();
    kim.cx.update(|window, cx| loft.update(cx, |loft, cx| loft.go_back(window, cx)));
    kim.settle();
    kim.tap("Hang up");
    kim.tap("to the call");
    kim.sees("composer");
    kim.sees_no("to the call");
    use CallAction::*;
    let all = [
        Answer,
        HangUp,
        Mute(true),
        Camera(true),
        Screen(false),
        Mute(false),
        Camera(false),
        Screen(true),
        Speaker(false),
        HangUp,
    ];
    assert_eq!(*done.borrow(), all);
    show(&mut kim, CallPhase::Ended("no answer".into()), false);
    kim.sees_no("Hang up");
    kim.sees("Call");
}

#[gpui::test]
fn what_the_other_person_shows_is_a_card_that_grows(cx: &mut TestAppContext) {
    let mut sam = Person::new("watching", WIDE, cx);
    let card = sam.find("small video").unwrap();
    assert!(card.right() > px(WIDE.0 - 20.) && card.size.width < px(400.), "{card:?}");

    // To the other side. It stays at the edge that is nearer.
    let (from, to) = (card.center(), Point::new(px(300.), px(500.)));
    sam.cx.simulate_mouse_down(from, MouseButton::Left, Modifiers::none());
    sam.settle();
    sam.cx.simulate_mouse_move(to, MouseButton::Left, Modifiers::none());
    sam.settle();
    let held = sam.find("small video").unwrap();
    assert!((held.center().x - to.x).abs() < px(2.), "under the mouse: {held:?}");
    sam.cx.simulate_mouse_up(to, MouseButton::Left, Modifiers::none());
    sam.settle();
    sam.sees_no("large video");
    let left = sam.find("small video").unwrap();
    assert!(left.left() < px(20.) && left.size == card.size, "{left:?}");

    // One can write next to it.
    sam.tap("composer");
    sam.write("I see it");
    sam.tap("Send");
    assert_eq!(
        sam.client.snapshot().conversations[0].messages.last().unwrap().content,
        Content::Text("I see it".into())
    );

    sam.tap("small video");
    assert_eq!(sam.find("large video").unwrap().size.width, px(WIDE.0));
    sam.keys("escape");
    sam.sees_no("large video");
    assert_eq!(sam.find("small video").unwrap(), left);
    sam.tap("small video");
    sam.tap("Make the video small");
    sam.tap("small video");

    let end = |sam: &mut Person, they_show| {
        sam.cx.update(|_, cx| {
            let call = cx.global::<Host>().call.clone();
            loft_ui::set_call(call.map(|call| loft_ui::Call { they_show, ..call }), cx);
        });
        sam.settle();
    };
    end(&mut sam, false);
    sam.sees_no("large video");
    sam.sees_no("small video");
    // The next one starts small again.
    end(&mut sam, true);
    sam.sees("small video");
}

#[gpui::test]
fn restarts_only_when_nothing_is_lost(cx: &mut TestAppContext) {
    let mut kim = Person::new("talk", WIDE, cx);
    let may =
        |kim: &mut Person| kim.loft.clone().read_with(&kim.cx, |loft, cx| loft.may_restart(cx));
    assert!(may(&mut kim));
    kim.write("a draft");
    assert!(!may(&mut kim));
    kim.keys("enter");
    assert!(may(&mut kim));
    let mut new = Person::new("words", WIDE, cx);
    assert!(!may(&mut new), "the words are on the screen");
}

#[gpui::test]
fn deletes_my_message_after_asking(cx: &mut TestAppContext) {
    let mut sam = Person::new("talk", WIDE, cx);
    let open = |sam: &mut Person, name: &str| {
        let at = sam.find(name).expect("the message shows").center();
        sam.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
        sam.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
        sam.settle();
    };
    open(&mut sam, "message 7");
    sam.sees("Copy message");
    sam.sees_no("Delete");
    open(&mut sam, "message 9");
    sam.tap("Delete");
    assert_ne!(sam.message(0, 9).0, Content::Deleted);
    sam.tap("Delete for everyone");
    assert_eq!(sam.message(0, 9).0, Content::Deleted);
}

#[gpui::test]
fn a_held_finger_selects_a_word(cx: &mut TestAppContext) {
    let mut sam = Person::new("talk", PHONE, cx);
    let row = sam.find("message 9").expect("the last message shows");
    let at = row.origin + gpui::point(px(60.), px(14.));
    for phase in [TouchPhase::Started, TouchPhase::Ended] {
        sam.cx.simulate_event(LongPressEvent { phase, start_position: at, position: at });
    }
    sam.settle();
    sam.tap("Copy");
    let copied = sam.cx.update(|_, cx| cx.read_clipboard(ClipboardKind::Standard));
    assert_eq!(copied.and_then(|item| item.text()).as_deref(), Some("Maybe"));
}

#[gpui::test]
fn says_that_it_is_offline_only_after_a_while(cx: &mut TestAppContext) {
    let mut sam = Person::new("offline", PHONE, cx);
    sam.sees_no("offline");
    sam.wait(5000);
    sam.sees("offline");
}

/// The program ends the client that way.
#[gpui::test]
fn a_closed_window_lets_go_of_the_client(cx: &mut TestAppContext) {
    let (client, mut worker) = loft_client::channel();
    let opened: Rc<RefCell<Option<AnyWindowHandle>>> = Rc::default();
    cx.update(|cx| {
        let opened = opened.clone();
        loft_ui::open(
            client,
            Host::default(),
            WindowOptions::default(),
            cx,
            move |_, window, _| {
                *opened.borrow_mut() = Some(window.window_handle());
            },
        );
    });
    cx.run_until_parked();
    let window = opened.borrow_mut().take().expect("the window is open");
    cx.update_window(window, |_, window, _| window.remove_window()).expect("close it");
    cx.run_until_parked();
    while worker.commands.try_recv().is_ok() {}
    assert!(worker.commands.is_closed());
}

#[gpui::test]
fn every_scene_draws(cx: &mut TestAppContext) {
    for scene in testing::SCENES {
        for form in [WIDE, PHONE] {
            Person::new(scene, form, cx);
        }
    }
}

fn with_files(
    scene: &'static str,
    size: (f32, f32),
    cx: &mut TestAppContext,
) -> (Person, Rc<testing::System>) {
    let system = Rc::new(testing::System::default());
    let host = Host { files: Some(system.clone()), ..Host::default() };
    (Person::with(scene, size, host, cx), system)
}

#[gpui::test]
fn chosen_files_wait_in_the_box_and_go_with_the_text(cx: &mut TestAppContext) {
    let (mut sam, system) = with_files("talk", PHONE, cx);
    let before = sam.find("messages").unwrap().size.height;
    sam.tap("Add a photo or file");
    assert_eq!(system.picked.get(), 1);
    let loft = sam.loft.clone();
    sam.cx.update(|window, cx| {
        loft.update(cx, |loft, cx| loft.attach(testing::chosen(), window, cx));
    });
    sam.settle();
    let remove = sam.find("Remove window.jpg").unwrap();
    assert!(remove.size.width >= px(44.) && remove.size.height >= px(44.));
    assert!(!sam.cx.update(|_, cx| loft.read(cx).may_restart(cx)), "a draft");
    sam.tap("Remove window.jpg");
    sam.sees_no("Remove window.jpg");
    sam.tap("composer");
    sam.write("the notes");
    sam.tap("Send");
    sam.sees_no("chosen files");
    assert_eq!(sam.find("messages").unwrap().size.height, before);
    let messages = sam.client.snapshot().conversations[0].messages.clone();
    let [.., text, file] = &messages[..] else { panic!("two messages") };
    assert_eq!(text.content, Content::Text("the notes".into()));
    let Content::File(file) = &file.content else { panic!("no file") };
    assert_eq!(file.name, "Notes from the attic.pdf");

    // Files alone are enough.
    sam.cx.update(|window, cx| {
        loft.update(cx, |loft, cx| loft.attach(testing::chosen(), window, cx));
    });
    sam.settle();
    sam.tap("Send");
    assert_eq!(sam.client.snapshot().conversations[0].messages.len(), messages.len() + 2);
}

#[gpui::test]
fn too_large_a_file_stays_out(cx: &mut TestAppContext) {
    let (mut sam, _) = with_files("talk", WIDE, cx);
    let mut files = testing::chosen();
    files[0].size = 100 * 1024 * 1024 + 1;
    let loft = sam.loft.clone();
    sam.cx.update(|window, cx| loft.update(cx, |loft, cx| loft.attach(files, window, cx)));
    sam.settle();
    sam.sees_no("Remove window.jpg");
    sam.sees("Remove Notes from the attic.pdf");
}

/// Nothing below or above may move while a file comes.
#[gpui::test]
fn a_file_keeps_its_place_in_every_state(cx: &mut TestAppContext) {
    use loft_client::FileState::*;
    let (mut sam, _) = with_files("files", PHONE, cx);
    let state = |sam: &Person, at: usize| match sam.message(0, at).0 {
        Content::File(file) => file.state,
        _ => panic!("no file"),
    };
    let up = sam.find("messages").unwrap().center();
    while sam.find("file 1").is_none() {
        sam.cx.simulate_event(gpui::ScrollEvent {
            position: up,
            delta: gpui::ScrollDelta::Pixels(gpui::point(px(0.), px(200.))),
            ..Default::default()
        });
        sam.settle();
    }
    for (at, stop) in [(1, false), (2, true)] {
        let name = format!("file {at}");
        let place = sam.find(&name).unwrap();
        assert_eq!(state(&sam, at), Offered);
        sam.tap(&name);
        assert_eq!(state(&sam, at), Getting(0));
        assert_eq!(sam.find(&name).unwrap(), place);
        if stop {
            sam.tap(&format!("stop {at}"));
            assert_eq!(state(&sam, at), Offered);
            sam.tap(&name);
        }
        sam.wait(600);
        assert_eq!(state(&sam, at), Here);
        assert_eq!(sam.find(&name).unwrap(), place);
    }
}

#[gpui::test]
fn a_photo_opens_on_the_whole_screen(cx: &mut TestAppContext) {
    for size in [PHONE, WIDE] {
        let (mut sam, system) = with_files("files", size, cx);
        sam.sees_no("viewer");
        sam.tap("file 11");
        assert_eq!(sam.find("viewer").unwrap().size.width, px(size.0));
        let photo = sam.find("photo").unwrap();
        assert!(photo.size.width == px(size.0) && photo.bottom() <= px(size.1 - 40.));
        let save = if size == PHONE { "Share or save" } else { "Save" };
        system.slow.set(true);
        sam.tap(save);
        assert!(system.saved.borrow().is_empty());
        sam.tap(save);
        assert_eq!(system.saved.borrow()[..], ["me.png"]);
        sam.tap("Close");
        sam.sees_no("viewer");
        sam.sees("messages");
        // A document has no view of its own.
        sam.tap("file 10");
        sam.sees_no("viewer");
        assert_eq!(system.saved.borrow()[1], "keys.pdf");
        sam.tap("file 11");
        sam.keys("escape");
        sam.sees_no("viewer");
    }
}

#[gpui::test]
fn a_finger_held_on_a_file_offers_to_delete_it(cx: &mut TestAppContext) {
    let (mut sam, _) = with_files("files", PHONE, cx);
    let at = sam.find("file 11").unwrap().center();
    for phase in [TouchPhase::Started, TouchPhase::Ended] {
        sam.cx.simulate_event(LongPressEvent { phase, position: at, start_position: at });
        sam.settle();
    }
    sam.tap("Delete");
    sam.tap("Delete for everyone");
    assert_eq!(sam.message(0, 11).0, Content::Deleted);
}

#[gpui::test]
fn notes_are_a_conversation_with_nobody(cx: &mut TestAppContext) {
    let mut kim = Person::new("home", PHONE, cx);
    kim.tap("row Just you");
    kim.sees_no("Call");
    kim.tap("composer");
    kim.write("buy rope");
    kim.tap("Send");
    let notes = kim.client.snapshot().notes.clone().unwrap();
    assert_eq!(notes.messages.last().unwrap().content, Content::Text("buy rope".into()));
    kim.wait(3000);
    let after = kim.client.snapshot().notes.clone().unwrap();
    assert_eq!(after.messages.len(), notes.messages.len(), "nobody answers");
    kim.tap("Back");
    let (notes, other) = (kim.find("row Just you").unwrap(), kim.find("row Kim").unwrap());
    assert!(notes.top() < other.top(), "the newest is at the top");
}

#[gpui::test]
fn calls_have_choices(cx: &mut TestAppContext) {
    let mut kim = Person::new("settings", WIDE, cx);
    // High enough for the whole page.
    kim.cx.simulate_resize(size(px(1000.), px(1600.)));
    kim.settle();
    kim.sees_no("Show");
    let done: Rc<RefCell<Vec<CallAction>>> = Rc::default();
    let log = done.clone();
    kim.cx.update(|_, cx| {
        cx.global_mut::<Host>().calls =
            Some(Rc::new(move |action, _| log.borrow_mut().push(action)));
    });
    kim.settle();
    kim.tap("Show");
    kim.sees_no("Make it sharp");
    let choices = loft_ui::CallChoices { numbers: false, sharp: Some(false) };
    kim.cx.update(|_, cx| loft_ui::set_call_choices(choices, cx));
    kim.settle();
    kim.tap("Make it sharp");
    for (numbers, name) in [(true, "Hide"), (false, "Make it smooth")] {
        let choices = loft_ui::CallChoices { numbers, sharp: Some(!numbers) };
        kim.cx.update(|_, cx| loft_ui::set_call_choices(choices, cx));
        kim.settle();
        kim.tap(name);
    }
    use CallAction::*;
    assert_eq!(*done.borrow(), [Numbers(true), Sharp(true), Numbers(false), Sharp(false)]);
}

fn open_menu(sam: &mut Person, name: &str) {
    let at = sam.find(name).expect("the message shows").center();
    sam.cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::none());
    sam.cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::none());
    sam.settle();
}

#[gpui::test]
fn a_pinned_message_is_found_again_and_nothing_moves(cx: &mut TestAppContext) {
    let mut sam = Person::new("talk", WIDE, cx);
    sam.sees_no("Pinned messages");
    let places =
        |sam: &mut Person| ["message 9", "composer", "messages"].map(|n| sam.find(n).unwrap());
    let before = places(&mut sam);
    // Also what the other person wrote.
    open_menu(&mut sam, "message 7");
    sam.tap("Pin");
    let (id, pinned) = {
        let chat = sam.client.snapshot().conversations[0].clone();
        (chat.messages[7].id, chat.pinned.clone())
    };
    assert_eq!(pinned, [id]);
    assert_eq!(places(&mut sam), before);
    sam.tap("Pinned messages");
    assert_eq!(places(&mut sam), before);
    sam.sees("found 0");
    sam.sees_no("found 1");
    sam.tap("found 0");
    sam.sees_no("finder");
    assert_eq!(places(&mut sam), before, "it is on the screen already");
    open_menu(&mut sam, "message 7");
    sam.tap("Unpin");
    assert!(sam.client.snapshot().conversations[0].pinned.is_empty());
    sam.sees_no("Pinned messages");
}

#[gpui::test]
fn a_phone_reaches_the_pins_through_the_name(cx: &mut TestAppContext) {
    let mut sam = Person::new("found", PHONE, cx);
    sam.sees("pin count");
    let button = sam.find("to the pins").unwrap();
    assert!(button.size.height >= px(44.));
    sam.tap("to the pins");
    sam.sees("found 1");
    sam.sees_no("composer");
    // The second one is far up: line 120.
    sam.tap("found 1");
    let (list, message) = (sam.find("messages").unwrap(), sam.find("message 120").unwrap());
    assert!(message.top() > list.top() && message.bottom() < list.bottom());
    // Those before it show too.
    sam.sees("message 119");
    sam.tap("Back");
    sam.sees("row Kim");
}

#[gpui::test]
fn a_jump_shows_the_message_wherever_it_is(cx: &mut TestAppContext) {
    for form in [WIDE, PHONE] {
        let mut sam = Person::new("found", form, cx);
        for line in [0, 299, 150, 3, 296, 149] {
            sam.tap("Search in this chat");
            sam.write(&format!("line-{line}."));
            sam.tap("found 0");
            let (list, message) =
                (sam.find("messages").unwrap(), sam.find(&format!("message {line}")).unwrap());
            assert!(message.top() >= list.top() - px(1.), "line {line}");
            assert!(message.bottom() <= list.bottom() + px(1.), "line {line}");
        }
    }
}

#[gpui::test]
fn a_jump_into_a_conversation_that_just_opened_shows_what_came_before(cx: &mut TestAppContext) {
    let mut sam = Person::new("found", PHONE, cx);
    for line in [150, 60] {
        sam.tap("Back");
        sam.tap("Search everything");
        sam.write(&format!("line-{line}."));
        sam.tap("found 0");
        let list = sam.find("messages").unwrap();
        let message = sam.find(&format!("message {line}")).unwrap();
        assert!(message.top() > list.top() + list.size.height * 0.2, "line {line}");
        assert!(message.top() < list.top() + list.size.height * 0.4, "line {line}");
        // Back to the results, and out of them.
        sam.tap("Back");
        sam.tap("Close search");
        sam.tap("row Kim");
    }
}

#[gpui::test]
fn the_hint_of_an_empty_search_fits_a_phone(cx: &mut TestAppContext) {
    let mut sam = Person::new("search-empty", PHONE, cx);
    let hint = sam.find("nothing found").unwrap();
    assert!(hint.left() >= px(20.) && hint.right() <= px(PHONE.0 - 20.), "{hint:?}");
    assert!(hint.size.height >= px(40.), "two lines: {hint:?}");
}

#[gpui::test]
fn searches_all_conversations_and_comes_back_to_the_list(cx: &mut TestAppContext) {
    let mut sam = Person::new("home", PHONE, cx);
    sam.tap("Search everything");
    sam.sees_no("found 0");
    sam.sees_no("everywhere");
    sam.write("CABLE thursday");
    sam.sees("found 0");
    sam.sees_no("found 1");
    sam.keys("backspace backspace backspace backspace backspace backspace backspace backspace");
    sam.keys("backspace backspace backspace backspace backspace backspace");
    sam.write("rope");
    // One from the notes, one from Kim.
    sam.sees("found 1");
    sam.tap("found 1");
    sam.sees("message 3");
    sam.tap("Back");
    sam.sees("found 1");
    sam.tap("found 0");
    sam.sees("message 1");
    sam.sees_no("message 3");
    sam.tap("Back");
    sam.tap("Close search");
    sam.sees("row Kim");
}

#[gpui::test]
fn the_keys_open_the_search_and_choose(cx: &mut TestAppContext) {
    let mut sam = Person::new("home", WIDE, cx);
    sam.keys("cmd-k");
    sam.write("rope");
    sam.sees("found 1");
    sam.keys("down enter");
    sam.sees_no("finder");
    sam.sees("message 3");
    // In the conversation, and only there.
    sam.keys("ctrl-f");
    sam.write("rope");
    sam.sees("found 0");
    sam.sees_no("found 1");
    sam.tap("everywhere");
    sam.sees("found 1");
    sam.keys("escape");
    sam.sees_no("finder");
    // Back to the message box.
    sam.write("hi");
    sam.keys("enter");
    let last = sam.client.snapshot().conversations[0].messages.last().unwrap().content.clone();
    assert_eq!(last, Content::Text("hi".into()));
    assert!(sam.cx.update(|_, cx| sam.loft.read(cx).may_restart(cx)));
    sam.keys("cmd-k");
    assert!(!sam.cx.update(|_, cx| sam.loft.read(cx).may_restart(cx)));
}

#[gpui::test]
fn what_was_deleted_leaves_the_open_search(cx: &mut TestAppContext) {
    let mut sam = Person::new("talk", WIDE, cx);
    sam.keys("cmd-k");
    sam.write("fifteen");
    sam.sees("found 0");
    let chat = sam.client.snapshot().conversations[0].clone();
    let (conversation, message) = (chat.id, chat.messages[9].id);
    sam.client.send(loft_client::Command::Delete { conversation, message });
    sam.cx.run_until_parked();
    sam.settle();
    sam.sees_no("found 0");
}

#[gpui::test]
fn before_there_is_a_person_the_browser_keeps_its_keys(cx: &mut TestAppContext) {
    let mut sam = Person::new("welcome", WIDE, cx);
    sam.keys("cmd-k");
    sam.keys("cmd-f");
    sam.sees_no("finder");
}

#[gpui::test]
fn a_device_gets_a_name_and_keeps_its_kind(cx: &mut TestAppContext) {
    let mut kim = Person::new("name-device", PHONE, cx);
    let device = |kim: &Person| {
        let all = kim.client.snapshot().devices.clone();
        let it = all.iter().find(|d| d.id == [2; 32]).unwrap();
        (it.label.clone(), it.kind.clone())
    };
    kim.tap("device name");
    kim.keys("cmd-a");
    kim.write("  Pocket ");
    kim.tap("Save");
    kim.sees("Add another device");
    assert_eq!(device(&kim), ("Pocket".into(), "iPhone".into()));
    kim.tap("edit device 1");
    kim.tap("Remove this device");
    kim.sees("title Remove “Pocket”?");
    kim.tap("Back");
    kim.tap("device name");
    kim.keys("cmd-a backspace");
    kim.tap("Save");
    assert_eq!(device(&kim).0, "iPhone");
    // This one has a name too, but only the others can remove it.
    kim.tap("edit device 0");
    kim.sees("Save");
    kim.sees_no("Remove this device");
}
