use std::borrow::Cow;

use gpui::{App, AssetSource, SharedString};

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
icons!("attic" "back" "bell" "camera" "check" "clock" "dots" "down" "file" "gear" "hang-up" "laptop" "link" "mic" "mic-off" "note" "offline" "phone" "pin" "play"
    "plus" "right" "save" "screen" "search" "send" "share" "speaker" "warn" "x");

impl AssetSource for Assets {
    fn load(&self, path: &str) -> anyhow::Result<Option<Cow<'static, [u8]>>> {
        Ok(icon(path).map(Cow::Borrowed))
    }

    fn list(&self, _: &str) -> anyhow::Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

/// Inter for the interface. Arabic is embedded too: a browser lends GPUI its fonts for emoji and
/// CJK only, never for joined scripts.
pub(crate) fn load_fonts(cx: &App) -> anyhow::Result<()> {
    cx.text_system().add_fonts(vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/Inter.ttf").as_slice()),
        Cow::Borrowed(include_bytes!("../assets/fonts/NotoSansArabic.ttf").as_slice()),
    ])
}
