//! Small pieces that all screens share.

use gpui::{
    App, ClickEvent, ClipboardItem, ClipboardKind, CursorStyle, Div, ElementId, Entity, FontWeight,
    Hsla, MouseButton, Pixels, Role, SharedString, Stateful, Svg, Window, div, prelude::*, px, svg,
};

use crate::{
    Host,
    text_box::TextBox,
    theme::{Theme, hue},
};

/// Text size and line height for things people read and write.
pub fn text_size(cx: &App) -> (Pixels, Pixels) {
    if cx.global::<Host>().touch { (px(16.), px(24.)) } else { (px(14.), px(22.)) }
}

/// Does nothing where the browser has no clipboard: GPUI would stop the app there.
pub fn copy(text: String, cx: &App) {
    if cx.global::<Host>().clipboard {
        cx.write_clipboard(ClipboardKind::Standard, ClipboardItem::new_string(text));
    } else {
        log::warn!("this page has no clipboard");
    }
}

pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg()
        .path(SharedString::from(format!("icons/{name}.svg")))
        .size(px(size))
        .flex_none()
        .text_color(color)
}

pub fn icon_button(name: &str, label: &'static str, theme: Theme, cx: &App) -> Stateful<Div> {
    let (size, glyph) = if cx.global::<Host>().touch { (44., 22.) } else { (30., 16.) };
    div()
        .id(label)
        .role(Role::Button)
        .aria_label(label)
        .debug_selector(move || label.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(size))
        .rounded(px(6.))
        .cursor_pointer()
        .hover(|d| d.bg(theme.sel))
        .active(|d| d.bg(theme.sel))
        .child(icon(name, glyph, theme.mid))
}

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Main,
    Quiet,
    /// Looks like a link.
    Plain,
}

pub fn button(
    label: impl Into<SharedString>,
    kind: Kind,
    enabled: bool,
    theme: Theme,
    cx: &App,
    run: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let label = label.into();
    let name = label.clone();
    let touch = cx.global::<Host>().touch;
    div()
        .id(ElementId::Name(label.clone()))
        .role(Role::Button)
        .aria_label(label.clone())
        .debug_selector(move || name.to_string())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .h(px(if touch { 48. } else { 34. }))
        .rounded(px(if touch { 24. } else { 7. }))
        .text_size(px(if touch { 16. } else { 13. }))
        .font_weight(FontWeight::MEDIUM)
        .whitespace_nowrap()
        .map(|d| match kind {
            Kind::Main => d.px(px(16.)).bg(theme.btn).text_color(theme.btn_text),
            Kind::Quiet => {
                d.px(px(16.)).bg(theme.up).border_1().border_color(theme.line).text_color(theme.ink)
            }
            Kind::Plain => d.text_color(theme.accent),
        })
        .map(|d| {
            if enabled {
                d.cursor_pointer().active(|d| d.opacity(0.7)).on_click(run)
            } else {
                d.opacity(0.45).aria_disabled(true)
            }
        })
        .child(label)
}

pub fn avatar(name: &str, size: f32) -> Div {
    let (back, ink) = hue(name);
    let letter = name.trim().chars().next().unwrap_or('?').to_uppercase().to_string();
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
        .child(letter)
}

/// The frame of a text box, with `space` above and below the text. A tap beside the text also goes
/// to the text.
/// Stands where a conversation with someone shows their picture.
pub fn note_picture(size: f32, theme: Theme) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded_full()
        .bg(theme.up)
        .border_1()
        .border_color(theme.line)
        .flex()
        .items_center()
        .justify_center()
        .child(icon("note", size * 0.5, theme.mid))
}

pub fn field(content: &Entity<TextBox>, space: f32, theme: Theme) -> Div {
    let focus = content.clone();
    div()
        .w_full()
        .flex()
        .items_center()
        .px(px(14.))
        .bg(theme.up)
        .border_1()
        .border_color(theme.line)
        .rounded(px(10.))
        .cursor(CursorStyle::IBeam)
        .on_mouse_down(MouseButton::Left, move |_, window, cx| {
            focus.read(cx).focus_handle().focus(window, cx);
            window.request_virtual_keyboard();
            window.prevent_default();
        })
        .child(div().flex_1().min_w_0().py(px(space)).child(content.clone()))
}

pub fn title(text: impl Into<SharedString>, cx: &App) -> Stateful<Div> {
    let text = text.into();
    let name = text.clone();
    let touch = cx.global::<Host>().touch;
    div()
        .id("title")
        .debug_selector(move || format!("title {name}"))
        .role(Role::Heading)
        .aria_level(1)
        .aria_label(text.clone())
        .text_size(px(if touch { 24. } else { 20. }))
        .line_height(px(if touch { 30. } else { 26. }))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text)
}

/// A paragraph of explanation.
pub fn say(text: impl Into<SharedString>, theme: Theme, cx: &App) -> Div {
    let (size, line) = text_size(cx);
    div().w_full().text_size(size).line_height(line).text_color(theme.mid).child(text.into())
}

/// Small text: labels and hints.
pub fn small(text: impl Into<SharedString>, color: Hsla, cx: &App) -> Div {
    let touch = cx.global::<Host>().touch;
    div()
        .text_size(px(if touch { 14. } else { 12. }))
        .line_height(px(if touch { 20. } else { 18. }))
        .text_color(color)
        .child(text.into())
}

/// A quiet box around things that belong together.
pub fn card(theme: Theme) -> Div {
    div()
        .w_full()
        .flex()
        .flex_col()
        .gap(px(10.))
        .p(px(14.))
        .bg(theme.pan)
        .border_1()
        .border_color(theme.line)
        .rounded(px(12.))
}

/// For two people or two devices to compare.
pub fn three_words(words: &[String; 3], theme: Theme) -> Div {
    card(theme).gap(px(4.)).children(words.iter().map(|word| {
        div()
            .text_size(px(26.))
            .line_height(px(36.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_center()
            .child(word.clone())
    }))
}

pub fn menu(theme: Theme) -> Div {
    div()
        .flex()
        .occlude()
        .rounded(px(10.))
        .overflow_hidden()
        .bg(theme.up)
        .border_1()
        .border_color(theme.line)
        .shadow_lg()
        // Keep the focus, and so the phone's keyboard, where it is.
        .on_mouse_down(MouseButton::Left, |_, window, cx| {
            window.prevent_default();
            cx.stop_propagation();
        })
}

pub fn menu_item(label: &'static str, theme: Theme) -> Stateful<Div> {
    div()
        .id(label)
        .role(Role::MenuItem)
        .aria_label(label)
        .debug_selector(move || label.into())
        .h(px(44.))
        .px(px(14.))
        .flex()
        .items_center()
        .whitespace_nowrap()
        .text_size(px(15.))
        .line_height(px(20.))
        .text_color(theme.ink)
        .cursor_pointer()
        .hover(|d| d.bg(theme.sel))
        .active(|d| d.bg(theme.sel))
        .child(label)
}
