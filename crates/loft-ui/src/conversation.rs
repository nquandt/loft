//! One conversation: its messages, and the box for the next one.

use std::{
    cell::{Cell, RefCell},
    mem::{replace, take},
    ops::Range,
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui::{
    Anchor, AnyElement, App, Bounds, ClickEvent, Context, CursorStyle, DispatchPhase, Div, Element,
    ElementId, Entity, EventEmitter, ExternalPaths, FocusHandle, FollowMode, FontWeight,
    GlobalElementId, HighlightStyle, InspectorElementId, LayoutId, ListAlignment, ListState,
    LongPressEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role,
    Stateful, StyledText, Subscription, Task, TextLayout, TouchPhase, Window, anchored, canvas,
    deferred, div, list, point, prelude::*, px,
};
use loft_client::{
    Command, Content, Conversation, Delivery, File, FileState, Handle, Message, MessageId, Route,
};

use crate::{
    CallAction, Host,
    file_views::FileBox,
    files::is_image,
    parts,
    text::{clock, day, highlights, links, right_to_left, word_at},
    text_box::{self, BoxEvent, TextBox, Typing},
    theme::Theme,
    views::call::call_with,
};

/// Messages of one person within this time share one name and picture.
const TOGETHER_MS: u64 = 5 * 60 * 1000;

/// A place in the conversation: message index, then byte offset in its text.
type Place = (usize, usize);

/// The message texts on screen, for finding the text under a pointer.
type Rows = Rc<RefCell<Vec<(usize, TextLayout)>>>;

/// Where messages with a file are.
type Boxes = Rc<RefCell<Vec<(usize, Bounds<Pixels>)>>>;

/// How a message is drawn because of its neighbours.
#[derive(Clone, Debug, Default, PartialEq)]
struct Dress {
    day: Option<String>,
    /// Shows the name, the picture and the time.
    head: bool,
    state: Option<Delivery>,
}

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Message(usize),
    /// Asks again before the message goes.
    Delete(MessageId),
}

/// What the window has to do for a conversation.
pub enum Event {
    Back,
    /// Shows a photo on the whole screen.
    View(MessageId, Arc<File>),
    /// Searches in it. Not `typing`: shows its pinned messages.
    Find {
        typing: bool,
    },
}

pub struct ConversationView {
    pub(crate) handle: Handle,
    pub(crate) conversation: Arc<Conversation>,
    dress: Vec<Dress>,
    /// Runs for a moment after a new message of mine. Its state changes fast then, and only
    /// "Delivered" is worth showing.
    fresh: Option<Task<()>>,
    pub(crate) list: ListState,
    /// A message that must move down from the upper edge of the list.
    pub(crate) lowering: Option<(usize, u8)>,
    /// The message that someone looked for, for a moment.
    pub(crate) marked: Option<(MessageId, Task<()>)>,
    composer: Entity<TextBox>,
    rows: Rows,
    pub(crate) files: FileBox,
    /// The files on screen, for finding the one under a finger.
    pub(crate) boxes: Boxes,
    /// The file that a finger is held on.
    held: Option<usize>,
    /// Anchor and head of the selected message text.
    selection: Option<(Place, Place)>,
    selecting: bool,
    menu: Option<(Menu, Point<Pixels>)>,
    /// One screen at a time: the list is behind a Back button.
    narrow: bool,
    _composer: Subscription,
}

impl EventEmitter<Event> for ConversationView {}

impl ConversationView {
    pub fn new(
        handle: Handle,
        conversation: Arc<Conversation>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let dress = dress(&conversation.messages);
        // Heights are measured when a message first comes near the screen.
        let list = ListState::new(dress.len(), ListAlignment::Bottom, px(600.))
            .with_uniform_item_height(px(64.));
        list.set_follow_mode(FollowMode::Tail);
        let weak = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            weak.update(cx, |this, cx| {
                this.menu = None;
                cx.notify();
            })
            .ok();
        });
        let name = box_name(&conversation);
        let composer = cx.new(|cx| TextBox::new(Typing::Message, name, window, cx));
        let events = cx.subscribe_in(&composer, window, |this, _, event, window, cx| match event {
            BoxEvent::Submit => this.send(window, cx),
            BoxEvent::Changed => cx.notify(),
        });
        Self {
            handle,
            conversation,
            dress,
            fresh: None,
            list,
            lowering: None,
            marked: None,
            composer,
            rows: Rows::default(),
            files: FileBox::default(),
            boxes: Rc::default(),
            held: None,
            selection: None,
            selecting: false,
            menu: None,
            narrow: false,
            _composer: events,
        }
    }

    pub fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.read(cx).focus_handle()
    }

    pub fn set_narrow(&mut self, narrow: bool, cx: &mut Context<Self>) {
        if replace(&mut self.narrow, narrow) != narrow {
            cx.notify();
        }
    }

    pub fn show(&mut self, new: &Arc<Conversation>, cx: &mut Context<Self>) {
        if Arc::ptr_eq(&self.conversation, new) || self.conversation == *new {
            return;
        }
        let old = replace(&mut self.conversation, new.clone());
        if old.name != new.name {
            self.composer.update(cx, |b, cx| b.rename(box_name(new), cx));
        }
        if !Arc::ptr_eq(&old.messages, &new.messages) {
            let dress = dress(&new.messages);
            let newest = |c: &Conversation| c.messages.iter().rfind(|m| m.mine).map(|m| m.id);
            if newest(new) != newest(&old) {
                self.fresh = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(FRESH).await;
                    let _ = this.update(cx, |this, cx| {
                        this.fresh = None;
                        cx.notify();
                    });
                }));
            }
            let same = |a: usize, b: usize| {
                old.messages[a].id == new.messages[b].id
                    && old.messages[a].content == new.messages[b].content
                    && self.dress[a] == dress[b]
            };
            let (before, after) = (old.messages.len(), new.messages.len());
            let short = before.min(after);
            let head = (0..short).take_while(|&i| same(i, i)).count();
            let tail =
                (0..short - head).take_while(|&i| same(before - 1 - i, after - 1 - i)).count();
            self.list.splice(head..before - tail, after - tail - head);
            // The selection and the message menu go by place, and places may have moved.
            if (0..before).any(|i| {
                i >= head && old.messages.get(i).map(|m| m.id) != new.messages.get(i).map(|m| m.id)
            }) {
                self.selection = None;
                self.selecting = false;
                self.menu = self.menu.filter(|(menu, _)| matches!(menu, Menu::Delete(_)));
            }
            self.dress = dress;
        }
        cx.notify();
    }

    fn body(&self, ix: usize) -> Option<&str> {
        body(self.conversation.messages.get(ix)?)
    }

    pub(crate) fn has_draft(&self, cx: &App) -> bool {
        !self.composer.read(cx).is_blank() || self.has_files()
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let blank = self.composer.read(cx).is_blank();
        if blank && !self.has_chosen_files() {
            return;
        }
        if !blank {
            let text = self.composer.update(cx, |b, cx| b.take(window, cx));
            self.handle.send(Command::Send {
                conversation: self.conversation.id,
                text: text.trim().to_string(),
            });
        }
        self.send_files(cx);
        self.list.set_follow_mode(FollowMode::Tail);
        self.selection = None;
        cx.notify();
    }

    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let texts: Vec<&str> = (a.0.min(b.0)..=a.0.max(b.0))
            .filter_map(|ix| self.body(ix)?.get(self.selected_in(ix)?))
            .collect();
        (!texts.is_empty()).then(|| texts.join("\n"))
    }

    /// The selected part of one message.
    fn selected_in(&self, ix: usize) -> Option<Range<usize>> {
        let (a, b) = self.selection?;
        let (start, end) = (a.min(b), a.max(b));
        if ix < start.0 || ix > end.0 {
            return None;
        }
        let from = if ix == start.0 { start.1 } else { 0 };
        let to = if ix == end.0 { end.1 } else { self.body(ix)?.len() };
        (from < to).then_some(from..to)
    }

    /// The text place nearest to a pointer, and whether the pointer is on that text.
    fn place(&self, at: Point<Pixels>) -> Option<(Place, bool)> {
        let rows = self.rows.borrow();
        let (ix, layout) = rows.iter().min_by(|(_, a), (_, b)| {
            let far = |l: &TextLayout| {
                let b = l.bounds();
                (b.top() - at.y).max(at.y - b.bottom()).max(px(0.)).as_f32()
            };
            far(a).total_cmp(&far(b))
        })?;
        let body = self.body(*ix)?;
        let nearest = layout.index_for_position(at).unwrap_or_else(|nearest| nearest);
        let mut offset = nearest.min(body.len());
        while !body.is_char_boundary(offset) {
            offset -= 1;
        }
        Some(((*ix, offset), layout.bounds().contains(&at)))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.selection = None;
        // Two quick taps on a photo must not select a word beside it.
        let on_file = self.boxes.borrow().iter().any(|(_, b)| b.contains(&event.position));
        if !on_file
            && let Some(((ix, at), _)) = self.place(event.position)
            && let Some(body) = self.body(ix)
        {
            let range = match event.click_count {
                2 => word_at(body, at),
                3.. => 0..body.len(),
                _ => at..at,
            };
            self.selecting = true;
            self.selection = Some(((ix, range.start), (ix, range.end)));
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.selecting
            && event.pressed_button == Some(MouseButton::Left)
            && let Some((head, _)) = self.place(event.position)
            && let Some((anchor, old)) = self.selection
            && head != old
        {
            self.selection = Some((anchor, head));
            cx.notify();
        }
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        if !take(&mut self.selecting) || event.click_count > 1 || self.selected_text().is_some() {
            return;
        }
        self.selection = None;
        cx.notify();
        if let Some(((ix, at), true)) = self.place(event.position)
            && let Some(body) = self.body(ix)
            && let Some(link) = links(body).into_iter().find(|link| link.contains(&at))
        {
            cx.open_url(&body[link]);
        }
    }

    /// A finger held on a message selects the word; moving it extends; lifting it offers a menu.
    fn long_press(&mut self, event: &LongPressEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.phase {
            TouchPhase::Started => {
                let boxes = self.boxes.borrow();
                let file = boxes.iter().find(|(_, bounds)| bounds.contains(&event.start_position));
                self.held = file.map(|(ix, _)| *ix);
                drop(boxes);
                if self.held.is_some() {
                    self.menu = None;
                    self.selection = None;
                    window.capture_long_press(&cx.entity());
                    window.prevent_default();
                    return cx.notify();
                }
                let Some(((ix, at), _)) = self.place(event.start_position) else { return };
                let Some(body) = self.body(ix) else { return };
                let word = word_at(body, at);
                self.selection = Some(((ix, word.start), (ix, word.end)));
                self.menu = None;
                self.selecting = true;
                window.capture_long_press(&cx.entity());
            }
            TouchPhase::Moved if self.selecting => {
                if (event.position - event.start_position).magnitude() > 12.
                    && let (Some((head, _)), Some((anchor, _))) =
                        (self.place(event.position), self.selection)
                {
                    self.selection = Some((anchor, head));
                }
            }
            TouchPhase::Ended if self.held.is_some() => {
                self.menu = self.held.take().map(|ix| (Menu::Message(ix), event.position));
            }
            TouchPhase::Ended if self.selecting => {
                self.selecting = false;
                if let Some((anchor, _)) = self.selection {
                    self.menu = Some((Menu::Message(anchor.0), event.position));
                }
            }
            TouchPhase::Cancelled => {
                self.held = None;
                self.selecting = false;
                self.menu = None;
            }
            _ => {}
        }
        window.prevent_default();
        cx.notify();
    }

    fn open_menu(&mut self, menu: Menu, at: Point<Pixels>, cx: &mut Context<Self>) {
        self.menu = Some((menu, at));
        cx.notify();
    }

    pub(crate) fn leave_menu(&mut self) {
        self.menu = None;
    }

    fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        parts::copy(text, cx);
        self.menu = None;
        cx.notify();
    }

    fn message(
        &self,
        ix: usize,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (Some(message), Some(dress)) = (self.conversation.messages.get(ix), self.dress.get(ix))
        else {
            return div().into_any_element();
        };
        let touch = cx.global::<Host>().touch;
        let (size, line) = parts::text_size(cx);
        let picture = if touch { 30. } else { 28. };
        let content = match &message.content {
            Content::Text(text) => {
                let color = |c| HighlightStyle { color: Some(c), ..Default::default() };
                let mut layers: Vec<_> =
                    links(text).into_iter().map(|link| (link, color(theme.accent))).collect();
                if let Some(range) = self.selected_in(ix) {
                    let mark =
                        HighlightStyle { background_color: Some(theme.mark), ..Default::default() };
                    layers.push((range, mark));
                }
                let styled = StyledText::new(text.clone()).with_highlights(highlights(&layers));
                div()
                    .cursor(CursorStyle::IBeam)
                    .when(right_to_left(text), |d| d.text_right())
                    .child(Body { ix, text: styled, rows: self.rows.clone() })
            }
            Content::File(file) => div().child(self.file(ix, message, file, theme, window, cx)),
            other => div().text_color(theme.low).child(shown(other).to_string()),
        };
        let head = dress.head.then(|| {
            div()
                .flex()
                .items_baseline()
                .gap(px(8.))
                .child(div().font_weight(FontWeight::SEMIBOLD).child(message.author.clone()))
                .child(div().text_size(px(12.)).text_color(theme.low).child(clock(message.at_ms)))
        });
        let row = div()
            .id(("message", ix))
            .debug_selector(move || format!("message {ix}"))
            .group("message")
            .role(Role::Article)
            .aria_label(format!(
                "{}, {}: {}",
                message.author,
                clock(message.at_ms),
                shown(&message.content)
            ))
            .relative()
            .flex()
            .gap(px(12.))
            .px(px(10.))
            .py(px(if dress.head { 6. } else { 2. }))
            .rounded(px(8.))
            .when(self.marked.as_ref().is_some_and(|(id, _)| *id == message.id), |d| {
                d.bg(theme.mark.opacity(0.6))
            })
            .when(self.is_pinned(message.id), |d| {
                // Beside the text, so nothing moves.
                let pin = parts::icon("pin", 11., theme.low).absolute();
                d.child(pin.right(px(-1.)).top(px(if dress.head { 11. } else { 8. })))
            })
            .child(if dress.head {
                parts::avatar(&message.author, picture)
            } else {
                div().flex_none().w(px(picture))
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .text_size(size)
                    .line_height(line)
                    .children(head)
                    .child(content)
                    .children(dress.state.map(|state| {
                        // It keeps its place, so nothing jumps when the text appears.
                        // A file says more about its way than its message.
                        let going = matches!(&message.content, Content::File(f) if f.out.is_some());
                        let hidden =
                            going || (self.fresh.is_some() && state != Delivery::Delivered);
                        delivery(state, &self.conversation, theme).when(hidden, |d| d.invisible())
                    })),
            )
            .when(!touch, |d| {
                let open = cx.listener(move |this, event: &ClickEvent, _, cx| {
                    this.open_menu(Menu::Message(ix), event.position(), cx);
                });
                d.hover(|d| d.bg(theme.sel.opacity(0.5)))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                            this.open_menu(Menu::Message(ix), event.position, cx);
                        }),
                    )
                    .child(more(theme).on_click(open))
            });
        div()
            .w_full()
            .px(px(if self.narrow { 6. } else { 14. }))
            .when(ix + 1 == self.dress.len(), |d| d.pb(px(10.)))
            .children(dress.day.clone().map(|day| {
                let line = || div().flex_1().h(px(1.)).bg(theme.line);
                div()
                    .py(px(14.))
                    .px(px(10.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .text_size(px(12.))
                    .line_height(px(16.))
                    .text_color(theme.low)
                    .child(line())
                    .child(day)
                    .child(line())
            }))
            .child(row)
            .into_any_element()
    }

    fn header(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let touch = cx.global::<Host>().touch;
        let name = self.conversation.name.clone();
        let host = cx.global::<Host>();
        let (here, id) = (self.conversation.here, self.conversation.id);
        let busy = host.call.as_ref().is_some_and(|call| !call.over());
        let mine = call_with(id, cx).cloned();
        let live = mine.as_ref().is_some_and(|call| !call.over());
        let call = host.calls.clone().filter(|_| here && !busy).map(|act| {
            parts::icon_button("phone", "Call", theme, cx)
                .on_click(move |_, _, cx| act(CallAction::Start(id), cx))
        });
        let size = if touch { 42. } else { 32. };
        let buttons = mine.as_ref().map(|call| call.buttons(size, true, theme)).unwrap_or_default();
        let picture = if touch { 30. } else { 22. };
        let notes = self.conversation.notes;
        let status = match (&mine, here, self.conversation.route) {
            _ if notes => "Only you can see this".into(),
            (Some(call), ..) => call.status(),
            (None, false, _) => "Not here now".into(),
            (None, true, None) => "Here now".into(),
            (None, true, Some(Route::Direct)) => "Here now · Direct".into(),
            (None, true, Some(Route::Relay)) => "Here now · Relay".into(),
        };
        let find = self.find_buttons(theme, cx);
        let color = mine.as_ref().map_or(theme.low, |call| call.color(theme));
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(8.))
            .min_h(px(46.))
            .px(px(if self.narrow { 6. } else { 18. }))
            .py(px(4.))
            .border_b_1()
            .border_color(theme.line)
            .when(self.narrow, |d| {
                d.child(
                    parts::icon_button("back", "Back", theme, cx)
                        .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Back))),
                )
            })
            // The ring has its place always, so nothing moves when a call begins.
            .child(
                div()
                    .flex_none()
                    .p(px(2.))
                    .border_2()
                    .border_color(if live { theme.live } else { gpui::transparent_black() })
                    .rounded_full()
                    .child(if notes {
                        parts::note_picture(picture, theme)
                    } else {
                        parts::avatar(&name, picture)
                    }),
            )
            .child(
                self.title_button(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .map(|d| if touch { d.flex_col() } else { d.items_baseline().gap(px(8.)) })
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .id("title")
                                        .role(Role::Heading)
                                        .aria_level(1)
                                        .aria_label(name.clone())
                                        .truncate()
                                        .text_size(px(if touch { 16. } else { 13. }))
                                        .line_height(px(20.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(name),
                                )
                                .children(self.pin_count(theme, cx)),
                        )
                        .child(
                            div()
                                .map(|d| if touch { d.truncate() } else { d.flex_none() })
                                .text_size(px(if touch { 13. } else { 12. }))
                                .line_height(px(18.))
                                .text_color(color)
                                .child(status),
                        ),
                    cx,
                ),
            )
            // The buttons of a call need the room on a phone.
            .when(!(touch && live), |d| d.children(find))
            .children(call)
            .children(buttons)
    }

    fn composer_box(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let touch = cx.global::<Host>().touch;
        let ready = !self.composer.read(cx).is_blank() || self.has_chosen_files();
        let plus = self.plus(theme, cx);
        let alone = plus.is_none();
        let send = div()
            .id("send")
            .role(Role::Button)
            .aria_label("Send")
            .debug_selector(|| "Send".into())
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .size(px(if touch { 44. } else { 32. }))
            .rounded(px(if touch { 22. } else { 7. }))
            .bg(if ready { theme.btn } else { theme.sel })
            .cursor_pointer()
            // Keep the focus, and so the phone's keyboard, in the box.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)))
            .child(parts::icon(
                "send",
                if touch { 19. } else { 15. },
                if ready { theme.btn_text } else { theme.low },
            ));
        div()
            .flex_none()
            .map(|d| {
                if self.narrow {
                    d.px(px(10.)).py(px(4.))
                } else {
                    d.px(px(16.)).pb(px(16.)).pt(px(4.))
                }
            })
            .child(
                div()
                    .w_full()
                    .bg(theme.up)
                    .border_1()
                    .border_color(theme.line)
                    // A phone's screen is round, so one line is a pill there.
                    .rounded(px(if touch { 27. } else { 10. }))
                    .children(self.chips(theme, cx))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .p(px(4.))
                            .children(plus)
                            .child(
                                parts::field(&self.composer, if touch { 10. } else { 5. }, theme)
                                    .debug_selector(|| "composer".into())
                                    .flex_1()
                                    .min_w_0()
                                    .border_0()
                                    .px(px(8.))
                                    .when(alone, |d| d.pl(px(if touch { 14. } else { 10. }))),
                            )
                            .child(send),
                    ),
            )
    }

    fn menu(
        &self,
        menu: Menu,
        at: Point<Pixels>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut items = Vec::new();
        let mut copy = |label, text: Option<String>, cx: &mut Context<Self>| {
            if let Some(text) = text {
                items.push(
                    parts::menu_item(label, theme)
                        .on_click(cx.listener(move |this, _, _, cx| this.copy(text.clone(), cx))),
                );
            }
        };
        match menu {
            Menu::Message(ix) => {
                copy("Copy", self.selected_text(), cx);
                copy("Copy message", self.body(ix).map(String::from), cx);
                if let Some(message) = self.conversation.messages.get(ix)
                    && let Content::File(file) = &message.content
                    && file.state == FileState::Here
                {
                    let (id, file) = (message.id, file.clone());
                    let save = parts::menu_item("Save", theme);
                    items.push(save.on_click(cx.listener(move |this, _, _, cx| {
                        this.menu = None;
                        this.save_file(id, &file, cx);
                    })));
                }
                let message = self.conversation.messages.get(ix);
                items.extend(message.and_then(|message| self.pin_item(message, theme, cx)));
                if let Some(message) = message
                    && message.mine
                    && message.content != Content::Deleted
                {
                    let ask = Menu::Delete(message.id);
                    items.push(
                        parts::menu_item("Delete", theme).on_click(
                            cx.listener(move |this, _, _, cx| this.open_menu(ask, at, cx)),
                        ),
                    );
                }
            }
            Menu::Delete(message) => {
                items.push(
                    parts::menu_item("Delete for everyone", theme)
                        .text_color(theme.accent)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let conversation = this.conversation.id;
                            this.handle.send(Command::Delete { conversation, message });
                            this.menu = None;
                            cx.notify();
                        })),
                );
                items.push(parts::menu_item("Keep it", theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.menu = None;
                        cx.notify();
                    },
                )));
            }
        }
        deferred(
            anchored()
                .anchor(Anchor::BottomLeft)
                .position(at - point(px(80.), px(28.)))
                .snap_to_window_with_margin(px(8.))
                .child(parts::menu(theme).children(items)),
        )
    }
}

impl Render for ConversationView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::new(window, cx);
        self.rows.borrow_mut().clear();
        self.boxes.borrow_mut().clear();
        let at_end = self.list.is_following_tail();
        self.lower_soon(window, cx);
        if self.conversation.unread > 0 && window.is_window_active() && at_end {
            self.handle.send(Command::MarkRead(self.conversation.id));
        }

        let view = cx.entity();
        let messages = list(self.list.clone(), move |ix, window, cx| {
            view.update(cx, |this, cx| this.message(ix, theme, window, cx))
        })
        .size_full();
        // These must see events outside the list too.
        let list_bounds = Rc::new(Cell::new(Bounds::default()));
        let view = cx.entity();
        let pointer = canvas(
            {
                let bounds = list_bounds.clone();
                move |b, _, _| bounds.set(b)
            },
            move |_, _, window, _| {
                let this = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        this.update(cx, |this, cx| this.mouse_move(event, cx));
                    }
                });
                let this = view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        this.update(cx, |this, cx| this.mouse_up(event, cx));
                    }
                });
                window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble
                        && list_bounds.get().contains(&event.start_position)
                    {
                        view.update(cx, |this, cx| this.long_press(event, window, cx));
                    }
                });
            },
        )
        .absolute()
        .size_full();

        let to_end = (!at_end && !self.dress.is_empty()).then(|| {
            parts::icon_button("down", "Go to the newest message", theme, cx)
                .absolute()
                .right(px(16.))
                .bottom(px(12.))
                .rounded_full()
                .bg(theme.up)
                .border_1()
                .border_color(theme.line)
                .shadow_md()
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.list.set_follow_mode(FollowMode::Tail);
                    cx.notify();
                }))
        });
        let empty = self.dress.is_empty().then(|| {
            let hello = if self.conversation.notes {
                "Write yourself a note. All your devices get it.".into()
            } else {
                format!("Say hello to {}.", self.conversation.name)
            };
            div()
                .absolute()
                .size_full()
                .flex()
                .flex_col()
                .justify_center()
                .px(px(24.))
                .text_center()
                .child(
                    parts::small(hello, theme.low, cx).w_full().debug_selector(|| "hello".into()),
                )
        });

        div()
            .size_full()
            .flex()
            .flex_col()
            .on_drop(cx.listener(|_, paths: &ExternalPaths, _, cx| {
                if let Some(files) = cx.global::<Host>().files.clone() {
                    files.dropped(paths.paths(), cx);
                }
            }))
            .on_action(cx.listener(|this, _: &text_box::Copy, _, cx| {
                if let Some(text) = this.selected_text() {
                    this.copy(text, cx);
                }
            }))
            .child(self.header(theme, cx))
            .child(
                div()
                    .id("messages")
                    .role(Role::Log)
                    .aria_label("Messages")
                    .debug_selector(|| "messages".into())
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .child(pointer)
                    .children(empty)
                    .child(messages)
                    .children(to_end),
            )
            .child(self.composer_box(theme, cx))
            .children(self.menu.map(|(menu, at)| self.menu(menu, at, theme, cx)))
    }
}

fn body(message: &Message) -> Option<&str> {
    match &message.content {
        Content::Text(text) => Some(text),
        _ => None,
    }
}

/// What stands for a message in the list, on screen and for screen readers.
pub fn shown(content: &Content) -> &str {
    match content {
        Content::Text(text) => text,
        Content::File(file) if is_image(file) => "Photo",
        Content::File(file) => &file.name,
        Content::Deleted => "Message deleted",
        Content::Locked => "Still locked. Its key has not arrived yet.",
        Content::Unknown => "This message needs a newer version of loft.",
    }
}

const FRESH: Duration = Duration::from_secs(4);

fn dress(messages: &[Message]) -> Vec<Dress> {
    // Only the newest one shows its state, so there is one line and it moves only with a message.
    let newest = messages
        .iter()
        .rposition(|message| message.delivery.is_some() && message.content != Content::Deleted);
    let mut last_day = String::new();
    let mut previous: Option<&Message> = None;
    messages
        .iter()
        .enumerate()
        .map(|(ix, message)| {
            let state = message.delivery.filter(|_| Some(ix) == newest);
            let today = day(message.at_ms);
            let new_day = (today != last_day).then(|| today.clone());
            last_day = today;
            let head = new_day.is_some()
                || previous.is_none_or(|p| {
                    p.mine != message.mine
                        || p.author != message.author
                        || message.at_ms.abs_diff(p.at_ms) > TOGETHER_MS
                });
            previous = Some(message);
            Dress { day: new_day, head, state }
        })
        .collect()
}

/// What the message box is called.
fn box_name(conversation: &Conversation) -> String {
    if conversation.notes {
        "Write a note".into()
    } else {
        format!("Message {}", conversation.name)
    }
}

fn delivery(state: Delivery, conversation: &Conversation, theme: Theme) -> Div {
    let name = &conversation.name;
    let (icon, text) = match state {
        Delivery::Waiting if conversation.notes => ("clock", "Only on this device".to_string()),
        Delivery::InAttic if conversation.notes => ("attic", "In your attic".to_string()),
        Delivery::Delivered if conversation.notes => {
            ("check", "On another device of yours".to_string())
        }
        Delivery::Waiting => ("clock", "Waiting on this device".to_string()),
        Delivery::InAttic => ("attic", format!("In the attic until {name} is back")),
        Delivery::Delivered => ("check", "Delivered".to_string()),
    };
    div()
        .flex()
        .items_center()
        .gap(px(6.))
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(theme.low)
        .child(parts::icon(icon, 13., theme.low))
        .child(text)
}

/// Appears on a message under the mouse.
fn more(theme: Theme) -> Stateful<Div> {
    div()
        .id("more")
        .role(Role::Button)
        .aria_label("More")
        .absolute()
        .right(px(8.))
        .top(px(-8.))
        .size(px(26.))
        .rounded(px(6.))
        .flex()
        .items_center()
        .justify_center()
        .bg(theme.up)
        .border_1()
        .border_color(theme.line)
        .invisible()
        .group_hover("message", |d| d.visible())
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(parts::icon("dots", 15., theme.mid))
}

/// The text of a message. It reports its layout when it is really on screen: the list also lays
/// out messages that it does not show.
struct Body {
    ix: usize,
    text: StyledText,
    rows: Rows,
}

impl Element for Body {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.text.request_layout(id, inspector, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.text.prepaint(id, inspector, bounds, state, window, cx);
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.rows.borrow_mut().push((self.ix, self.text.layout().clone()));
        self.text.paint(id, inspector, bounds, state, prepaint, window, cx);
    }
}

#[cfg(test)]
mod tests {
    use loft_client::Delivery::*;

    use super::*;

    fn message(n: u8, mine: bool, minute: u64, delivery: Option<Delivery>) -> Message {
        Message {
            id: MessageId([n; 32]),
            author: if mine { "Sam" } else { "Kim" }.into(),
            mine,
            at_ms: 43_200_000 + minute * 60_000,
            content: Content::Text("x".into()),
            delivery,
        }
    }

    #[test]
    fn dresses_messages_by_their_neighbours() {
        let dress = dress(&[
            message(1, true, 0, Some(Delivered)),
            message(2, true, 1, Some(Delivered)),
            message(3, false, 2, None),
            message(4, true, 3, Some(InAttic)),
            message(5, true, 10, Some(Waiting)),
            message(6, true, 11, Some(Waiting)),
        ]);
        let states: Vec<_> = dress.iter().map(|d| d.state).collect();
        assert_eq!(states, [None, None, None, None, None, Some(Waiting)]);
        let heads: Vec<_> = dress.iter().map(|d| d.head).collect();
        assert_eq!(heads, [true, false, true, true, true, false]);
        assert_eq!(dress.iter().filter(|d| d.day.is_some()).count(), 1);
    }
}
