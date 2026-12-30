//! A text field, one line or many. GPUI has no ready-made one; its examples show the parts.

use std::{mem::take, ops::Range, time::Duration};

use gpui::{
    Anchor, App, Autocapitalize, Bounds, ClipboardEntry, ClipboardKind, Context, CursorStyle,
    DispatchPhase, Element, ElementId, ElementInputHandler, Entity, EntityInputHandler,
    EventEmitter, FocusHandle, GlobalElementId, HighlightStyle, InspectorElementId, IntoElement,
    LayoutId, LongPressEvent, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PaintQuad,
    Pixels, Point, Role, ScrollHandle, SharedString, StyledText, Subscription, Task,
    TextInputAction, TextInputConfiguration, TextLayout, TouchPhase, UTF16Selection,
    UnderlineStyle, Window, actions, anchored, deferred, div, fill, point, prelude::*, px, size,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::{
    Host, parts,
    text::{highlights, word_at},
    theme::Theme,
};

actions!(
    text_box,
    [
        Backspace,
        BackspaceWord,
        BackspaceLine,
        Delete,
        DeleteWord,
        Left,
        Right,
        Up,
        Down,
        WordLeft,
        WordRight,
        LineStart,
        LineEnd,
        SelectLeft,
        SelectRight,
        SelectUp,
        SelectDown,
        SelectWordLeft,
        SelectWordRight,
        SelectLineStart,
        SelectLineEnd,
        SelectAll,
        Newline,
        Enter,
        Copy,
        Cut,
        Paste,
        Undo,
        Redo,
        NextField,
        PreviousField
    ]
);

/// What a person types in the box: decides the help of the phone's keyboard.
#[derive(Clone, Copy, PartialEq)]
pub enum Typing {
    /// Messages: many lines, all help on.
    Message,
    Name,
    /// Recovery words: lowercase, and nothing is corrected or learnt.
    Words,
    /// Links: as `Words`.
    Link,
    /// Something to look for: as `Words`.
    Search,
}

impl Typing {
    fn many_lines(self) -> bool {
        matches!(self, Typing::Message | Typing::Words)
    }
}

pub enum BoxEvent {
    Changed,
    /// Enter, where it does not make a new line.
    Submit,
}

type Step = (String, Range<usize>);

pub struct TextBox {
    focus: FocusHandle,
    text: String,
    selection: Range<usize>,
    reversed: bool,
    /// Text that an input method is still composing.
    marked: Option<Range<usize>>,
    typing: Typing,
    name: SharedString,
    undo: Vec<Step>,
    redo: Vec<Step>,
    /// The caret after the last typed letter: typing on makes no new undo step.
    typed_to: Option<usize>,
    scroll: ScrollHandle,
    layout: Option<TextLayout>,
    caret_on: bool,
    reveal_caret: bool,
    dragging: bool,
    menu: Option<Point<Pixels>>,
    blink: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl EventEmitter<BoxEvent> for TextBox {}

impl TextBox {
    /// `name` is what the box is for. It shows while the box is empty.
    pub fn new(
        typing: Typing,
        name: impl Into<SharedString>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle().tab_stop(true);
        let subscriptions = [
            cx.on_focus(&focus, window, |this, _, cx| this.wake(cx)),
            cx.on_blur(&focus, window, |this, _, cx| {
                this.blink = Task::ready(());
                this.marked = None;
                this.menu = None;
                cx.notify();
            }),
        ];
        Self {
            focus,
            text: String::new(),
            selection: 0..0,
            reversed: false,
            marked: None,
            typing,
            name: name.into(),
            undo: Vec::new(),
            redo: Vec::new(),
            typed_to: None,
            scroll: ScrollHandle::new(),
            layout: None,
            caret_on: true,
            reveal_caret: false,
            dragging: false,
            menu: None,
            blink: Task::ready(()),
            _subscriptions: subscriptions,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn is_blank(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub fn rename(&mut self, name: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.name = name.into();
        cx.notify();
    }

    pub fn focus_handle(&self) -> FocusHandle {
        self.focus.clone()
    }

    /// Replaces all text.
    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace(0..self.text.len(), text);
        self.undo.clear();
        self.redo.clear();
        self.changed(window, cx);
    }

    /// The text, leaving the box empty.
    pub fn take(&mut self, window: &mut Window, cx: &mut Context<Self>) -> String {
        let text = self.text.clone();
        self.set_text("", window, cx);
        text
    }

    /// After every edit or caret move: show the caret, restart its blink, redraw.
    fn wake(&mut self, cx: &mut Context<Self>) {
        self.caret_on = true;
        self.reveal_caret = true;
        self.blink = cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(Duration::from_millis(530)).await;
                let alive = this.update(cx, |this, cx| {
                    this.caret_on = !this.caret_on;
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        cx.notify();
    }

    fn caret(&self) -> usize {
        if self.reversed { self.selection.start } else { self.selection.end }
    }

    fn selected_text(&self) -> Option<&str> {
        (!self.selection.is_empty()).then(|| &self.text[self.selection.clone()])
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.wake(cx);
        window.notify_text_input_changed(&self.focus);
        cx.emit(BoxEvent::Changed);
    }

    fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace(self.selection.clone(), text);
        self.changed(window, cx);
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        let text = if self.typing.many_lines() {
            text.replace("\r\n", "\n")
        } else {
            text.replace(['\r', '\n'], " ")
        };
        // Undo goes back over whole words and pastes, not letters.
        let word = range.is_empty()
            && self.typed_to == Some(range.start)
            && text.chars().count() == 1
            && !text.starts_with(char::is_whitespace);
        if !word && self.marked.is_none() {
            self.undo.push((self.text.clone(), self.selection.clone()));
            self.redo.clear();
        }
        self.text.replace_range(range.clone(), &text);
        let end = range.start + text.len();
        self.typed_to = (!text.is_empty()).then_some(end);
        self.selection = end..end;
        self.reversed = false;
        self.marked = None;
    }

    fn step(&mut self, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        let (from, to) =
            if back { (&mut self.undo, &mut self.redo) } else { (&mut self.redo, &mut self.undo) };
        let Some((text, selection)) = from.pop() else { return };
        to.push((std::mem::replace(&mut self.text, text), self.selection.clone()));
        self.selection = selection;
        self.reversed = false;
        self.marked = None;
        self.typed_to = None;
        self.changed(window, cx);
    }

    fn move_to(&mut self, at: usize, extend: bool, window: &mut Window, cx: &mut Context<Self>) {
        if extend {
            let anchor = if self.reversed { self.selection.end } else { self.selection.start };
            self.reversed = at < anchor;
            self.selection = at.min(anchor)..at.max(anchor);
        } else {
            self.selection = at..at;
            self.reversed = false;
        }
        self.moved(window, cx);
    }

    fn select(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.selection = range;
        self.reversed = false;
        self.moved(window, cx);
    }

    fn moved(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        self.typed_to = None;
        self.wake(cx);
        window.notify_text_selection_changed(&self.focus);
    }

    fn previous(&self, at: usize) -> usize {
        self.text[..at].grapheme_indices(true).next_back().map_or(0, |(i, _)| i)
    }

    fn next(&self, at: usize) -> usize {
        self.text[at..].graphemes(true).next().map_or(at, |g| at + g.len())
    }

    fn word_left(&self, at: usize) -> usize {
        self.text[..at].unicode_word_indices().next_back().map_or(0, |(i, _)| i)
    }

    fn word_right(&self, at: usize) -> usize {
        self.text[at..]
            .unicode_word_indices()
            .next()
            .map_or(self.text.len(), |(i, w)| at + i + w.len())
    }

    /// The offset one row up (-1) or down (1), or the text's start or end.
    fn row(&self, rows: f32) -> usize {
        let edge = if rows < 0. { 0 } else { self.text.len() };
        let Some(layout) = self.layout.as_ref().filter(|_| !self.text.is_empty()) else {
            return edge;
        };
        let Some(at) = layout.position_for_index(self.caret()) else { return edge };
        let target = point(at.x, at.y + layout.line_height() * (rows + 0.5));
        if target.y < layout.bounds().top() || target.y > layout.bounds().bottom() {
            return edge;
        }
        self.index_at(target)
    }

    /// The ends of the visual row that holds the caret.
    fn row_edge(&self, end: bool) -> usize {
        let edge = if end { self.text.len() } else { 0 };
        let Some(layout) = self.layout.as_ref().filter(|_| !self.text.is_empty()) else {
            return edge;
        };
        let Some(at) = layout.position_for_index(self.caret()) else { return edge };
        let bounds = layout.bounds();
        let x = if end { bounds.right() + px(1e4) } else { bounds.left() - px(1.) };
        self.index_at(point(x, at.y + layout.line_height() * 0.5))
    }

    fn index_at(&self, position: Point<Pixels>) -> usize {
        let Some(layout) = self.layout.as_ref().filter(|_| !self.text.is_empty()) else {
            return 0;
        };
        let nearest = layout.index_for_position(position).unwrap_or_else(|nearest| nearest);
        let mut at = nearest.min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        // Also brings back a keyboard that the person closed.
        window.request_virtual_keyboard();
        self.menu = None;
        self.dragging = true;
        let at = self.index_at(event.position);
        match event.click_count {
            2 => self.select(word_at(&self.text, at), window, cx),
            3.. => self.select(0..self.text.len(), window, cx),
            _ => self.move_to(at, event.modifiers.shift, window, cx),
        }
    }

    /// A finger held on the box selects the word and offers a menu.
    fn long_press(&mut self, event: &LongPressEvent, window: &mut Window, cx: &mut Context<Self>) {
        if event.phase == TouchPhase::Started {
            self.focus.focus(window, cx);
            let at = self.index_at(event.start_position);
            self.select(word_at(&self.text, at), window, cx);
            self.menu = Some(event.start_position);
            window.capture_long_press(&cx.entity());
        }
        window.prevent_default();
        cx.notify();
    }

    fn copy(&mut self, cx: &mut Context<Self>) {
        match self.selected_text() {
            Some(text) => parts::copy(text.to_string(), cx),
            None => cx.propagate(),
        }
    }

    fn cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(text) = self.selected_text() {
            parts::copy(text.to_string(), cx);
            self.insert("", window, cx);
        }
    }

    /// Reads the clipboard. A browser asks the person first.
    /// Puts the text of the clipboard in the place of what is here. Without any, all stays.
    pub fn paste_over(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = cx.read_clipboard_async(ClipboardKind::Standard);
        cx.spawn_in(window, async move |this, cx| {
            let text = read.await.ok().flatten().and_then(|item| item.text());
            if let Some(text) = text.filter(|text| !text.trim().is_empty()) {
                this.update_in(cx, |this, window, cx| {
                    this.set_text("", window, cx);
                    this.insert(&text, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    pub fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let read = cx.read_clipboard_async(ClipboardKind::Standard);
        cx.spawn_in(window, async move |this, cx| match read.await {
            Ok(Some(item)) => {
                let image = item.entries().iter().find_map(|entry| match entry {
                    ClipboardEntry::Image(image) => Some(image.clone()),
                    _ => None,
                });
                if let Some(image) = image {
                    cx.update(|_, cx| {
                        if let Some(files) = cx.global::<Host>().files.clone() {
                            files.pasted(image.format.mime_type(), image.bytes, cx);
                        }
                    })
                    .ok();
                } else if let Some(text) = item.text() {
                    this.update_in(cx, |this, window, cx| this.insert(&text, window, cx)).ok();
                }
            }
            Ok(None) => {}
            Err(error) => log::warn!("paste failed: {error}"),
        })
        .detach();
    }

    fn enter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A phone's keyboard has no Shift+Enter, and its message box has a Send button.
        if self.typing == Typing::Message && cx.global::<Host>().touch {
            self.insert("\n", window, cx);
        } else {
            cx.emit(BoxEvent::Submit);
        }
    }

    /// Delete the selection, or from the caret to `to`.
    fn erase(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        let range = if self.selection.is_empty() {
            self.caret().min(to)..self.caret().max(to)
        } else {
            self.selection.clone()
        };
        if !range.is_empty() {
            self.replace(range, "");
            self.changed(window, cx);
        }
    }

    fn utf16_range(&self, range: &Range<usize>) -> Range<usize> {
        let count = |at: usize| self.text[..at].encode_utf16().count();
        count(range.start)..count(range.end)
    }

    fn utf8_range(&self, range: &Range<usize>) -> Range<usize> {
        let offset = |target: usize| {
            let mut units = 0;
            for (i, c) in self.text.char_indices() {
                if units >= target {
                    return i;
                }
                units += c.len_utf16();
            }
            self.text.len()
        };
        let (start, end) = (offset(range.start), offset(range.end));
        start..end.max(start)
    }

    fn actions<E: InteractiveElement>(element: E, cx: &mut Context<Self>) -> E {
        macro_rules! on {
            ($element:expr, $($action:ident => |$t:ident, $w:ident, $c:ident| $body:expr;)*) => {
                $element$(.on_action(cx.listener(|$t, _: &$action, $w, $c| $body)))*
            };
        }
        on!(element,
            Left => |t, w, c| { let at = if t.selection.is_empty() { t.previous(t.caret()) } else { t.selection.start }; t.move_to(at, false, w, c) };
            Right => |t, w, c| { let at = if t.selection.is_empty() { t.next(t.caret()) } else { t.selection.end }; t.move_to(at, false, w, c) };
            Up => |t, w, c| t.move_to(t.row(-1.), false, w, c);
            Down => |t, w, c| t.move_to(t.row(1.), false, w, c);
            WordLeft => |t, w, c| t.move_to(t.word_left(t.caret()), false, w, c);
            WordRight => |t, w, c| t.move_to(t.word_right(t.caret()), false, w, c);
            LineStart => |t, w, c| t.move_to(t.row_edge(false), false, w, c);
            LineEnd => |t, w, c| t.move_to(t.row_edge(true), false, w, c);
            SelectLeft => |t, w, c| t.move_to(t.previous(t.caret()), true, w, c);
            SelectRight => |t, w, c| t.move_to(t.next(t.caret()), true, w, c);
            SelectUp => |t, w, c| t.move_to(t.row(-1.), true, w, c);
            SelectDown => |t, w, c| t.move_to(t.row(1.), true, w, c);
            SelectWordLeft => |t, w, c| t.move_to(t.word_left(t.caret()), true, w, c);
            SelectWordRight => |t, w, c| t.move_to(t.word_right(t.caret()), true, w, c);
            SelectLineStart => |t, w, c| t.move_to(t.row_edge(false), true, w, c);
            SelectLineEnd => |t, w, c| t.move_to(t.row_edge(true), true, w, c);
            SelectAll => |t, w, c| t.select(0..t.text.len(), w, c);
            Backspace => |t, w, c| t.erase(t.previous(t.caret()), w, c);
            BackspaceWord => |t, w, c| t.erase(t.word_left(t.caret()), w, c);
            BackspaceLine => |t, w, c| t.erase(t.row_edge(false), w, c);
            Delete => |t, w, c| t.erase(t.next(t.caret()), w, c);
            DeleteWord => |t, w, c| t.erase(t.word_right(t.caret()), w, c);
            Newline => |t, w, c| t.insert("\n", w, c);
            Enter => |t, w, c| t.enter(w, c);
            Copy => |t, _w, c| t.copy(c);
            Cut => |t, w, c| t.cut(w, c);
            Paste => |t, w, c| t.paste(w, c);
            Undo => |t, w, c| t.step(true, w, c);
            Redo => |t, w, c| t.step(false, w, c);
            NextField => |_t, w, c| w.focus_next(c);
            PreviousField => |_t, w, c| w.focus_prev(c);
        )
    }

    fn menu(&self, at: Point<Pixels>, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        type Run = fn(&mut TextBox, &mut Window, &mut Context<TextBox>);
        let mut items: Vec<(&'static str, Run)> = vec![("Paste", TextBox::paste)];
        if !self.selection.is_empty() {
            items.push(("Copy", |t, _, c| t.copy(c)));
            items.push(("Cut", TextBox::cut));
        }
        if !self.text.is_empty() {
            items.push(("Select all", |t, w, c| t.select(0..t.text.len(), w, c)));
        }
        let items = items.into_iter().map(|(label, run)| {
            parts::menu_item(label, theme).on_click(cx.listener(move |this, _, window, cx| {
                this.menu = None;
                run(this, window, cx);
                cx.notify();
            }))
        });
        deferred(
            anchored()
                .anchor(Anchor::BottomLeft)
                .position(at - point(px(40.), px(28.)))
                .snap_to_window_with_margin(px(8.))
                .child(parts::menu(theme).children(items)),
        )
    }
}

impl EntityInputHandler for TextBox {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        adjusted: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.utf8_range(&range);
        adjusted.replace(self.utf16_range(&range));
        Some(self.text[range].to_string())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection { range: self.utf16_range(&self.selection), reversed: self.reversed })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|range| self.utf16_range(range))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|r| self.utf8_range(&r))
            .or(self.marked.clone())
            .unwrap_or(self.selection.clone());
        self.replace(range, text);
        self.wake(cx);
        cx.emit(BoxEvent::Changed);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        selected: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range
            .map(|r| self.utf8_range(&r))
            .or(self.marked.clone())
            .unwrap_or(self.selection.clone());
        let start = range.start;
        self.replace(range, text);
        self.marked = (!text.is_empty()).then_some(start..self.selection.end);
        if let Some(selected) = selected {
            let base = self.text[..start].encode_utf16().count();
            self.selection = self.utf8_range(&(base + selected.start..base + selected.end));
        }
        self.wake(cx);
        cx.emit(BoxEvent::Changed);
    }

    fn bounds_for_range(
        &mut self,
        range: Range<usize>,
        element: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let at = if self.text.is_empty() {
            element.origin
        } else {
            layout.position_for_index(self.utf8_range(&range).start)?
        };
        Some(Bounds::new(at, size(px(2.), layout.line_height())))
    }

    fn character_index_for_point(
        &mut self,
        point: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let at = self.index_at(point);
        Some(self.utf16_range(&(at..at)).start)
    }

    fn set_selected_text_range(
        &mut self,
        range: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selection = self.utf8_range(&range);
        self.reversed = false;
        self.wake(cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn text_input_configuration(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        let message = self.typing == Typing::Message;
        TextInputConfiguration {
            autocorrect: message,
            autocapitalize: match self.typing {
                Typing::Message => Autocapitalize::Sentences,
                Typing::Name => Autocapitalize::Words,
                Typing::Words | Typing::Link | Typing::Search => Autocapitalize::None,
            },
            suggestions: message,
            input_action: match self.typing {
                Typing::Message if cx.global::<Host>().touch => TextInputAction::Enter,
                Typing::Message => TextInputAction::Send,
                Typing::Search => TextInputAction::Search,
                _ => TextInputAction::Done,
            },
        }
    }
}

impl Render for TextBox {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::new(window, cx);
        let text = if self.text.is_empty() {
            StyledText::new(self.name.clone()).with_highlights([(
                0..self.name.len(),
                HighlightStyle { color: Some(theme.low), ..Default::default() },
            )])
        } else {
            let mut layers = Vec::new();
            if let Some(marked) = self.marked.clone() {
                let line =
                    UnderlineStyle { thickness: px(1.), color: Some(theme.accent), wavy: false };
                layers
                    .push((marked, HighlightStyle { underline: Some(line), ..Default::default() }));
            }
            if !self.selection.is_empty() && self.focus.is_focused(window) {
                layers.push((
                    self.selection.clone(),
                    HighlightStyle { background_color: Some(theme.mark), ..Default::default() },
                ));
            }
            StyledText::new(self.text.clone()).with_highlights(highlights(&layers))
        };
        self.layout = Some(text.layout().clone());
        let (size, line) = parts::text_size(cx);
        let element = div()
            .id("text-box")
            .key_context("TextBox")
            .role(Role::MultilineTextInput)
            .aria_label(self.name.clone())
            .aria_value(self.text.clone())
            .track_focus(&self.focus)
            .w_full()
            .min_h(line)
            .max_h(line * 6.)
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .text_size(size)
            .line_height(line)
            .text_color(theme.ink)
            .cursor(CursorStyle::IBeam)
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .child(TextLine { owner: cx.entity(), text, caret: theme.accent });
        Self::actions(element, cx).children(self.menu.map(|at| self.menu(at, theme, cx)))
    }
}

/// The text of the box with its caret. It also connects the keyboard or IME to the box.
struct TextLine {
    owner: Entity<TextBox>,
    text: StyledText,
    caret: gpui::Hsla,
}

impl Element for TextLine {
    type RequestLayoutState = ();
    type PrepaintState = Option<PaintQuad>;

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
    ) -> Option<PaintQuad> {
        self.text.prepaint(id, inspector, bounds, state, window, cx);
        let layout = self.text.layout().clone();
        let line = layout.line_height();
        self.owner.update(cx, |owner, cx| {
            let at = if owner.text.is_empty() {
                bounds.origin
            } else {
                layout.position_for_index(owner.caret()).unwrap_or(bounds.origin)
            };
            if take(&mut owner.reveal_caret) {
                let view = owner.scroll.bounds();
                let mut offset = owner.scroll.offset();
                let before = offset.y;
                offset.y += (view.top() - at.y).max(px(0.));
                offset.y -= (at.y + line - view.bottom()).max(px(0.));
                if view.size.height > px(0.) && offset.y != before {
                    owner.scroll.set_offset(offset);
                    let entity = cx.entity_id();
                    window.on_next_frame(move |_, cx| cx.notify(entity));
                }
            }
            (owner.focus.is_focused(window) && owner.caret_on && owner.selection.is_empty())
                .then(|| fill(Bounds::new(at, size(px(2.), line)), self.caret))
        })
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        caret: &mut Option<PaintQuad>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.owner.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.owner.clone()), cx);
        self.text.paint(id, inspector, bounds, state, &mut (), window, cx);
        if let Some(caret) = caret.take() {
            window.paint_quad(caret);
        }
        // These must see events outside the box too.
        let owner = self.owner.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && owner.read(cx).dragging {
                owner.update(cx, |t, cx| t.move_to(t.index_at(event.position), true, window, cx));
            }
        });
        let owner = self.owner.clone();
        window.on_mouse_event(move |_: &MouseUpEvent, _, _, cx| {
            owner.update(cx, |t, _| t.dragging = false);
        });
        let owner = self.owner.clone();
        window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
            if phase == DispatchPhase::Bubble && bounds.contains(&event.start_position) {
                owner.update(cx, |t, cx| t.long_press(event, window, cx));
            }
        });
    }
}
