//! Finds a message: a page on a phone, a panel over the screen on a computer. Opened from a
//! conversation it looks only there, and shows the pinned messages until something is typed.

use std::{ops::Range, sync::Arc};

use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, FocusHandle, FontWeight, HighlightStyle,
    KeyDownEvent, MouseButton, Role, ScrollStrategy, SharedString, StyledText, Subscription,
    UniformListScrollHandle, Window, actions, black, div, prelude::*, px, uniform_list,
};
use loft_client::{
    Content, Conversation, ConversationId, Found, Message, MessageId, Search, Snapshot, Stage,
    matches,
};

use crate::{
    Host,
    app::{Loft, Place, WIDE},
    parts,
    text::{highlights, when},
    text_box::{self, BoxEvent, TextBox, Typing},
    theme::Theme,
};

actions!(search, [SearchHere, SearchAll]);

/// So much of a message is worth drawing in one line.
const LINE: usize = 200;

pub(crate) enum Event {
    Close,
    /// Shows a message in its conversation.
    Open(ConversationId, MessageId),
}

pub(crate) struct Finder {
    snapshot: Arc<Snapshot>,
    search: Search,
    query: Entity<TextBox>,
    /// The conversation that it was opened from.
    here: Option<ConversationId>,
    /// Looks in all conversations.
    everywhere: bool,
    /// What the list shows.
    found: Vec<Found>,
    /// For the arrow keys.
    chosen: usize,
    scroll: UniformListScrollHandle,
    focus: FocusHandle,
    _query: Subscription,
}

impl EventEmitter<Event> for Finder {}

impl Finder {
    /// `typing`: the person wants to write at once, and not to look at the pinned messages.
    pub fn new(
        snapshot: Arc<Snapshot>,
        here: Option<ConversationId>,
        typing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let query = cx.new(|cx| TextBox::new(Typing::Search, "", window, cx));
        let events = cx.subscribe_in(&query, window, |this, _, event, window, cx| match event {
            BoxEvent::Changed => this.look(true, cx),
            BoxEvent::Submit if cx.global::<Host>().touch => {
                // The keyboard hides half of what was found.
                this.focus.focus(window, cx);
                window.dismiss_virtual_keyboard();
            }
            BoxEvent::Submit => this.open(this.chosen, cx),
        });
        let mut this = Self {
            snapshot,
            search: Search::default(),
            query,
            here,
            everywhere: here.is_none(),
            found: Vec::new(),
            chosen: 0,
            scroll: UniformListScrollHandle::new(),
            focus: cx.focus_handle(),
            _query: events,
        };
        this.search.update(this.snapshot.conversations.iter().chain(&this.snapshot.notes));
        this.name_box(cx);
        this.look(true, cx);
        if typing || !cx.global::<Host>().touch {
            this.query.read(cx).focus_handle().focus(window, cx);
            window.request_virtual_keyboard();
        } else {
            this.focus.focus(window, cx);
        }
        this
    }

    pub fn show(&mut self, snapshot: Arc<Snapshot>, cx: &mut Context<Self>) {
        self.snapshot = snapshot;
        self.search.update(self.snapshot.conversations.iter().chain(&self.snapshot.notes));
        self.look(false, cx);
    }

    /// The same box again, with all that is in it, after a look at a message.
    pub fn resume(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        cx.notify();
    }

    #[cfg(feature = "testing")]
    pub fn write(&self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.query.update(cx, |query, cx| query.set_text(text, window, cx));
    }

    fn only(&self) -> Option<&Arc<Conversation>> {
        self.here.filter(|_| !self.everywhere).and_then(|id| self.snapshot.conversation(id))
    }

    fn name_box(&mut self, cx: &mut Context<Self>) {
        let name = self
            .only()
            .map_or("Search everything".into(), |chat| format!("Search in {}", chat.name));
        self.query.update(cx, |query, cx| query.rename(name, cx));
    }

    fn set_everywhere(&mut self, everywhere: bool, cx: &mut Context<Self>) {
        self.everywhere = everywhere;
        self.name_box(cx);
        self.look(true, cx);
    }

    fn look(&mut self, again: bool, cx: &mut Context<Self>) {
        let query = self.query.read(cx);
        self.found = match self.only() {
            Some(chat) if query.is_blank() => pinned(chat),
            only => self.search.find(query.text(), only.map(|chat| chat.id)),
        };
        if again {
            self.chosen = 0;
            self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        }
        self.chosen = self.chosen.min(self.found.len().saturating_sub(1));
        cx.notify();
    }

    fn open(&mut self, at: usize, cx: &mut Context<Self>) {
        let found = self.found.get(at).copied();
        if let Some(found) = found
            && let Some(message) = self.search.message(found)
        {
            cx.emit(Event::Open(found.conversation, message.id));
        }
    }

    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        let last = self.found.len().saturating_sub(1);
        self.chosen =
            if down { (self.chosen + 1).min(last) } else { self.chosen.saturating_sub(1) };
        self.scroll.scroll_to_item(self.chosen, ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    fn row(&self, at: usize, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let found = *self.found.get(at)?;
        let message = self.search.message(found)?;
        let chat = self.snapshot.conversation(found.conversation)?;
        let touch = cx.global::<Host>().touch;
        let alone = self.only().is_some();
        let picture = if touch { 40. } else { 26. };
        let name = if alone { &message.author } else { &chat.name };
        let you = !alone && message.mine && !chat.notes;
        let (text, ranges) = line(said(message), self.query.read(cx).text());
        let mark = HighlightStyle {
            color: Some(theme.ink),
            background_color: Some(theme.mark),
            ..Default::default()
        };
        let layers: Vec<_> = ranges.into_iter().map(|range| (range, mark)).collect();
        let label = format!("{name}, {}: {text}", when(message.at_ms));
        let small = px(if touch { 14. } else { 12. });
        let row =
            div()
                .id(("found", at))
                .debug_selector(move || format!("found {at}"))
                .role(Role::Button)
                .aria_label(label)
                .w_full()
                .h(px(if touch { 64. } else { 46. }))
                .flex()
                .items_center()
                .gap(px(if touch { 13. } else { 10. }))
                .px(px(if touch { 18. } else { 10. }))
                .when(!touch, |d| d.rounded(px(7.)))
                .when(!touch && at == self.chosen, |d| d.bg(theme.sel))
                .cursor_pointer()
                .hover(|d| d.bg(theme.sel))
                .active(|d| d.bg(theme.sel))
                .on_click(cx.listener(move |this, _, _, cx| this.open(at, cx)))
                .child(if chat.notes {
                    parts::note_picture(picture, theme)
                } else {
                    parts::avatar(name, picture)
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_baseline()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .text_size(px(if touch { 16. } else { 13. }))
                                        .line_height(px(if touch { 22. } else { 18. }))
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(name.clone()),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .text_size(px(if touch { 13. } else { 11. }))
                                        .text_color(theme.low)
                                        .child(when(message.at_ms)),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap(px(4.))
                                .text_size(small)
                                .line_height(px(if touch { 20. } else { 17. }))
                                .text_color(theme.mid)
                                .when(you, |d| d.child(div().flex_none().child("You:")))
                                .when(matches!(message.content, Content::File(_)), |d| {
                                    let icon = parts::icon("file", 14., theme.low);
                                    d.items_center().child(icon)
                                })
                                .child(div().flex_1().min_w_0().truncate().child(
                                    StyledText::new(text).with_highlights(highlights(&layers)),
                                )),
                        ),
                );
        Some(row.into_any_element())
    }

    /// Above the list, always at the same height: where it looks, and what the list is.
    fn choice(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let here = self.snapshot.conversation(self.here?)?.name.clone();
        let touch = cx.global::<Host>().touch;
        let pill = |label: SharedString, id: &'static str, on: bool| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .role(Role::Button)
                .aria_label(label.clone())
                .h(px(if touch { 36. } else { 26. }))
                .px(px(if touch { 14. } else { 10. }))
                .max_w(px(180.))
                .flex()
                .items_center()
                .rounded_full()
                .border_1()
                .border_color(if on { theme.sel } else { theme.line })
                .when(on, |d| d.bg(theme.sel))
                .text_color(if on { theme.ink } else { theme.mid })
                .text_size(px(if touch { 14. } else { 12. }))
                .cursor_pointer()
                // The keyboard stays.
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .child(div().truncate().child(label))
        };
        let there = pill(here.into(), "only here", !self.everywhere)
            .on_click(cx.listener(|this, _, _, cx| this.set_everywhere(false, cx)));
        let all = pill("Everywhere".into(), "everywhere", self.everywhere)
            .on_click(cx.listener(|this, _, _, cx| this.set_everywhere(true, cx)));
        Some(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(if touch { 14. } else { 10. }))
                .py(px(8.))
                .child(there)
                .child(all),
        )
    }

    /// What stands in the place of an empty list.
    fn nothing(&self, cx: &Context<Self>) -> &'static str {
        match (self.query.read(cx).is_blank(), self.everywhere) {
            (false, _) => "Nothing found",
            (true, false) => "Pinned messages show here. Type to search.",
            (true, true) => "Type to search messages and file names. Nothing leaves this device.",
        }
    }
}

impl Render for Finder {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::new(window, cx);
        let touch = cx.global::<Host>().touch;
        let wide = window.fully_visible_bounds().size.width >= px(WIDE);
        let pins = self.query.read(cx).is_blank() && !self.found.is_empty();
        let field = parts::field(&self.query, if touch { 9. } else { 5. }, theme)
            .debug_selector(|| "search box".into())
            .flex_1()
            .min_w_0();
        let field = if wide {
            field.border_0().bg(gpui::transparent_black()).px(px(4.))
        } else {
            field.rounded(px(22.))
        };
        let close = cx.listener(|_, _, _, cx| cx.emit(Event::Close));
        let top = div()
            .flex_none()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme.line)
            .map(|d| {
                if wide {
                    d.pl(px(14.))
                        .pr(px(8.))
                        .py(px(6.))
                        .child(parts::icon("search", 16., theme.low))
                        .child(field)
                        .child(parts::icon_button("x", "Close search", theme, cx).on_click(close))
                } else {
                    d.gap(px(4.))
                        .min_h(px(46.))
                        .pl(px(6.))
                        .pr(px(14.))
                        .py(px(4.))
                        .child(
                            parts::icon_button("back", "Close search", theme, cx).on_click(close),
                        )
                        .child(field)
                }
            });
        let view = cx.entity();
        let list = uniform_list("found", self.found.len(), move |range, _, cx| {
            view.update(cx, |this, cx| {
                range.filter_map(|at| this.row(at, theme, cx)).collect::<Vec<_>>()
            })
        })
        .track_scroll(&self.scroll)
        .size_full();
        let body = div().flex_1().min_h_0().when(!touch, |d| d.p(px(6.))).map(|d| {
            if self.found.is_empty() {
                let text = parts::small(self.nothing(cx), theme.low, cx);
                // Not a flex row: a text in one does not wrap.
                let text = text.debug_selector(|| "nothing found".into());
                d.child(div().px(px(24.)).pt(px(32.)).text_center().child(text))
            } else {
                d.child(list)
            }
        });
        let content = div()
            .id("finder")
            .debug_selector(|| "finder".into())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(Event::Close);
                }
            }))
            .capture_action(cx.listener(|this, _: &text_box::Up, _, cx| this.step(false, cx)))
            .capture_action(cx.listener(|this, _: &text_box::Down, _, cx| this.step(true, cx)))
            .flex()
            .flex_col()
            .child(top)
            .children(self.choice(theme, cx))
            .when(pins, |d| {
                let label = parts::small("Pinned", theme.low, cx);
                d.child(label.flex_none().px(px(if touch { 18. } else { 16. })).pt(px(4.)))
            })
            .child(body);
        if !wide {
            return content.role(Role::Search).flex_1().min_h_0().w_full().into_any_element();
        }
        div()
            .absolute()
            .size_full()
            .occlude()
            .bg(black().opacity(0.2))
            .flex()
            .flex_col()
            .items_center()
            .on_mouse_down(MouseButton::Left, cx.listener(|_, _, _, cx| cx.emit(Event::Close)))
            .child(
                content
                    .role(Role::Dialog)
                    .aria_label("Search")
                    .mt(px(72.))
                    .w(px(600.))
                    .h(px(460.))
                    .max_h(gpui::relative(0.8))
                    .rounded(px(12.))
                    .overflow_hidden()
                    .bg(theme.up)
                    .border_1()
                    .border_color(theme.line)
                    .shadow_lg()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            )
            .into_any_element()
    }
}

fn said(message: &Message) -> &str {
    match &message.content {
        Content::Text(text) => text,
        Content::File(file) => &file.name,
        _ => "",
    }
}

/// The pinned messages of a conversation, the newest pin first.
fn pinned(chat: &Conversation) -> Vec<Found> {
    if chat.pinned.is_empty() {
        return Vec::new();
    }
    let places = chat.messages.iter().enumerate().filter_map(|(at, message)| {
        let order = chat.pinned.iter().position(|pin| *pin == message.id)?;
        Some((order, Found { conversation: chat.id, at }))
    });
    let mut places: Vec<_> = places.collect();
    places.sort_unstable_by_key(|(order, _)| *order);
    places.into_iter().map(|(_, found)| found).collect()
}

/// One line of a text in which the first match can be seen, and where the matches stand in it.
fn line(text: &str, query: &str) -> (String, Vec<Range<usize>>) {
    let found = matches(text, query);
    let first = found.first().map_or(0, |range| range.start);
    let mut from = 0;
    if text[..first].chars().count() > 28 {
        from = text[..first].char_indices().rev().nth(17).map_or(0, |(at, _)| at);
        // At the start of a word, if there is one.
        from += text[from..first].find(char::is_whitespace).map_or(0, |at| at + 1);
        while !text.is_char_boundary(from) {
            from += 1;
        }
    }
    let to = text[from..].char_indices().nth(LINE).map_or(text.len(), |(at, _)| from + at);
    let start = if from > 0 { "…" } else { "" };
    let line = format!("{start}{}", text[from..to].replace(['\n', '\r', '\t'], " "));
    let moved = |range: Range<usize>| {
        range.start - from + start.len()..range.end.min(to) - from + start.len()
    };
    (line, found.into_iter().filter(|r| r.start >= from && r.start < to).map(moved).collect())
}

impl Loft {
    /// `here`: from the open conversation, and only in it.
    pub(crate) fn open_finder(
        &mut self,
        here: bool,
        typing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let here = match self.place {
            Place::Conversation(id) if here => Some(id),
            _ => None,
        };
        let snapshot = self.snapshot.clone();
        let finder = cx.new(|cx| Finder::new(snapshot, here, typing, window, cx));
        let events = cx.subscribe_in(&finder, window, |this, _, event, window, cx| match event {
            Event::Close => this.close_finder(window, cx),
            Event::Open(conversation, message) => {
                this.open_found(*conversation, *message, window, cx);
            }
        });
        self.finder = Some((finder, events));
        self.finder_waits = false;
        cx.notify();
    }

    /// Cmd+K or Ctrl+K, and with F for the open conversation. Without anything to search the browser
    /// gets the keys.
    pub(crate) fn search_key(&mut self, here: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.snapshot.stage != Stage::Ready || self.is_viewing() {
            return cx.propagate();
        }
        self.open_finder(here, true, window, cx);
    }

    pub(crate) fn finder(&self) -> Option<&Entity<Finder>> {
        self.finder.as_ref().filter(|_| !self.finder_waits).map(|(finder, _)| finder)
    }

    pub(crate) fn close_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.finder = None;
        // As if the person had just come to this page.
        self.go(self.place, window, cx);
    }

    fn open_found(
        &mut self,
        conversation: ConversationId,
        message: MessageId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let finder = self.finder.take();
        // On a phone the way back leads to the rest of what was found.
        let from_home = self.place == Place::Home;
        let narrow = window.fully_visible_bounds().size.width < px(WIDE);
        self.go(Place::Conversation(conversation), window, cx);
        if from_home && narrow {
            self.finder = finder;
            self.finder_waits = true;
        }
        if let Some(view) = self.conversation(conversation, window, cx) {
            view.update(cx, |view, cx| view.jump(message, cx));
        }
    }

    /// Back from a message to what was found. `false` if it was not opened from there.
    pub(crate) fn back_to_finder(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !std::mem::take(&mut self.finder_waits) {
            return false;
        }
        let Some(finder) = self.finder.take() else { return false };
        self.go(Place::Home, window, cx);
        let snapshot = self.snapshot.clone();
        finder.0.update(cx, |finder, cx| {
            finder.show(snapshot, cx);
            finder.resume(window, cx);
        });
        self.finder = Some(finder);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_shows_the_first_match() {
        let shown = |text: &str, query: &str| {
            let (line, ranges) = line(text, query);
            let marked = ranges.into_iter().map(|range| line[range].to_string()).collect();
            (line, marked)
        };
        let is = |line: &str, marked: &[&str]| {
            (line.to_string(), marked.iter().map(|m| m.to_string()).collect::<Vec<_>>())
        };
        assert_eq!(shown("The rope\nis new", "rope"), is("The rope is new", &["rope"]));
        assert_eq!(shown("no query", ""), is("no query", &[]));
        let long = "It rained all day and the path was gone, but the rope held, as you said";
        assert_eq!(shown(long, "rope"), is("…gone, but the rope held, as you said", &["rope"]));
        // No word begins near the match, and letters are longer than one byte.
        let long = "写真".repeat(40) + "東京";
        let (line, marked): (_, Vec<String>) = shown(&long, "東京");
        assert!(line.starts_with('…') && line.ends_with("写真東京") && marked == ["東京"]);
        let (line, _) = shown(&"é".repeat(30_000), "e");
        assert_eq!(line.chars().count(), LINE);
    }
}
