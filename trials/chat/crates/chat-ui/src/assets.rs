use gpui::{App, AssetSource, SharedString};
use std::borrow::Cow;

pub struct Assets;

macro_rules! icons {
    ($($name:literal)*) => {
        fn icon(path: &str) -> Option<&'static [u8]> {
            $(if path == concat!("icons/", $name, ".svg") {
                return Some(include_bytes!(concat!("../assets/icons/", $name, ".svg")));
            })*
            None
        }
    };
}
icons!("hash" "speaker" "search" "phone" "screen" "send" "plus" "moon" "down" "right" "back" "gear"
    "clip" "smile" "dots" "timer" "edit" "side" "inbox" "file");

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(icon(path).map(Cow::Borrowed))
    }

    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// Inter for the interface. Arabic is embedded too: a browser lends GPUI its fonts for emoji and
/// CJK only (`CanvasFontFallback`), never for joined scripts.
pub fn load_fonts(cx: &App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/Inter.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/NotoSansArabic.ttf").as_slice()),
    ])
}
