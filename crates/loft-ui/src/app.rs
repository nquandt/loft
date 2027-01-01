//! The one window: which screen shows, and what each new snapshot changes about that.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use gpui::{
    AnyElement, App, Context, Div, Entity, FocusHandle, FontWeight, IntoElement, Render, Role,
    SharedString, Subscription, Task, Window, div, prelude::*, px,
};
use loft_client::{
    Command, Content, Conversation, ConversationId, Handle, InviteId, MessageId, Snapshot, Stage,
};

use crate::{
    Host,
    conversation::{ConversationView, Event},
    files::Chosen,
    parts,
    text_box::{BoxEvent, TextBox, Typing},
    theme::Theme,
    viewer::{Closed, Viewer},
    views::{
        adding::{Adding, is_add_link},
        device::Removing,
        search::{Finder, SearchAll, SearchHere},
        start::Start,
        watching::{Watching, is_watching},
    },
};

/// From this width the list and the conversation stand side by side.
pub(crate) const WIDE: f32 = 760.;
/// iOS blurs 32 px below the status bar. The bars at the top have 10 px of their own above what
/// they show, so this is enough.
const BLURRED_STRIP: f32 = 22.;
/// The home bar of an iPhone fills only the lower part of its safe area. More than this would
/// bring a full-width box too close to the round corners of the screen.
const HOME_BAR_SPARE: f32 = 10.;

/// At each start it takes a moment to connect. That is not worth a warning.
const PATIENCE: Duration = Duration::from_secs(4);

/// What shows beside or instead of the list, once this device has a person.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Place {
    Home,
    Conversation(ConversationId),
    /// Make an invite, or open one.
    New,
    /// The client is working on an invite.
    Moment,
    Invite(InviteId),
    /// What others can see. Once, before the first contact.
    BeforeContact,
    Attic,
    Settings,
    AddDevice,
    /// A device of the person, to give it a name.
    NameDevice([u8; 32]),
    /// Another device of the person, to remove it.
    Device([u8; 32]),
}

/// Waits until the person has read what others can see.
#[derive(Clone)]
pub(crate) enum Contact {
    Invite,
    Open(String),
}

/// The person's view of loft. Programs keep it to pass on links and to redraw.
pub struct Loft {
    pub(crate) handle: Handle,
    pub(crate) snapshot: Arc<Snapshot>,
    pub(crate) place: Place,
    pub(crate) start: Start,
    pub(crate) adding: Adding,
    pub(crate) removing: Removing,
    pub(crate) device_name: Entity<TextBox>,
    /// For links that a person pastes, and why the last one was refused.
    pub(crate) link: Entity<TextBox>,
    pub(crate) link_problem: Option<&'static str>,
    /// A link from outside that waits for a person on this device.
    pub(crate) waiting_link: Option<String>,
    pub(crate) contact: Option<Contact>,
    /// The invites that existed before the one that is being made.
    known: Option<HashSet<InviteId>>,
    /// The conversations from before the open invite. Its own one is new.
    met: HashSet<ConversationId>,
    /// The text that was copied last, to say so on its button.
    pub(crate) copied: Option<String>,
    conversations: HashMap<ConversationId, (Entity<ConversationView>, Subscription)>,
    viewer: Option<(Entity<Viewer>, MessageId, Subscription)>,
    pub(crate) watching: Entity<Watching>,
    pub(crate) finder: Option<(Entity<Finder>, Subscription)>,
    /// It is out of sight, behind a message that was opened from it.
    pub(crate) finder_waits: bool,
    /// Runs while nobody is reachable, and ends with `offline`.
    waiting: Option<Task<()>>,
    offline: bool,
    focus: FocusHandle,
    _snapshots: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl Loft {
    pub(crate) fn new(handle: Handle, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let link = cx.new(|cx| TextBox::new(Typing::Link, "Paste a link", window, cx));
        let device_name = cx.new(|cx| TextBox::new(Typing::Name, "Name of the device", window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&device_name, window, |this, _, event, window, cx| match event {
                BoxEvent::Submit => this.name_device(window, cx),
                BoxEvent::Changed => cx.notify(),
            }),
            cx.observe_window_appearance(window, |_, _, cx| cx.notify()),
            cx.observe_global::<Host>(|_, cx| cx.notify()),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active() {
                    this.handle.send(Command::Wake);
                    cx.notify();
                }
            }),
            cx.subscribe_in(&link, window, |this, _, event, window, cx| match event {
                BoxEvent::Submit => this.open_pasted(window, cx),
                BoxEvent::Changed => {
                    this.link_problem = None;
                    cx.notify();
                }
            }),
        ];
        let mut changes = handle.clone();
        let snapshots = cx.spawn_in(window, async move |this, cx| {
            while let Some(new) = changes.changed().await {
                if this.update_in(cx, |this, window, cx| this.show(new, window, cx)).is_err() {
                    break;
                }
            }
        });
        let start = Start::new(window, cx);
        let mut this = Self {
            snapshot: Arc::default(),
            handle,
            removing: Removing::default(),
            device_name,
            place: Place::Home,
            start,
            adding: Adding::new(window, cx),
            link,
            link_problem: None,
            waiting_link: None,
            contact: None,
            known: None,
            met: HashSet::new(),
            copied: None,
            conversations: HashMap::new(),
            viewer: None,
            watching: Watching::new(cx),
            finder: None,
            finder_waits: false,
            waiting: None,
            offline: false,
            focus,
            _snapshots: snapshots,
            _subscriptions: subscriptions,
        };
        this.show(this.handle.snapshot(), window, cx);
        this
    }

    fn show(&mut self, new: Arc<Snapshot>, window: &mut Window, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.snapshot, new.clone());
        self.watch_connection(cx);
        let known = |id| new.conversation(id).is_some();
        self.conversations.retain(|id, _| known(*id));
        for conversation in new.conversations.iter().chain(&new.notes) {
            if let Some((view, _)) = self.conversations.get(&conversation.id) {
                view.update(cx, |view, cx| view.show(conversation, cx));
            }
        }

        if let Some(finder) = self.finder().cloned() {
            finder.update(cx, |finder, cx| finder.show(new.clone(), cx));
        }

        // The other person deleted the photo that is on the screen.
        if let Some((_, message, _)) = &self.viewer {
            let there = |m: &loft_client::Message| {
                m.id == *message && matches!(m.content, Content::File(_))
            };
            if !new.all_conversations().iter().any(|c| c.messages.iter().any(there)) {
                self.close_viewer(window, cx);
            }
        }

        if unread(&old) != unread(&new) {
            window.set_window_title(&match unread(&new) {
                0 => "loft".to_string(),
                n => format!("({n}) loft"),
            });
        }
        if let Stage::SaveWords(words) = &new.stage
            && old.stage != new.stage
        {
            self.start.new_words(words);
        }
        if new.stage == Stage::Welcome
            && !self.goes_to_home_screen(cx)
            && let Some(link) = self.waiting_link.take_if(|link| is_add_link(link))
        {
            self.open_add_link(link, window, cx);
        }
        if new.stage == Stage::Ready && old.stage != Stage::Ready {
            self.start.clear(window, cx);
            if let Some(link) = self.waiting_link.take() {
                self.open_link(&link, window, cx);
            }
        }

        if let Some(known) = &self.known
            && let Some(made) = new.invites.iter().find(|i| !known.contains(&i.id))
        {
            self.known = None;
            self.go(Place::Invite(made.id), window, cx);
        }
        match self.place {
            Place::Invite(id) if !new.invites.iter().any(|i| i.id == id) => {
                // It ended well. The conversation can come in a later snapshot.
                let new = new.conversations.iter().map(|c| c.id).find(|id| !self.met.contains(id));
                if let Some(id) = new {
                    self.go(Place::Conversation(id), window, cx);
                }
            }
            Place::Conversation(id) if !known(id) => self.place = Place::Home,
            Place::Device(id) | Place::NameDevice(id)
                if !new.devices.iter().any(|d| d.id == id) =>
            {
                self.go(Place::Settings, window, cx);
            }
            Place::Moment if new.problem.is_some() && new.problem != old.problem => {
                self.known = None;
                self.place = Place::New;
            }
            _ => {}
        }
        cx.notify();
    }

    fn watch_connection(&mut self, cx: &mut Context<Self>) {
        let new = &self.snapshot;
        // Without friends and without an attic there is nobody to reach.
        let alone = new.conversations.is_empty()
            && new.invites.is_empty()
            && new.attic == loft_client::Attic::None;
        if new.stage != Stage::Ready || new.online || alone {
            self.waiting = None;
            self.offline = false;
        } else if self.waiting.is_none() {
            self.waiting = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(PATIENCE).await;
                this.update(cx, |this, cx| {
                    this.offline = true;
                    cx.notify();
                })
                .ok();
            }));
        }
    }

    pub(crate) fn go(&mut self, place: Place, window: &mut Window, cx: &mut Context<Self>) {
        if place == Place::AddDevice {
            self.show_code(window, cx);
        } else if self.place == Place::AddDevice {
            self.handle.send(Command::StopAddCode);
        }
        if let Place::Device(_) = self.place {
            // The words must not stay on the screen.
            self.start.clear(window, cx);
        }
        self.removing = Removing::default();
        if let Place::NameDevice(id) = place {
            let named = self.snapshot.devices.iter().find(|d| d.id == id);
            let name = named.map_or(String::new(), |d| d.label.clone());
            self.device_name.update(cx, |b, cx| b.set_text(&name, window, cx));
        }
        if place != self.place {
            self.finder = None;
            self.finder_waits = false;
        }
        self.place = place;
        self.copied = None;
        self.link_problem = None;
        if let Place::Invite(_) = place {
            self.met = self.snapshot.conversations.iter().map(|c| c.id).collect();
        }
        self.focus.focus(window, cx);
        if let Place::Conversation(id) = place
            && let Some(view) = self.conversation(id, window, cx)
            && !cx.global::<Host>().touch
        {
            view.read(cx).focus_handle(cx).focus(window, cx);
        }
        cx.notify();
    }

    /// To the page that this one was opened from.
    pub fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.viewer.is_some() {
            return self.close_viewer(window, cx);
        }
        if self.finder().is_some() {
            return self.close_finder(window, cx);
        }
        if self.back_to_finder(window, cx) {
            return;
        }
        self.contact = None;
        self.go(self.behind(), window, cx);
    }

    fn close_viewer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.viewer = None;
        // As if the person had just come to this page.
        self.go(self.place, window, cx);
    }

    pub(crate) fn is_viewing(&self) -> bool {
        self.viewer.is_some()
    }

    /// Puts files into the message box of the open conversation.
    pub fn attach(&mut self, files: Vec<Chosen>, window: &mut Window, cx: &mut Context<Self>) {
        if let Place::Conversation(id) = self.place
            && let Some(view) = self.conversation(id, window, cx)
        {
            view.update(cx, |view, cx| view.attach(files, cx));
        }
    }

    fn behind(&self) -> Place {
        match self.place {
            Place::AddDevice | Place::NameDevice(_) => Place::Settings,
            Place::Device(id) => Place::NameDevice(id),
            _ => Place::Home,
        }
    }

    /// A restart now would lose nothing: no call, no draft, no secret on the screen, nothing half
    /// done.
    pub fn may_restart(&self, cx: &App) -> bool {
        if cx.global::<Host>().call.as_ref().is_some_and(|call| !call.over()) {
            return false;
        }
        let calm = match self.place {
            Place::Home | Place::Conversation(_) | Place::Settings => true,
            Place::New
            | Place::Moment
            | Place::Invite(_)
            | Place::BeforeContact
            | Place::Attic
            | Place::AddDevice
            | Place::NameDevice(_)
            | Place::Device(_) => false,
        };
        match self.snapshot.stage {
            Stage::Ready => {
                calm && self.finder().is_none()
                    && self.conversations.values().all(|(view, _)| !view.read(cx).has_draft(cx))
            }
            Stage::Loading | Stage::Failed(_) | Stage::OpenElsewhere => true,
            Stage::Welcome | Stage::SaveWords(_) | Stage::OldCopy => false,
        }
    }

    pub(crate) fn conversation(
        &mut self,
        id: ConversationId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<ConversationView>> {
        if !self.conversations.contains_key(&id) {
            let conversation: Arc<Conversation> = self.snapshot.conversation(id)?.clone();
            let handle = self.handle.clone();
            let view = cx.new(|cx| ConversationView::new(handle, conversation, window, cx));
            let back =
                cx.subscribe_in(&view, window, move |this, _, event, window, cx| match event {
                    Event::Back => this.go_back(window, cx),
                    Event::Find { typing } => this.open_finder(true, *typing, window, cx),
                    Event::View(message, file) => {
                        let handle = this.handle.clone();
                        let file = file.clone();
                        let new = cx.new(|cx| Viewer::new(handle, id, *message, file, window, cx));
                        let closed =
                            cx.subscribe_in(&new, window, |this, _, _: &Closed, window, cx| {
                                this.close_viewer(window, cx);
                            });
                        this.viewer = Some((new, *message, closed));
                        cx.notify();
                    }
                });
            self.conversations.insert(id, (view, back));
        }
        self.conversations.get(&id).map(|(view, _)| view.clone())
    }

    /// A link that was opened outside loft, or pasted. It waits if there is no person yet.
    pub fn open_link(&mut self, link: &str, window: &mut Window, cx: &mut Context<Self>) {
        let link = link.trim().to_string();
        let can_add = match self.snapshot.stage {
            Stage::Ready => true,
            Stage::Welcome => !self.goes_to_home_screen(cx),
            _ => false,
        };
        if can_add && is_add_link(&link) {
            self.open_add_link(link, window, cx);
        } else if self.snapshot.stage != Stage::Ready {
            self.start.use_link(&link, window, cx);
            self.waiting_link = Some(link);
            cx.notify();
        } else if link.contains("#a=") {
            // Asks first: the attic keeps everything, so nobody else should choose it.
            self.link.update(cx, |b, cx| b.set_text(&link, window, cx));
            self.go(Place::Attic, window, cx);
        } else {
            self.contact(Contact::Open(link), window, cx);
        }
    }

    pub(crate) fn open_pasted(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let link = self.link.read(cx).text().trim().to_string();
        if self.place == Place::New && link.contains("#a=") {
            return self.open_link(&link, window, cx);
        }
        self.link_problem = match self.place {
            _ if link.is_empty() => return,
            Place::Attic if !link.contains("#a=") => Some("This is not an attic link."),
            Place::New if !link.contains("#i=") => Some("This is not an invite link."),
            _ => None,
        };
        if self.link_problem.is_none() {
            self.link.update(cx, |b, cx| b.set_text("", window, cx));
            if self.place == Place::Attic {
                self.handle.send(Command::OpenLink(link));
                self.focus.focus(window, cx);
            } else {
                self.contact(Contact::Open(link), window, cx);
            }
        }
        cx.notify();
    }

    /// Makes or opens an invite. The first one waits until the person knows what others can see.
    pub(crate) fn contact(
        &mut self,
        contact: Contact,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.conversations.is_empty()
            && self.snapshot.invites.is_empty()
            && self.contact.is_none()
        {
            self.contact = Some(contact);
            return self.go(Place::BeforeContact, window, cx);
        }
        self.contact = None;
        self.known = Some(self.snapshot.invites.iter().map(|i| i.id).collect());
        self.handle.send(match contact {
            Contact::Invite => Command::Invite,
            Contact::Open(link) => Command::OpenLink(link),
        });
        self.go(Place::Moment, window, cx);
    }

    pub(crate) fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        parts::copy(text.clone(), cx);
        self.copied = Some(text);
        cx.notify();
    }

    /// The label of a copy button, which says when it has worked.
    pub(crate) fn copy_label(&self, label: &'static str, text: &str) -> &'static str {
        if self.copied.as_deref() == Some(text) { "Copied" } else { label }
    }

    fn strip(
        &self,
        icon: &'static str,
        text: impl Into<SharedString>,
        theme: Theme,
        cx: &App,
    ) -> Div {
        div()
            .debug_selector(move || icon.into())
            .flex_none()
            .w_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .pl(px(16.))
            .pr(px(8.))
            .py(px(6.))
            .bg(theme.tint)
            .border_b_1()
            .border_color(theme.line)
            .child(parts::icon(icon, 16., theme.accent))
            .child(parts::small(text, theme.ink, cx).flex_1().min_w_0().py(px(4.)))
    }

    /// A screen with one thing in the middle: before there is a person, or when loft cannot run.
    pub(crate) fn alone(&self, content: impl IntoElement) -> AnyElement {
        div()
            .id("alone")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .child(
                div().w_full().flex().justify_center().child(
                    div()
                        .w_full()
                        .max_w(px(480.))
                        .px(px(20.))
                        .py(px(28.))
                        .flex()
                        .flex_col()
                        .gap(px(16.))
                        .child(content),
                ),
            )
            .into_any_element()
    }

    /// A page beside or instead of the list.
    pub(crate) fn page(
        &self,
        title: &'static str,
        wide: bool,
        theme: Theme,
        cx: &mut Context<Self>,
        content: Div,
    ) -> AnyElement {
        let touch = cx.global::<Host>().touch;
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_h(px(46.))
                    .px(px(6.))
                    .py(px(4.))
                    .border_b_1()
                    .border_color(theme.line)
                    .child(
                        parts::icon_button("back", "Back", theme, cx)
                            .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx))),
                    )
                    .child(
                        div()
                            .id("title")
                            .role(Role::Heading)
                            .aria_level(1)
                            .aria_label(title)
                            .flex_1()
                            .text_size(px(if touch { 16. } else { 13. }))
                            .line_height(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    ),
            )
            .child(
                div().id("page").flex_1().min_h_0().w_full().overflow_y_scroll().child(
                    content
                        .w_full()
                        .max_w(px(560.))
                        .px(px(if wide { 24. } else { 16. }))
                        .py(px(20.))
                        .flex()
                        .flex_col()
                        .gap(px(16.)),
                ),
            )
            .into_any_element()
    }

    fn main(
        &mut self,
        wide: bool,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        match self.place {
            Place::Home => self.nothing_open(theme, cx),
            Place::Conversation(id) => match self.conversation(id, window, cx) {
                Some(view) => {
                    view.update(cx, |view, cx| view.set_narrow(!wide, cx));
                    div().size_full().child(view).into_any_element()
                }
                None => self.nothing_open(theme, cx),
            },
            Place::New => self.new_page(wide, theme, cx),
            Place::Moment => self.moment(wide, theme, cx),
            Place::Invite(id) => self.invite_page(id, wide, theme, cx),
            Place::BeforeContact => self.before_contact(wide, theme, cx),
            Place::Attic => self.attic_page(wide, theme, cx),
            Place::Settings => self.settings_page(wide, theme, cx),
            Place::AddDevice => self.add_device_page(wide, theme, cx),
            Place::NameDevice(id) => self.name_page(id, wide, theme, cx),
            Place::Device(id) => self.device_page(id, wide, theme, cx),
        }
    }

    pub(crate) fn moment(&self, wide: bool, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let content = div().child(parts::say("One moment.", theme, cx));
        self.page("New conversation", wide, theme, cx, content)
    }

    fn ready(
        &mut self,
        wide: bool,
        theme: Theme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if !wide {
            return if self.place == Place::Home {
                self.home(theme, cx)
            } else {
                div()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .child(self.main(false, theme, window, cx))
                    .into_any_element()
            };
        }
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .child(self.sidebar(theme, cx))
            .child(
                div().flex_1().min_w_0().h_full().py(px(8.)).pr(px(8.)).child(
                    div()
                        .size_full()
                        .bg(theme.pan)
                        .border_1()
                        .border_color(theme.line)
                        .rounded(px(10.))
                        .overflow_hidden()
                        .child(self.main(true, theme, window, cx)),
                ),
            )
            .into_any_element()
    }
}

impl Render for Loft {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::new(window, cx);
        let (touch, blurred_top) = {
            let host = cx.global::<Host>();
            (host.touch, host.blurred_top)
        };
        // The part of the window that is not under the notch, the home bar or the keyboard.
        let mut area = window.fully_visible_bounds();
        // With the keyboard open, much more than the home bar is covered.
        let below = window.viewport_size().height - area.bottom();
        if blurred_top && below > px(30.) && below < px(40.) {
            area.size.height += px(HOME_BAR_SPARE);
        }
        let wide = area.size.width >= px(WIDE);
        let snapshot = self.snapshot.clone();
        let ready = snapshot.stage == Stage::Ready;
        let problem = snapshot.problem.clone().map(|problem| {
            self.strip("warn", problem, theme, cx).child(
                parts::icon_button("x", "Dismiss", theme, cx).on_click(
                    cx.listener(|this, _, _, _| this.handle.send(Command::DismissProblem)),
                ),
            )
        });
        let strip = blurred_top && area.top() > px(0.);
        let call = self.call_over(wide, strip, theme, cx);
        let offline = self.offline.then(|| {
            self.strip(
                "offline",
                "Not connected. What you write waits here and goes out later.",
                theme,
                cx,
            )
        });
        let screen = match &snapshot.stage {
            Stage::Loading => {
                let adding = self.start.is_adding();
                let text = if adding { "Adding this device. This can take a minute." } else { "Opening loft." };
                self.alone(parts::say(text, theme, cx))
            }
            Stage::Welcome => self.welcome(theme, cx),
            Stage::SaveWords(words) => self.save_words(words, wide, theme, cx),
            Stage::Ready => self.ready(wide, theme, window, cx),
            Stage::OpenElsewhere => self.alone(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(parts::title("loft is open in another tab", cx))
                    .child(parts::say(
                        "Only one tab can be loft at a time. Close the other one and loft goes on here.",
                        theme,
                        cx,
                    )),
            ),
            Stage::OldCopy => self.alone(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(parts::title("This is an old copy of loft", cx))
                    .child(parts::say(
                        "It came from a backup or another computer, and your other devices have newer messages. \
                         Start over here, then add this device again with one of the others. Your messages come back.",
                        theme,
                        cx,
                    ))
                    .child(
                        parts::button(
                            "Start over on this device",
                            parts::Kind::Main,
                            true,
                            theme,
                            cx,
                            cx.listener(|this, _, _, _| this.handle.send(Command::StartOver)),
                        ),
                    ),
            ),
            Stage::Failed(why) => self.alone(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(parts::title("loft cannot start", cx))
                    .child(parts::say(why.clone(), theme, cx)),
            ),
        };
        let finder = self.finder().filter(|_| ready).cloned();
        let flat = !wide && (finder.is_some() || !matches!(self.place, Place::Home));
        // A page of its own on a phone, and over everything on a wide window.
        let (screen, over) = match finder {
            Some(finder) if wide => (screen, Some(finder)),
            Some(finder) => {
                let page = div().flex_1().min_h_0().w_full().flex().flex_col().child(finder);
                (page.into_any_element(), None)
            }
            None => (screen, None),
        };
        div()
            .id("loft")
            // On a phone a tap beside a text box takes the focus and so closes the keyboard.
            .when(touch || !matches!(self.place, Place::Conversation(_)), |d| {
                d.track_focus(&self.focus)
            })
            .on_action(cx.listener(|this, _: &SearchAll, window, cx| {
                this.search_key(false, window, cx);
            }))
            .on_action(cx.listener(|this, _: &SearchHere, window, cx| {
                this.search_key(true, window, cx);
            }))
            .size_full()
            .relative()
            .bg(if flat && ready { theme.pan } else { theme.bg })
            .text_color(theme.ink)
            .font_family("Inter")
            .child(
                div()
                    .absolute()
                    .left(area.left())
                    .top(area.top())
                    .w(area.size.width)
                    .h(area.size.height)
                    .flex()
                    .flex_col()
                    .when(strip, |d| d.pt(px(BLURRED_STRIP)))
                    .children(problem)
                    .children(offline)
                    .child(screen)
                    .children(call)
                    .when(!is_watching(cx), |d| {
                        d.children(crate::views::call::numbers(wide, theme, cx))
                    })
                    .children(over),
            )
            .children(self.viewer.as_ref().map(|(viewer, ..)| viewer.clone()))
            .child(self.watching.clone())
    }
}

fn unread(snapshot: &Snapshot) -> usize {
    snapshot.conversations.iter().map(|c| c.unread).sum()
}
