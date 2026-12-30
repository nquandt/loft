//! Colours of the "Slate" look.
use gpui::{Hsla, WindowAppearance, rgb, rgba};

#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Hsla,
    pub pan: Hsla,
    pub up: Hsla,
    pub ink: Hsla,
    pub mid: Hsla,
    pub low: Hsla,
    pub line: Hsla,
    pub sel: Hsla,
    pub accent: Hsla,
    pub btn: Hsla,
    pub btn_text: Hsla,
    pub mark: Hsla,
}

impl Theme {
    pub fn new(appearance: WindowAppearance) -> Self {
        let c = |v: u32| -> Hsla { rgb(v).into() };
        match appearance {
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
                btn: c(0x17181B),
                btn_text: c(0xFFFFFF),
                mark: rgba(0xD9541E38).into(),
            },
            _ => Self {
                bg: c(0x0C0D0F),
                pan: c(0x131417),
                up: c(0x1B1D21),
                ink: c(0xECEDF0),
                mid: c(0xA8ABB4),
                low: c(0x8B8F99),
                line: c(0x24262B),
                sel: c(0x202228),
                accent: c(0xFF9A6C),
                btn: c(0xECEDF0),
                btn_text: c(0x0C0D0F),
                mark: rgba(0xFF9A6C4D).into(),
            },
        }
    }
}

/// Background and letter colour of a person's avatar.
pub fn hue(name: &str) -> (Hsla, Hsla) {
    let (b, f) = match name {
        "Sam" => (0xCFDBFF, 0x1B2F86),
        "Alex" => (0xFFD9C2, 0x7A2E05),
        "Kim" => (0xD3EFD9, 0x14532B),
        "Robin" => (0xF3D3EC, 0x6B1A5B),
        "Priya" => (0xFFE79A, 0x5C4300),
        "Ines" => (0xC9ECF2, 0x0B4A57),
        "Jonah" => (0xE1D9FA, 0x40288A),
        "Mara" => (0xF8CFCF, 0x7A1620),
        _ => (0xDDE1E7, 0x2F3947),
    };
    (rgb(b).into(), rgb(f).into())
}
