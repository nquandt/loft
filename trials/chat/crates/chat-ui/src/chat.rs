use crate::{
    Env, bench,
    composer::{self, Composer},
    data::{self, Message},
    highlights,
    theme::{Theme, hue},
    word_at,
};
use gpui::{
    App, Bounds, ClipboardItem, ClipboardKind, Context, CursorStyle, DispatchPhase, Div, Element,
    ElementId, Entity, FocusHandle, FollowMode, FontWeight, GlobalElementId, HighlightStyle,
    InspectorElementId, LayoutId, ListAlignment, ListState, LongPressEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, Role, SharedString, Stateful,
    StyledText, TextLayout, TouchPhase, Window, canvas, div, list, prelude::*, px, relative, svg,
};
use std::{cell::RefCell, ops::Range, rc::Rc};

/// The height that iOS blurs below the status bar.
const BLURRED_STRIP: f32 = 30.;

/// A place in the conversation: message index, then byte offset in its text.
type Place = (usize, usize);

/// The message texts on screen, for finding the text under a pointer.
type Rows = Rc<RefCell<Vec<(usize, TextLayout)>>>;

#[derive(Clone, Copy, PartialEq)]
enum Menu {
    Message(usize),
    Composer,
}

pub struct Chat {
    pub list: ListState,
    pub messages: Vec<Message>,
    composer: Entity<Composer>,
    focus: FocusHandle,
    rows: Rows,
    /// Anchor and head of the selected message text.
    selection: Option<(Place, Place)>,
    selecting: bool,
    menu: Option<(Menu, Point<Pixels>)>,
    copied: usize,
}

impl Chat {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let messages = data::generate(data::COUNT);
        // Heights are measured when a message first comes near the screen; the hint keeps the
        // position in the whole list about right until then.
        let list = ListState::new(messages.len(), ListAlignment::Bottom, px(600.))
            .with_uniform_item_height(px(64.));
        list.set_follow_mode(FollowMode::Tail);
        let composer = cx.new(|cx| Composer::new("Message clips", window, cx));
        let focus = cx.focus_handle();
        if cx.global::<Env>().touch {
            focus.focus(window, cx);
        } else {
            composer.read(cx).focus.clone().focus(window, cx);
        }
        cx.observe_window_appearance(window, |_, _, cx| cx.notify()).detach();
        let weak = cx.weak_entity();
        list.set_scroll_handler(move |_, _, cx| {
            weak.update(cx, |this, cx| {
                this.menu = None;
                cx.notify();
            })
            .ok();
        });
        Self {
            list,
            messages,
            composer,
            focus,
            rows: Rows::default(),
            selection: None,
            selecting: false,
            menu: None,
            copied: 0,
        }
    }

    pub fn start_bench(this: &Entity<Self>, frames: usize, step: f32, window: &mut Window) {
        bench::start(this.clone(), frames, step, window);
    }

    /// The state as JSON: a canvas has no DOM that a browser test could read.
    pub fn snapshot(&self, cx: &App) -> String {
        let c = self.composer.read(cx);
        let (menu, x, y) = match self.menu {
            Some((Menu::Message(ix), at)) => {
                (format!("message {ix}"), at.x.as_f32(), at.y.as_f32())
            }
            Some((Menu::Composer, at)) => ("composer".into(), at.x.as_f32(), at.y.as_f32()),
            None => (String::new(), 0., 0.),
        };
        let caret = [c.selection.start, c.selection.end];
        let marked =
            c.marked.as_ref().map_or("null".into(), |r| format!("[{},{}]", r.start, r.end));
        let last = self.messages.last().map_or("", |m| &m.body);
        let top = self.list.logical_scroll_top();
        format!(
            r#"{{"text":{},"selection":{caret:?},"marked":{marked},"count":{},"last":{},"selected":{},"menu":{},"menuAt":[{x},{y}],"top":{},"topOffset":{},"atEnd":{},"copied":{}}}"#,
            json(&c.text),
            self.messages.len(),
            json(last),
            json(&self.selected_text().unwrap_or_default()),
            json(&menu),
            top.item_ix,
            top.offset_in_item.as_f32(),
            self.list.is_following_tail(),
            self.copied,
        )
    }

    fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.update(cx, |c, cx| {
            if c.text.trim().is_empty() { String::new() } else { c.take(window, cx) }
        });
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let at = self.messages.len();
        self.messages.push(Message::new("Sam", "now".into(), text.to_string()));
        self.list.splice(at..at, 1);
        self.list.set_follow_mode(FollowMode::Tail);
        self.selection = None;
        cx.notify();
    }

    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let (start, end) = (a.min(b), a.max(b));
        if start == end {
            return None;
        }
        let parts: Vec<&str> = (start.0..=end.0)
            .map(|ix| {
                let body = &self.messages[ix].body;
                let from = if ix == start.0 { start.1 } else { 0 };
                let to = if ix == end.0 { end.1 } else { body.len() };
                &body[from..to]
            })
            .collect();
        Some(parts.join("\n"))
    }

    /// The selected part of one message.
    fn selected_in(&self, ix: usize) -> Option<Range<usize>> {
        let (a, b) = self.selection?;
        let (start, end) = (a.min(b), a.max(b));
        if ix < start.0 || ix > end.0 {
            return None;
        }
        let from = if ix == start.0 { start.1 } else { 0 };
        let to = if ix == end.0 { end.1 } else { self.messages[ix].body.len() };
        (from < to).then_some(from..to)
    }

    fn copy(&mut self, text: String, cx: &mut Context<Self>) {
        cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
        self.copied += 1;
        self.menu = None;
        cx.notify();
    }

    /// The text place nearest to a pointer, and whether the pointer is on a message's text.
    fn place(&self, at: Point<Pixels>) -> Option<(Place, bool)> {
        let rows = self.rows.borrow();
        let (ix, layout) = rows.iter().min_by(|(_, a), (_, b)| {
            let far = |l: &TextLayout| {
                let b = l.bounds();
                (b.top() - at.y).max(at.y - b.bottom()).max(px(0.)).as_f32()
            };
            far(a).total_cmp(&far(b))
        })?;
        let body = &self.messages[*ix].body;
        let mut offset =
            layout.index_for_position(at).unwrap_or_else(|nearest| nearest).min(body.len());
        while !body.is_char_boundary(offset) {
            offset -= 1;
        }
        Some(((*ix, offset), layout.bounds().contains(&at)))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.menu = None;
        self.selection = None;
        if let Some(((ix, at), _)) = self.place(event.position) {
            self.selecting = true;
            let body = &self.messages[ix].body;
            let range = match event.click_count {
                2 => word_at(body, at),
                3.. => 0..body.len(),
                _ => at..at,
            };
            self.selection = Some(((ix, range.start), (ix, range.end)));
        }
        cx.notify();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.pressed_button != Some(MouseButton::Left) {
            return;
        }
        if self.selecting
            && let Some((head, _)) = self.place(event.position)
            && let Some((anchor, old)) = self.selection
            && head != old
        {
            self.selection = Some((anchor, head));
            cx.notify();
        }
        self.composer.update(cx, |c, cx| c.mouse_move(event.position, window, cx));
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        self.composer.update(cx, |c, _| c.mouse_up());
        if !std::mem::take(&mut self.selecting)
            || event.click_count > 1
            || self.selected_text().is_some()
        {
            return;
        }
        self.selection = None;
        cx.notify();
        if let Some(((ix, at), true)) = self.place(event.position) {
            let message = &self.messages[ix];
            if let Some(link) = message.links.iter().find(|link| link.contains(&at)) {
                cx.open_url(&message.body[link.clone()]);
            }
        }
    }

    /// A finger held on a message selects the word; moving it extends; lifting it offers Copy.
    fn long_press(
        &mut self,
        event: &LongPressEvent,
        list: Bounds<Pixels>,
        input: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event.phase {
            TouchPhase::Started if list.contains(&event.start_position) => {
                let Some(((ix, at), _)) = self.place(event.start_position) else { return };
                let word = word_at(&self.messages[ix].body, at);
                self.selection = Some(((ix, word.start), (ix, word.end)));
                self.menu = None;
                self.selecting = true;
            }
            TouchPhase::Started if input.contains(&event.start_position) => {
                self.composer.update(cx, |c, cx| {
                    c.focus.clone().focus(window, cx);
                    c.select_word_at(event.start_position, window, cx);
                });
                self.selecting = false;
                self.menu = Some((Menu::Composer, event.start_position));
            }
            TouchPhase::Started => return,
            TouchPhase::Moved if self.selecting => {
                let moved = event.position - event.start_position;
                if moved.magnitude() > 12.
                    && let (Some((head, _)), Some((anchor, _))) =
                        (self.place(event.position), self.selection)
                {
                    self.selection = Some((anchor, head));
                }
            }
            TouchPhase::Ended if self.selecting => {
                self.selecting = false;
                if let Some((anchor, _)) = self.selection {
                    self.menu = Some((Menu::Message(anchor.0), event.position));
                }
            }
            TouchPhase::Cancelled => {
                self.selecting = false;
                self.menu = None;
            }
            _ => {}
        }
        if event.phase == TouchPhase::Started {
            window.capture_long_press(&cx.entity());
        }
        window.prevent_default();
        cx.notify();
    }

    fn message(&self, ix: usize, wide: bool, theme: Theme) -> gpui::AnyElement {
        let message = &self.messages[ix];
        let size = if wide { 14. } else { 16. };
        let mut layers = Vec::new();
        for link in &message.links {
            layers.push((
                link.clone(),
                HighlightStyle { color: Some(theme.accent), ..Default::default() },
            ));
        }
        if let Some(range) = self.selected_in(ix) {
            layers.push((
                range,
                HighlightStyle { background_color: Some(theme.mark), ..Default::default() },
            ));
        }
        let text = StyledText::new(message.body.clone()).with_highlights(highlights(&layers));
        div()
            .w_full()
            .px(px(if wide { 14. } else { 8. }))
            .child(
                div()
                    .id(("message", ix))
                    .role(Role::Article)
                    .aria_label(format!("{}, {}: {}", message.author, message.time, message.body))
                    .flex()
                    .gap(px(12.))
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .when(wide, |d| d.hover(|d| d.bg(theme.sel.opacity(0.5))))
                    .child(avatar(message.author, if wide { 28. } else { 30. }))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .text_size(px(size))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(message.author),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme.low)
                                            .child(message.time.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(size))
                                    .line_height(relative(1.55))
                                    .cursor(CursorStyle::IBeam)
                                    .when(right_to_left(&message.body), |d| d.text_right())
                                    .child(Body { ix, text, rows: self.rows.clone() }),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn sidebar(&self, theme: Theme) -> impl IntoElement {
        let row = |icon: gpui::AnyElement, name: &str, selected: bool, unread: Option<u32>| {
            div()
                .flex()
                .items_center()
                .gap(px(9.))
                .h(px(30.))
                .px(px(8.))
                .rounded(px(6.))
                .text_size(px(13.))
                .text_color(if selected || unread.is_some() { theme.ink } else { theme.mid })
                .when(selected || unread.is_some(), |d| d.font_weight(FontWeight::MEDIUM))
                .when(selected, |d| d.bg(theme.sel))
                .child(icon)
                .child(div().flex_1().child(name.to_string()))
                .children(unread.map(|n| {
                    div()
                        .text_size(px(12.))
                        .text_color(theme.accent)
                        .font_weight(FontWeight::MEDIUM)
                        .child(n.to_string())
                }))
        };
        let sign = |name: &'static str| icon(name, 15., theme.low).into_any_element();
        let person = |name: &'static str| avatar(name, 16.).into_any_element();
        let head = |mark: Option<(&str, u32)>, label: &str| {
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .h(px(30.))
                .px(px(8.))
                .text_size(px(12.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.mid)
                .children(mark.map(|(letter, color)| {
                    div()
                        .size(px(16.))
                        .rounded(px(4.))
                        .bg(gpui::rgb(color))
                        .text_color(gpui::white())
                        .text_size(px(10.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(letter.to_string())
                }))
                .child(div().flex_1().child(label.to_string()))
                .child(icon("down", 12., theme.low))
        };
        let section = || div().flex().flex_col().gap(px(1.));
        div()
            .w(px(236.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(16.))
            .px(px(10.))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .pl(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("chat"),
                    )
                    .child(icon_button("search", "Search", 30., 16., theme))
                    .child(icon_button("edit", "New conversation", 30., 16., theme)),
            )
            .child(section().child(row(sign("inbox"), "Unread", false, Some(7))).child(row(
                sign("file"),
                "Files and links",
                false,
                None,
            )))
            .child(
                section()
                    .child(head(None, "People"))
                    .child(row(person("Alex"), "Alex", false, Some(1)))
                    .child(row(person("Kim"), "Kim", false, None))
                    .child(row(person("Robin"), "Robin, Priya", false, None)),
            )
            .child(
                section()
                    .child(head(Some(("N", 0x3D4FA8)), "Night Shift"))
                    .child(row(sign("hash"), "general", false, None))
                    .child(row(sign("hash"), "clips", true, None))
                    .child(row(sign("hash"), "builds", false, None))
                    .child(row(sign("speaker"), "Lounge", false, None)),
            )
            .child(
                section()
                    .child(head(Some(("B", 0x1F7A5C)), "Basement Band"))
                    .child(row(sign("hash"), "setlist", false, Some(2)))
                    .child(row(sign("hash"), "recordings", false, None))
                    .child(row(sign("speaker"), "Practice", false, None)),
            )
            .child(
                div()
                    .mt_auto()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .pl(px(8.))
                    .child(avatar("Sam", 22.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child("Sam"),
                    )
                    .child(icon_button("gear", "Settings", 30., 16., theme)),
            )
    }

    fn header(&self, wide: bool, blurred_top: bool, theme: Theme) -> Div {
        let bar = div().flex().flex_none().items_center().border_b_1().border_color(theme.line);
        if wide {
            bar.gap(px(8.))
                .h(px(46.))
                .pl(px(18.))
                .pr(px(10.))
                .text_size(px(13.))
                .child(div().text_color(theme.low).child("Night Shift"))
                .child(icon("right", 12., theme.low))
                .child(div().flex_1().font_weight(FontWeight::SEMIBOLD).child("clips"))
                .child(icon_button("phone", "Call", 30., 16., theme))
                .child(icon_button("screen", "Share your screen", 30., 16., theme))
                .child(icon_button("side", "Details", 30., 16., theme))
        } else {
            bar.px(px(6.))
                .py(px(4.))
                .when(blurred_top, |d| d.pt(px(4. + BLURRED_STRIP)))
                .child(icon_button("back", "Back", 44., 22., theme))
                .child(
                    div()
                        .flex_1()
                        .child(
                            div()
                                .text_size(px(16.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("clips"),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(theme.low)
                                .child("Night Shift, 6 of 9 here"),
                        ),
                )
                .child(icon_button("phone", "Call", 44., 20., theme))
                .child(icon_button("dots", "More", 44., 20., theme))
        }
    }

    fn composer_box(&self, wide: bool, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let composer = self.composer.clone();
        let line = px(if wide { 22. } else { 24. });
        let field = div()
            .id("composer-text")
            .flex_1()
            .min_w_0()
            .min_h(line)
            .max_h(line * 6.)
            .overflow_y_scroll()
            .track_scroll(&self.composer.read(cx).scroll)
            .text_size(px(if wide { 14. } else { 16. }))
            .line_height(line)
            .child(self.composer.clone());
        let send = div()
            .id("send")
            .role(Role::Button)
            .aria_label("Send")
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .rounded(px(if wide { 6. } else { 8. }))
            .bg(theme.btn)
            .text_color(theme.btn_text)
            .cursor_pointer()
            // Keep the focus (and so the phone's keyboard) in the box.
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .on_click(cx.listener(|this, _, window, cx| this.send(window, cx)));
        let shell = div()
            .id("composer")
            .key_context("Composer")
            .role(Role::MultilineTextInput)
            .aria_label("Message clips")
            .aria_value(self.composer.read(cx).text.clone())
            .track_focus(&self.composer.read(cx).focus)
            .cursor(CursorStyle::IBeam)
            .bg(theme.up)
            .border_1()
            .border_color(theme.line)
            .rounded(px(10.))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.selection = None;
                    this.menu = None;
                    this.composer.update(cx, |c, cx| {
                        c.focus.clone().focus(window, cx);
                        c.mouse_down(
                            event.position,
                            event.click_count,
                            event.modifiers.shift,
                            window,
                            cx,
                        );
                    });
                    // Also brings back a keyboard that the user closed, for a tap beside the text.
                    window.request_virtual_keyboard();
                    cx.notify();
                }),
            );
        let shell = Composer::actions(&composer, shell)
            .on_action(cx.listener(|this, _: &composer::Send, window, cx| this.send(window, cx)));
        if wide {
            shell
                .flex()
                .flex_col()
                .gap(px(8.))
                .pt(px(10.))
                .pl(px(14.))
                .pr(px(8.))
                .pb(px(8.))
                .child(field)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .ml(px(-6.))
                        .child(icon_button("clip", "Attach a file", 30., 16., theme))
                        .child(icon_button("smile", "Emoji", 30., 16., theme))
                        .child(icon_button("timer", "Make it disappear", 30., 16., theme))
                        .child(div().flex_1())
                        .child(
                            send.h(px(28.))
                                .px(px(12.))
                                .text_size(px(13.))
                                .font_weight(FontWeight::MEDIUM)
                                .child("Send"),
                        ),
                )
        } else {
            shell
                .flex()
                .items_end()
                .p(px(4.))
                .child(icon_button("plus", "Add a file", 44., 20., theme))
                .child(div().flex_1().min_w_0().py(px(10.)).child(field))
                .child(send.size(px(44.)).child(icon("send", 19., theme.btn_text)))
        }
    }

    fn menu(
        &self,
        menu: Menu,
        at: Point<Pixels>,
        area: Bounds<Pixels>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let item = |label: &'static str| {
            div()
                .id(label)
                .role(Role::MenuItem)
                .aria_label(label)
                .h(px(44.))
                .px(px(14.))
                .flex()
                .items_center()
                .whitespace_nowrap()
                .text_size(px(15.))
                .cursor_pointer()
                .active(|d| d.bg(theme.sel))
                .child(label)
        };
        let items = match menu {
            Menu::Message(ix) => vec![
                item("Copy").on_click(cx.listener(|this, _, _, cx| {
                    if let Some(text) = this.selected_text() {
                        this.copy(text, cx);
                    }
                })),
                item("Copy message").on_click(cx.listener(move |this, _, _, cx| {
                    let text = this.messages[ix].body.to_string();
                    this.copy(text, cx);
                })),
            ],
            Menu::Composer => {
                let on = |label: &'static str, run: fn(&mut Composer, &mut Window, &mut Context<Composer>)| {
                    item(label).on_click(cx.listener(move |this, _, window, cx| {
                        this.menu = None;
                        this.composer.update(cx, |c, cx| run(c, window, cx));
                        cx.notify();
                    }))
                };
                let mut items = vec![on("Paste", |c, w, cx| c.paste_clipboard(w, cx))];
                if self.composer.read(cx).selected_text().is_some() {
                    items.push(on("Copy", |c, _, cx| {
                        c.copy(cx);
                    }));
                    items.push(on("Cut", |c, w, cx| c.cut(w, cx)));
                }
                if !self.composer.read(cx).text.is_empty() {
                    items.push(on("Select all", |c, w, cx| c.select(0..c.text.len(), w, cx)));
                }
                items
            }
        };
        let width = px(match menu {
            Menu::Message(_) => 200.,
            Menu::Composer => 270.,
        });
        let left = (at.x - width / 2.).min(area.right() - width - px(8.)).max(area.left() + px(8.));
        let above = at.y - px(76.);
        let top = if above > area.top() + px(8.) { above } else { at.y + px(28.) };
        div()
            .absolute()
            .left(left)
            .top(top)
            .flex()
            .occlude()
            .rounded(px(10.))
            .overflow_hidden()
            .bg(theme.up)
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .children(items)
    }
}

impl Render for Chat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::new(window.appearance());
        let touch = cx.global::<Env>().touch;
        // The part of the page that is not under the notch, the home bar or the keyboard.
        let area = window.fully_visible_bounds();
        let wide = area.size.width >= px(760.);
        self.rows.borrow_mut().clear();

        let view = cx.entity();
        let messages =
            list(self.list.clone(), move |ix, _, cx| view.read(cx).message(ix, wide, theme))
                .size_full();
        let view = cx.entity();
        // Spots for the pointer handlers that must see events outside their own element.
        let list_bounds = Rc::new(std::cell::Cell::new(Bounds::default()));
        let track = canvas(
            {
                let b = list_bounds.clone();
                move |bounds, _, _| b.set(bounds)
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let composer_bounds = Rc::new(std::cell::Cell::new(Bounds::default()));
        let track_composer = canvas(
            {
                let b = composer_bounds.clone();
                move |bounds, _, _| b.set(bounds)
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full();
        let pointer = canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let entity = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble {
                        entity.update(cx, |this, cx| this.mouse_move(event, window, cx));
                    }
                });
                let entity = view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble {
                        entity.update(cx, |this, cx| this.mouse_up(event, window, cx));
                    }
                });
                let entity = view.clone();
                window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble {
                        entity.update(cx, |this, cx| {
                            this.long_press(
                                event,
                                list_bounds.get(),
                                composer_bounds.get(),
                                window,
                                cx,
                            )
                        });
                    }
                });
            },
        )
        .absolute()
        .size_full();

        let to_end = (!self.list.is_following_tail()).then(|| {
            div()
                .id("to-end")
                .role(Role::Button)
                .aria_label("Go to the newest message")
                .absolute()
                .right(px(16.))
                .bottom(px(12.))
                .size(px(if wide { 32. } else { 44. }))
                .rounded_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(theme.up)
                .border_1()
                .border_color(theme.line)
                .shadow_md()
                .cursor_pointer()
                .child(icon("down", 18., theme.ink))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.list.set_follow_mode(FollowMode::Tail);
                    cx.notify();
                }))
        });

        let conversation = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .child(self.header(
                wide,
                // Without a status bar (landscape) there is no strip.
                cx.global::<Env>().blurred_top && area.top() > px(0.),
                theme,
            ))
            .child(
                div()
                    .id("messages")
                    .role(Role::Log)
                    .aria_label("Messages")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
                    .child(track)
                    .child(messages)
                    .children(to_end),
            )
            .child(
                div()
                    .flex_none()
                    .relative()
                    .map(|d| {
                        if wide {
                            d.px(px(16.)).pb(px(16.)).pt(px(8.))
                        } else {
                            d.px(px(12.)).py(px(4.))
                        }
                    })
                    .child(track_composer)
                    .child(self.composer_box(wide, theme, cx)),
            );

        div()
            .id("chat")
            .key_context("Chat")
            // On a phone a tap on the messages takes the focus and so closes the keyboard.
            .when(touch, |d| d.track_focus(&self.focus))
            .on_action(cx.listener(|this, _: &composer::Copy, _, cx| {
                if !this.composer.read(cx).copy(cx)
                    && let Some(text) = this.selected_text()
                {
                    this.copy(text, cx);
                }
            }))
            .size_full()
            .relative()
            .bg(if wide { theme.bg } else { theme.pan })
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
                    .when(wide, |d| d.child(self.sidebar(theme)))
                    .child(if wide {
                        div().flex_1().min_w_0().h_full().py(px(8.)).pr(px(8.)).child(
                            div()
                                .size_full()
                                .flex()
                                .bg(theme.pan)
                                .border_1()
                                .border_color(theme.line)
                                .rounded(px(10.))
                                .overflow_hidden()
                                .child(conversation),
                        )
                    } else {
                        conversation
                    }),
            )
            .child(pointer)
            .children(self.menu.map(|(menu, at)| self.menu(menu, at, area, theme, cx)))
    }
}

fn icon(name: &str, size: f32, color: gpui::Hsla) -> gpui::Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

/// These buttons only show the design; the trial has nothing behind them.
fn icon_button(
    name: &'static str,
    label: &'static str,
    size: f32,
    glyph: f32,
    theme: Theme,
) -> Stateful<Div> {
    div()
        .id(label)
        .role(Role::Button)
        .aria_label(label)
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|d| d.bg(theme.sel))
        .child(icon(name, glyph, theme.mid))
}

fn avatar(name: &'static str, size: f32) -> Div {
    let (back, ink) = hue(name);
    div()
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded_full()
        .bg(back)
        .text_color(ink)
        .text_size(px((size * 0.42).round()))
        .line_height(px(size))
        .font_weight(FontWeight::SEMIBOLD)
        .child(&name[..1])
}

/// GPUI orders the letters of a line, but does not align a paragraph by its direction.
fn right_to_left(text: &str) -> bool {
    text.chars().find(|c| c.is_alphabetic()).is_some_and(
        |c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}'),
    )
}

fn json(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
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
