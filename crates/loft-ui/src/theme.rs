//! Colours of the "Slate" look.

use gpui::{App, Hsla, Window, WindowAppearance, rgb, rgba};

use crate::Host;

#[derive(Clone, Copy)]
pub(crate) struct Theme {
    pub bg: Hsla,
    pub pan: Hsla,
    pub up: Hsla,
    pub ink: Hsla,
    pub mid: Hsla,
    pub low: Hsla,
    pub line: Hsla,
    pub sel: Hsla,
    pub accent: Hsla,
    pub tint: Hsla,
    pub btn: Hsla,
    pub btn_text: Hsla,
    pub mark: Hsla,
    /// Of a call that goes on.
    pub live: Hsla,
}

impl Theme {
    pub fn new(window: &Window, cx: &App) -> Self {
        let c = |v: u32| -> Hsla { rgb(v).into() };
        match cx.global::<Host>().look.unwrap_or(window.appearance()) {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self {
                bg: c(0xF6F6F7),
                pan: c(0xFFFFFF),
                up: c(0xFFFFFF),
                ink: c(0x17181B),
                mid: c(0x565962),
                low: c(0x61646E),
                line: c(0xE6E6E9),
                sel: c(0xE9E9EC),
                accent: c(0xB23E0E),
                tint: c(0xFCEDE6),
                btn: c(0x17181B),
                btn_text: c(0xFFFFFF),
                mark: rgba(0xD9541E38).into(),
                live: c(0x1F7A45),
            },
            _ => Self::dark(),
        }
    }

    pub fn dark() -> Self {
        let c = |v: u32| -> Hsla { rgb(v).into() };
        Self {
            bg: c(0x0C0D0F),
            pan: c(0x131417),
            up: c(0x1B1D21),
            ink: c(0xECEDF0),
            mid: c(0xA8ABB4),
            low: c(0x8B8F99),
            line: c(0x24262B),
            sel: c(0x202228),
            accent: c(0xFF9A6C),
            tint: c(0x2B1E1A),
            btn: c(0xECEDF0),
            btn_text: c(0x0C0D0F),
            mark: rgba(0xFF9A6C4D).into(),
            live: c(0x4CC38A),
        }
    }
}

/// Background and letter colour of a person's picture. The same name always gets the same pair.
pub(crate) fn hue(name: &str) -> (Hsla, Hsla) {
    const PAIRS: [(u32, u32); 8] = [
        (0xCFDBFF, 0x1B2F86),
        (0xFFD9C2, 0x7A2E05),
        (0xD3EFD9, 0x14532B),
        (0xF3D3EC, 0x6B1A5B),
        (0xFFE79A, 0x5C4300),
        (0xC9ECF2, 0x0B4A57),
        (0xE1D9FA, 0x40288A),
        (0xF8CFCF, 0x7A1620),
    ];
    let sum = name.bytes().fold(5381u32, |sum, b| sum.wrapping_mul(33) ^ u32::from(b));
    let (back, letter) = PAIRS[(sum >> 3) as usize % PAIRS.len()];
    (rgb(back).into(), rgb(letter).into())
}
