//! The message box: a multi-line text editor. GPUI has no ready-made one; its examples show the parts.
use crate::{Env, highlights, theme::Theme, word_at};
use gpui::{
    App, Autocapitalize, Bounds, ClipboardItem, ClipboardKind, Context, Element, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, FocusHandle, GlobalElementId, HighlightStyle,
    InspectorElementId, IntoElement, LayoutId, PaintQuad, Pixels, Point, ScrollHandle,
    SharedString, StyledText, Subscription, Task, TextInputAction, TextInputConfiguration,
    TextLayout, UTF16Selection, UnderlineStyle, Window, actions, fill, point, prelude::*, px, size,
};
use std::{ops::Range, time::Duration};
use unicode_segmentation::UnicodeSegmentation;

actions!(
    composer,
    [
        Backspace,
        BackspaceWord,
        BackspaceLine,
        Delete,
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
        Send,
        Copy,
        Cut,
        Paste
    ]
);

pub struct Composer {
    pub focus: FocusHandle,
    pub text: String,
    pub selection: Range<usize>,
    pub reversed: bool,
    pub marked: Option<Range<usize>>,
    pub scroll: ScrollHandle,
    placeholder: SharedString,
    layout: Option<TextLayout>,
    caret_on: bool,
    reveal_caret: bool,
    dragging: bool,
    _blink: Task<()>,
    _subscriptions: [Subscription; 2],
}

impl Composer {
    pub fn new(placeholder: &str, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let subscriptions = [
            cx.on_focus(&focus, window, |this, _, cx| this.touch(cx)),
            cx.on_blur(&focus, window, |this, _, cx| {
                this._blink = Task::ready(());
                this.marked = None;
                cx.notify();
            }),
        ];
        Self {
            focus,
            text: String::new(),
            selection: 0..0,
            reversed: false,
            marked: None,
            scroll: ScrollHandle::new(),
            placeholder: placeholder.to_string().into(),
            layout: None,
            caret_on: true,
            reveal_caret: false,
            dragging: false,
            _blink: Task::ready(()),
            _subscriptions: subscriptions,
        }
    }

    /// After every edit or caret move: show the caret, restart its blink, redraw.
    fn touch(&mut self, cx: &mut Context<Self>) {
        self.caret_on = true;
        self.reveal_caret = true;
        self._blink = cx.spawn(async move |this, cx| {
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

    pub fn caret(&self) -> usize {
        if self.reversed { self.selection.start } else { self.selection.end }
    }

    pub fn selected_text(&self) -> Option<String> {
        (!self.selection.is_empty()).then(|| self.text[self.selection.clone()].to_string())
    }

    /// The text for sending. Leaves the box empty.
    pub fn take(&mut self, window: &mut Window, cx: &mut Context<Self>) -> String {
        let text = std::mem::take(&mut self.text);
        self.selection = 0..0;
        self.reversed = false;
        self.marked = None;
        self.changed(window, cx);
        text
    }

    fn changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.touch(cx);
        window.notify_text_input_changed(&self.focus);
    }

    pub fn insert(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.replace(self.selection.clone(), text);
        self.changed(window, cx);
    }

    fn replace(&mut self, range: Range<usize>, text: &str) {
        self.text.replace_range(range.clone(), text);
        let end = range.start + text.len();
        self.selection = end..end;
        self.reversed = false;
        self.marked = None;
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
        self.marked = None;
        self.touch(cx);
        window.notify_text_selection_changed(&self.focus);
    }

    pub fn select(&mut self, range: Range<usize>, window: &mut Window, cx: &mut Context<Self>) {
        self.selection = range;
        self.reversed = false;
        self.touch(cx);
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
        let line = layout.line_height();
        let target = point(at.x, at.y + line * (rows + 0.5));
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
        if self.text.is_empty() {
            return 0;
        }
        let Some(layout) = &self.layout else { return 0 };
        let mut at = layout
            .index_for_position(position)
            .unwrap_or_else(|nearest| nearest)
            .min(self.text.len());
        while !self.text.is_char_boundary(at) {
            at -= 1;
        }
        at
    }

    pub fn mouse_down(
        &mut self,
        position: Point<Pixels>,
        clicks: usize,
        extend: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dragging = true;
        let at = self.index_at(position);
        match clicks {
            2 => self.select(word_at(&self.text, at), window, cx),
            3.. => self.select(0..self.text.len(), window, cx),
            _ => self.move_to(at, extend, window, cx),
        }
    }

    pub fn mouse_move(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dragging {
            self.move_to(self.index_at(position), true, window, cx);
        }
    }

    pub fn mouse_up(&mut self) {
        self.dragging = false;
    }

    pub fn select_word_at(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self.index_at(position);
        self.select(word_at(&self.text, at), window, cx);
    }

    pub fn copy(&self, cx: &App) -> bool {
        let Some(text) = self.selected_text() else { return false };
        cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
        true
    }

    pub fn cut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.copy(cx) {
            self.insert("", window, cx);
        }
    }

    pub fn paste_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Async: a browser asks the user first ("Paste" bubble on iOS).
        let read = cx.read_clipboard_async(ClipboardKind::Standard);
        cx.spawn_in(window, async move |this, cx| match read.await {
            Ok(Some(item)) => {
                if let Some(text) = item.text() {
                    this.update_in(cx, |this, window, cx| this.insert(&text, window, cx)).ok();
                }
            }
            Ok(None) => {}
            Err(error) => log::warn!("paste failed: {error}"),
        })
        .detach();
    }

    /// Attach the key actions of the box to its element.
    pub fn actions<E: InteractiveElement>(this: &Entity<Self>, element: E) -> E {
        macro_rules! on {
            ($element:expr, $($action:ident => |$c:ident, $w:ident, $x:ident| $body:expr;)*) => {{
                let element = $element;
                $(let entity = this.clone();
                let element = element.on_action(move |_: &$action, $w: &mut Window, cx: &mut App| {
                    entity.update(cx, |$c, $x| $body)
                });)*
                element
            }};
        }
        on!(element,
            Left => |c, w, x| { let at = if c.selection.is_empty() { c.previous(c.caret()) } else { c.selection.start }; c.move_to(at, false, w, x) };
            Right => |c, w, x| { let at = if c.selection.is_empty() { c.next(c.caret()) } else { c.selection.end }; c.move_to(at, false, w, x) };
            Up => |c, w, x| c.move_to(c.row(-1.), false, w, x);
            Down => |c, w, x| c.move_to(c.row(1.), false, w, x);
            WordLeft => |c, w, x| c.move_to(c.word_left(c.caret()), false, w, x);
            WordRight => |c, w, x| c.move_to(c.word_right(c.caret()), false, w, x);
            LineStart => |c, w, x| c.move_to(c.row_edge(false), false, w, x);
            LineEnd => |c, w, x| c.move_to(c.row_edge(true), false, w, x);
            SelectLeft => |c, w, x| c.move_to(c.previous(c.caret()), true, w, x);
            SelectRight => |c, w, x| c.move_to(c.next(c.caret()), true, w, x);
            SelectUp => |c, w, x| c.move_to(c.row(-1.), true, w, x);
            SelectDown => |c, w, x| c.move_to(c.row(1.), true, w, x);
            SelectWordLeft => |c, w, x| c.move_to(c.word_left(c.caret()), true, w, x);
            SelectWordRight => |c, w, x| c.move_to(c.word_right(c.caret()), true, w, x);
            SelectLineStart => |c, w, x| c.move_to(c.row_edge(false), true, w, x);
            SelectLineEnd => |c, w, x| c.move_to(c.row_edge(true), true, w, x);
            SelectAll => |c, w, x| c.select(0..c.text.len(), w, x);
            Backspace => |c, w, x| c.erase(c.previous(c.caret()), w, x);
            BackspaceWord => |c, w, x| c.erase(c.word_left(c.caret()), w, x);
            BackspaceLine => |c, w, x| c.erase(c.row_edge(false), w, x);
            Delete => |c, w, x| c.erase(c.next(c.caret()), w, x);
            Newline => |c, w, x| c.insert("\n", w, x);
            Cut => |c, w, x| c.cut(w, x);
            Paste => |c, w, x| c.paste_clipboard(w, x);
        )
    }

    /// Delete the selection, or from the caret to `to`.
    fn erase(&mut self, to: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.selection.is_empty() {
            let at = self.caret();
            self.selection = at.min(to)..at.max(to);
        }
        self.insert("", window, cx);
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
}

impl EntityInputHandler for Composer {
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
        self.touch(cx);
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
        self.marked = (!text.is_empty()).then(|| start..start + text.len());
        if let Some(selected) = selected {
            let base = self.text[..start].encode_utf16().count();
            self.selection = self.utf8_range(&(base + selected.start..base + selected.end));
        }
        self.touch(cx);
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
        self.touch(cx);
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn text_input_configuration(
        &mut self,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> TextInputConfiguration {
        TextInputConfiguration {
            autocorrect: true,
            autocapitalize: Autocapitalize::Sentences,
            suggestions: true,
            input_action: if cx.global::<Env>().touch {
                TextInputAction::Enter
            } else {
                TextInputAction::Send
            },
        }
    }
}

impl Render for Composer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::new(window.appearance());
        let text = if self.text.is_empty() {
            StyledText::new(self.placeholder.clone()).with_highlights([(
                0..self.placeholder.len(),
                HighlightStyle { color: Some(theme.low), ..Default::default() },
            )])
        } else {
            let mut layers = Vec::new();
            if let Some(marked) = &self.marked {
                let underline =
                    UnderlineStyle { thickness: px(1.), color: Some(theme.accent), wavy: false };
                layers.push((
                    marked.clone(),
                    HighlightStyle { underline: Some(underline), ..Default::default() },
                ));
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
        ComposerText { composer: cx.entity(), text, caret: theme.accent }
    }
}

/// The text of the box with its caret. It also connects the keyboard or IME to the box.
struct ComposerText {
    composer: Entity<Composer>,
    text: StyledText,
    caret: gpui::Hsla,
}

impl Element for ComposerText {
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
        let focused = self.composer.read(cx).focus.is_focused(window);
        self.composer.update(cx, |composer, cx| {
            let at = if composer.text.is_empty() {
                bounds.origin
            } else {
                layout.position_for_index(composer.caret()).unwrap_or(bounds.origin)
            };
            if std::mem::take(&mut composer.reveal_caret) {
                let view = composer.scroll.bounds();
                let mut offset = composer.scroll.offset();
                let before = offset.y;
                offset.y += (view.top() - at.y).max(px(0.));
                offset.y -= (at.y + line - view.bottom()).max(px(0.));
                if view.size.height > px(0.) && offset.y != before {
                    composer.scroll.set_offset(offset);
                    let entity = cx.entity_id();
                    window.on_next_frame(move |_, cx| cx.notify(entity));
                }
            }
            (focused && composer.caret_on && composer.selection.is_empty())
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
        let focus = self.composer.read(cx).focus.clone();
        window.handle_input(&focus, ElementInputHandler::new(bounds, self.composer.clone()), cx);
        self.text.paint(id, inspector, bounds, state, &mut (), window, cx);
        if let Some(caret) = caret.take() {
            window.paint_quad(caret);
        }
    }
}
