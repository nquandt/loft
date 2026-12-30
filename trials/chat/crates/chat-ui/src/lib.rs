//! One chat screen, shared by the desktop app and the web app. No platform code here.
mod assets;
mod bench;
mod chat;
mod composer;
mod data;
mod theme;

pub use assets::Assets;
pub use chat::Chat;

use gpui::{
    App, AppContext as _, Entity, Global, HighlightStyle, KeyBinding, Window, WindowOptions,
};
use std::ops::Range;
use unicode_segmentation::UnicodeSegmentation;

/// What the start program knows about the device.
#[derive(Clone, Copy, Default)]
pub struct Env {
    /// The main pointer is a finger: Enter makes a new line, and the box starts without focus.
    pub touch: bool,
    /// Keyboard paste arrives as an input event (web), so do not bind a key to it.
    pub browser_paste: bool,
    /// An iPhone home-screen app: iOS blurs a strip below its status bar.
    pub blurred_top: bool,
}

impl Global for Env {}

/// Load fonts and keys, then open the one window. `then` runs when the window is open.
pub fn open(
    env: Env,
    options: WindowOptions,
    cx: &mut App,
    then: impl FnOnce(Entity<Chat>, &mut Window, &mut App) + 'static,
) {
    if let Err(error) = assets::load_fonts(cx) {
        log::error!("could not load the fonts: {error:#}");
    }
    cx.set_global(env);
    bind_keys(env, cx);
    let opening = cx.open_window(options, |window, cx| cx.new(|cx| Chat::new(window, cx)));
    cx.spawn(async move |cx| {
        let result = match opening.await {
            Ok(window) => window.update(cx, |_, window, cx| {
                let chat = cx.entity();
                window.defer(cx, move |window, cx| then(chat, window, cx));
            }),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            log::error!("could not open the window: {error:#}");
        }
    })
    .detach();
}

fn bind_keys(env: Env, cx: &mut App) {
    use composer::*;
    const BOX: Option<&str> = Some("Composer");
    const CHAT: Option<&str> = Some("Chat");
    cx.bind_keys([
        KeyBinding::new("backspace", Backspace, BOX),
        KeyBinding::new("shift-backspace", Backspace, BOX),
        KeyBinding::new("delete", Delete, BOX),
        KeyBinding::new("left", Left, BOX),
        KeyBinding::new("right", Right, BOX),
        KeyBinding::new("up", Up, BOX),
        KeyBinding::new("down", Down, BOX),
        KeyBinding::new("home", LineStart, BOX),
        KeyBinding::new("end", LineEnd, BOX),
        KeyBinding::new("shift-left", SelectLeft, BOX),
        KeyBinding::new("shift-right", SelectRight, BOX),
        KeyBinding::new("shift-up", SelectUp, BOX),
        KeyBinding::new("shift-down", SelectDown, BOX),
        KeyBinding::new("shift-home", SelectLineStart, BOX),
        KeyBinding::new("shift-end", SelectLineEnd, BOX),
        KeyBinding::new("shift-enter", Newline, BOX),
        // Mac
        KeyBinding::new("alt-left", WordLeft, BOX),
        KeyBinding::new("alt-right", WordRight, BOX),
        KeyBinding::new("alt-shift-left", SelectWordLeft, BOX),
        KeyBinding::new("alt-shift-right", SelectWordRight, BOX),
        KeyBinding::new("alt-backspace", BackspaceWord, BOX),
        KeyBinding::new("cmd-left", LineStart, BOX),
        KeyBinding::new("cmd-right", LineEnd, BOX),
        KeyBinding::new("cmd-shift-left", SelectLineStart, BOX),
        KeyBinding::new("cmd-shift-right", SelectLineEnd, BOX),
        KeyBinding::new("cmd-backspace", BackspaceLine, BOX),
        // Windows and Linux
        KeyBinding::new("ctrl-left", WordLeft, BOX),
        KeyBinding::new("ctrl-right", WordRight, BOX),
        KeyBinding::new("ctrl-shift-left", SelectWordLeft, BOX),
        KeyBinding::new("ctrl-shift-right", SelectWordRight, BOX),
        KeyBinding::new("ctrl-backspace", BackspaceWord, BOX),
    ]);
    cx.bind_keys([
        KeyBinding::new("cmd-a", SelectAll, BOX),
        KeyBinding::new("ctrl-a", SelectAll, BOX),
        KeyBinding::new("cmd-x", Cut, BOX),
        KeyBinding::new("ctrl-x", Cut, BOX),
        KeyBinding::new("cmd-c", Copy, CHAT),
        KeyBinding::new("ctrl-c", Copy, CHAT),
    ]);
    if !env.browser_paste {
        cx.bind_keys([KeyBinding::new("cmd-v", Paste, BOX), KeyBinding::new("ctrl-v", Paste, BOX)]);
    }
    if env.touch {
        cx.bind_keys([KeyBinding::new("enter", Newline, BOX)]);
    } else {
        cx.bind_keys([KeyBinding::new("enter", Send, BOX)]);
    }
}

/// The word (or space, or symbol) at a byte offset.
fn word_at(text: &str, at: usize) -> Range<usize> {
    let at = at.min(text.len());
    text.split_word_bound_indices()
        .map(|(start, word)| start..start + word.len())
        .find(|range| range.contains(&at))
        .or_else(|| {
            text.split_word_bound_indices()
                .next_back()
                .map(|(start, word)| start..start + word.len())
        })
        .unwrap_or(0..0)
}

/// Merge styles whose ranges can overlap (a link inside a selection) into the sorted, separate
/// ranges that `StyledText` needs.
fn highlights(layers: &[(Range<usize>, HighlightStyle)]) -> Vec<(Range<usize>, HighlightStyle)> {
    let mut edges: Vec<usize> = layers.iter().flat_map(|(r, _)| [r.start, r.end]).collect();
    edges.sort_unstable();
    edges.dedup();
    edges
        .windows(2)
        .filter_map(|edge| {
            let mut style: Option<HighlightStyle> = None;
            for (_, layer) in layers.iter().filter(|(r, _)| r.start <= edge[0] && r.end >= edge[1])
            {
                let s = style.get_or_insert_default();
                s.color = layer.color.or(s.color);
                s.underline = layer.underline.or(s.underline);
                s.background_color = layer.background_color.or(s.background_color);
            }
            style.map(|style| (edge[0]..edge[1], style))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words() {
        assert_eq!(word_at("hello big world", 7), 6..9);
        assert_eq!(word_at("hello", 5), 0..5);
        assert_eq!(word_at("", 0), 0..0);
    }

    #[test]
    fn overlapping_styles_split() {
        let a = HighlightStyle { color: Some(gpui::red()), ..Default::default() };
        let b = HighlightStyle { background_color: Some(gpui::blue()), ..Default::default() };
        let out = highlights(&[(0..5, a), (3..8, b)]);
        let ranges: Vec<_> = out.iter().map(|(r, _)| r.clone()).collect();
        assert_eq!(ranges, [0..3, 3..5, 5..8]);
        assert!(out[1].1.color.is_some() && out[1].1.background_color.is_some());
    }
}
