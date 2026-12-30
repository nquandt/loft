//! What the first bytes of a picture say about it.

use crate::place::boxes;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Jpeg,
    Png,
    Gif,
    Webp,
    /// HEIC, HEIF and AVIF.
    Heif {
        avif: bool,
    },
    /// Also DNG and other raw photos.
    Tiff,
}

impl Format {
    pub fn of(bytes: &[u8]) -> Option<Self> {
        Some(match bytes {
            [0xFF, 0xD8, 0xFF, ..] => Self::Jpeg,
            [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1A, b'\n', ..] => Self::Png,
            [b'G', b'I', b'F', b'8', ..] => Self::Gif,
            [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => Self::Webp,
            [b'I', b'I', 42, 0, ..] | [b'M', b'M', 0, 42, ..] => Self::Tiff,
            [_, _, _, _, b'f', b't', b'y', b'p', a, b, c, d, ..] => match &[*a, *b, *c, *d] {
                b"heic" | b"heix" | b"heim" | b"heis" | b"hevc" | b"hevx" | b"mif1" | b"msf1" => {
                    Self::Heif { avif: false }
                }
                b"avif" | b"avis" => Self::Heif { avif: true },
                _ => return None,
            },
            _ => return None,
        })
    }

    pub fn kind(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Heif { avif: false } => "image/heic",
            Self::Heif { avif: true } => "image/avif",
            Self::Tiff => "image/tiff",
        }
    }
}

/// Width and height as the file states them, before anything decodes it. A small file can claim to
/// be a picture that fills all memory. `None`: do not decode it.
pub fn dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    let (width, height) = match Format::of(bytes)? {
        Format::Jpeg => jpeg(bytes)?,
        Format::Png => (be32(bytes, 16)?, be32(bytes, 20)?),
        Format::Gif => (le16(bytes, 6)?, le16(bytes, 8)?),
        Format::Webp => webp(bytes)?,
        Format::Heif { .. } => heif(bytes)?,
        Format::Tiff => return None,
    };
    (width > 0 && height > 0).then_some((width, height))
}

fn take<const N: usize>(bytes: &[u8], at: usize) -> Option<[u8; N]> {
    bytes.get(at..at.checked_add(N)?)?.try_into().ok()
}

pub(crate) fn be16(bytes: &[u8], at: usize) -> Option<u32> {
    take(bytes, at).map(|b| u16::from_be_bytes(b).into())
}

pub(crate) fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    take(bytes, at).map(u32::from_be_bytes)
}

pub(crate) fn le16(bytes: &[u8], at: usize) -> Option<u32> {
    take(bytes, at).map(|b| u16::from_le_bytes(b).into())
}

pub(crate) fn le32(bytes: &[u8], at: usize) -> Option<u32> {
    take(bytes, at).map(u32::from_le_bytes)
}

fn jpeg(bytes: &[u8]) -> Option<(u32, u32)> {
    let mut at = 2;
    loop {
        let (0xFF, marker) = (*bytes.get(at)?, *bytes.get(at + 1)?) else { return None };
        match marker {
            0xFF => at += 1,
            0xC4 | 0xC8 | 0xCC => at += 2 + be16(bytes, at + 2)? as usize,
            0xC0..=0xCF => return Some((be16(bytes, at + 7)?, be16(bytes, at + 5)?)),
            0xD9 | 0xDA => return None,
            _ => at += 2 + be16(bytes, at + 2)? as usize,
        }
    }
}

fn webp(bytes: &[u8]) -> Option<(u32, u32)> {
    match &take(bytes, 12)? {
        b"VP8X" => {
            let side = |at| Some((le32(bytes, at)? & 0xFF_FFFF) + 1);
            Some((side(24)?, side(27)?))
        }
        b"VP8L" => {
            let bits = le32(bytes, 21)?;
            Some(((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1))
        }
        b"VP8 " => Some((le16(bytes, 26)? & 0x3FFF, le16(bytes, 28)? & 0x3FFF)),
        _ => None,
    }
}

/// The largest size that is stated: large photos are made of tiles that have their own.
fn heif(bytes: &[u8]) -> Option<(u32, u32)> {
    let find = |range, name: &[u8; 4]| boxes(bytes, range)?.into_iter().find(|(n, _)| n == name);
    let (_, meta) = find(0..bytes.len(), b"meta")?;
    let (_, properties) = find(meta.start + 4..meta.end, b"iprp")?;
    let (_, list) = find(properties, b"ipco")?;
    let sizes = boxes(bytes, list)?.into_iter().filter(|(name, _)| name == b"ispe");
    sizes
        .filter_map(|(_, r)| Some((be32(bytes, r.start + 4)?, be32(bytes, r.start + 8)?)))
        .max_by_key(|(w, h)| u64::from(*w) * u64::from(*h))
}
