//! Photos say where they were taken. This wipes it inside the file: nothing moves and nothing is
//! encoded again, so the picture stays the same, bit by bit.

use std::ops::Range;

use crate::{
    Format,
    photo::{be16, be32, le16, le32},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Place {
    /// There was none.
    #[default]
    None,
    Removed,
    /// The file is not built as expected, so there may be one.
    Unsure,
}

/// Wipes the coordinates in the Exif and XMP parts of a photo.
pub fn forget_place(bytes: &mut [u8]) -> Place {
    let found = match Format::of(bytes) {
        Some(Format::Jpeg) => jpeg(bytes),
        Some(Format::Png) => png(bytes),
        Some(Format::Webp) => webp(bytes),
        Some(Format::Heif { .. }) => heif(bytes),
        Some(Format::Tiff) => tiff(bytes),
        Some(Format::Gif) | None => Some(false),
    };
    match found {
        Some(true) => Place::Removed,
        Some(false) => Place::None,
        None => Place::Unsure,
    }
}

const EXIF: &[u8] = b"Exif\0\0";
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";
const MORE_XMP: &[u8] = b"http://ns.adobe.com/xmp/extension/\0";

/// All of these return whether something was wiped, and `None` for a broken file.
fn jpeg(bytes: &mut [u8]) -> Option<bool> {
    let mut found = false;
    let mut at = 2;
    let mut whole = false;
    loop {
        // Between the segments of a scan there is compressed data, which has no other markers.
        let next = bytes
            .get(at..)?
            .windows(2)
            .position(|pair| pair[0] == 0xFF && !matches!(pair[1], 0 | 0xFF | 0x01 | 0xD0..=0xD7));
        let Some(next) = next else { return whole.then_some(found) };
        at += next;
        match bytes[at + 1] {
            0xD8 => at += 2,
            0xD9 => {
                // Phones put more pictures behind the first one, each with its own segments.
                whole = true;
                let more = bytes[at..].windows(3).position(|b| b == [0xFF, 0xD8, 0xFF]);
                let Some(more) = more else { return Some(found) };
                at += more;
            }
            marker => {
                let end = at + 2 + be16(bytes, at + 2)? as usize;
                let part = bytes.get_mut(at + 4..end)?;
                if marker == 0xE1 {
                    if part.starts_with(EXIF) {
                        found |= tiff(&mut part[EXIF.len()..])?;
                    } else if part.starts_with(XMP) || part.starts_with(MORE_XMP) {
                        found |= xmp(part);
                    }
                }
                at = end;
            }
        }
    }
}

fn png(bytes: &mut [u8]) -> Option<bool> {
    let mut found = false;
    let mut at = 8;
    while at < bytes.len() {
        let len = be32(bytes, at)? as usize;
        let end = at.checked_add(8)?.checked_add(len)?;
        let part = bytes.get_mut(at + 4..end)?;
        let (name, data) = part.split_at_mut(4);
        let changed = match &*name {
            b"eXIf" => tiff(data)?,
            b"iTXt" if data.starts_with(b"XML:com.adobe.xmp\0\0") => xmp(data),
            // Packed, or as hex. What is in there does not matter to anyone who sees the picture.
            b"iTXt" | b"tEXt" | b"zTXt"
                if data.starts_with(b"XML:com.adobe.xmp")
                    || data.starts_with(b"Raw profile type ") =>
            {
                name.copy_from_slice(b"skIp");
                data.fill(0);
                true
            }
            _ => false,
        };
        if changed {
            let sum = crc(part).to_be_bytes();
            bytes.get_mut(end..end + 4)?.copy_from_slice(&sum);
            found = true;
        }
        at = end + 4;
    }
    Some(found)
}

fn crc(bytes: &[u8]) -> u32 {
    !bytes.iter().fold(u32::MAX, |sum, byte| {
        (0..8).fold(sum ^ u32::from(*byte), |sum, _| {
            (sum >> 1) ^ (0xEDB8_8320 & (sum & 1).wrapping_neg())
        })
    })
}

fn webp(bytes: &mut [u8]) -> Option<bool> {
    let mut found = false;
    let mut at = 12;
    while at + 8 <= bytes.len() {
        let len = le32(bytes, at + 4)? as usize;
        let end = (at + 8).checked_add(len)?;
        let name: [u8; 4] = bytes.get(at..at + 4)?.try_into().ok()?;
        let data = bytes.get_mut(at + 8..end)?;
        match &name {
            b"EXIF" => {
                let start = if data.starts_with(EXIF) { EXIF.len() } else { 0 };
                found |= tiff(&mut data[start..])?;
            }
            b"XMP " => found |= xmp(data),
            _ => {}
        }
        at = end + len % 2;
    }
    Some(found)
}

/// The boxes of an ISO media file in a range: the name and where the content is.
pub(crate) fn boxes(bytes: &[u8], range: Range<usize>) -> Option<Vec<([u8; 4], Range<usize>)>> {
    let mut found = Vec::new();
    let mut at = range.start;
    while at + 8 <= range.end {
        let name = bytes.get(at + 4..at + 8)?.try_into().ok()?;
        let (start, size) = match be32(bytes, at)? {
            0 => (at + 8, range.end - at),
            1 => {
                let high = be32(bytes, at + 8)?;
                (at + 16, (u64::from(high) << 32 | u64::from(be32(bytes, at + 12)?)) as usize)
            }
            size => (at + 8, size as usize),
        };
        let end = at.checked_add(size)?;
        if end < start || end > range.end || end > bytes.len() {
            return None;
        }
        found.push((name, start..end));
        at = end;
    }
    Some(found)
}

fn heif(bytes: &mut [u8]) -> Option<bool> {
    let (_, meta) = boxes(bytes, 0..bytes.len())?.into_iter().find(|(name, _)| name == b"meta")?;
    let parts = boxes(bytes, meta.start + 4..meta.end)?;
    let part =
        |name: &[u8; 4]| parts.iter().find(|(n, _)| n == name).map(|(_, range)| range.clone());

    // Which items are Exif or XMP.
    let list = part(b"iinf")?;
    let start = list.start + if bytes.get(list.start) == Some(&0) { 6 } else { 8 };
    let mut wanted = Vec::new();
    for (_, item) in boxes(bytes, start..list.end)? {
        let version = *bytes.get(item.start)?;
        let (id, at) = match version {
            2 => (be16(bytes, item.start + 4)?, item.start + 8),
            3 => (be32(bytes, item.start + 4)?, item.start + 10),
            _ => return None,
        };
        let rest = bytes.get(at..item.end)?;
        if rest.starts_with(b"Exif") {
            wanted.push((id, true));
        } else if rest.starts_with(b"mime")
            && rest.split(|b| *b == 0).any(|text| text == b"application/rdf+xml")
        {
            wanted.push((id, false));
        }
    }
    if wanted.is_empty() {
        return Some(false);
    }

    let data = part(b"idat").map_or(0, |range| range.start);
    let places = locations(bytes, part(b"iloc")?)?;
    let mut found = false;
    for (id, exif) in wanted {
        let (_, in_data, range) = places.iter().find(|(n, ..)| *n == id)?;
        let shift = if *in_data { data } else { 0 };
        let item = bytes.get_mut(range.start + shift..range.end.checked_add(shift)?)?;
        if exif {
            let start = be32(item, 0)? as usize + 4;
            found |= tiff(item.get_mut(start..)?)?;
        } else {
            found |= xmp(item);
        }
    }
    Some(found)
}

/// Where the items of a HEIF file are: number, whether it counts from the `idat` box, and range.
fn locations(bytes: &[u8], range: Range<usize>) -> Option<Vec<(u32, bool, Range<usize>)>> {
    let version = *bytes.get(range.start)?;
    let sizes = be16(bytes, range.start + 4)?;
    let size = |shift: u32| (sizes >> shift & 15) as usize;
    let (offset_size, length_size, base_size) = (size(12), size(8), size(4));
    let index_size = if version == 0 { 0 } else { size(0) };
    let mut at = range.start + 6;
    let mut read = |size: usize| -> Option<u64> {
        let part = bytes.get(at..at + size).filter(|_| at + size <= range.end && size <= 8)?;
        at += size;
        Some(part.iter().fold(0, |n, byte| n << 8 | u64::from(*byte)))
    };
    let wide = if version < 2 { 2 } else { 4 };
    let count = read(wide)?;
    let mut found = Vec::new();
    for _ in 0..count {
        let id = u32::try_from(read(wide)?).ok()?;
        let method = if version == 0 { 0 } else { read(2)? & 15 };
        read(2)?;
        let base = read(base_size)?;
        let parts = read(2)?;
        for part in 0..parts {
            read(index_size)?;
            let start = usize::try_from(base.checked_add(read(offset_size)?)?).ok()?;
            let end = start.checked_add(usize::try_from(read(length_size)?).ok()?)?;
            // Exif in several parts is allowed, but nobody writes it. Then it stays `Unsure`.
            if part == 0 && parts == 1 && method < 2 {
                found.push((id, method == 1, start..end));
            }
        }
    }
    Some(found)
}

const GPS: u32 = 0x8825;
const XMP_IN_TIFF: u32 = 700;
const MAX_DIRECTORIES: usize = 32;

/// The bytes of Exif are a TIFF file: lists of numbered values.
fn tiff(bytes: &mut [u8]) -> Option<bool> {
    let little = bytes.starts_with(b"II");
    if !little && !bytes.starts_with(b"MM") {
        return None;
    }
    let (read16, read32) = if little {
        (le16 as fn(&[u8], usize) -> _, le32 as fn(&[u8], usize) -> _)
    } else {
        (be16 as _, be32 as _)
    };
    let mut found = false;
    let mut next = read32(bytes, 4)? as usize;
    for _ in 0..MAX_DIRECTORIES {
        if next == 0 {
            return Some(found);
        }
        let count = read16(bytes, next)? as usize;
        for index in 0..count {
            let entry = next + 2 + index * 12;
            match read16(bytes, entry)? {
                GPS => found |= gps(bytes, read32(bytes, entry + 8)? as usize, read16, read32)?,
                XMP_IN_TIFF => {
                    let (len, at) = (read32(bytes, entry + 4)?, read32(bytes, entry + 8)? as usize);
                    found |= xmp(bytes.get_mut(at..at.checked_add(len as usize)?)?);
                }
                _ => {}
            }
        }
        // Some writers leave out the last pointer.
        next = read32(bytes, next + 2 + count * 12).unwrap_or(0) as usize;
    }
    None
}

type Read = fn(&[u8], usize) -> Option<u32>;

/// Empties the list with the coordinates, and what it points to.
fn gps(bytes: &mut [u8], at: usize, read16: Read, read32: Read) -> Option<bool> {
    let count = read16(bytes, at)? as usize;
    for entry in (0..count).map(|index| at + 2 + index * 12) {
        let size = match read16(bytes, entry + 2)? {
            3 | 8 => 2,
            4 | 9 | 11 => 4,
            5 | 10 | 12 => 8,
            _ => 1,
        };
        let len = (read32(bytes, entry + 4)? as usize).checked_mul(size)?;
        if len > 4 {
            let start = read32(bytes, entry + 8)? as usize;
            bytes.get_mut(start..start.checked_add(len)?)?.fill(0);
        }
    }
    bytes.get_mut(at..at + 2 + count * 12)?.fill(0);
    Some(count > 0)
}

/// Blanks the values of all `GPS…` properties, written as attributes or as elements.
fn xmp(bytes: &mut [u8]) -> bool {
    let mut found = false;
    let mut at = 0;
    while let Some(next) = bytes[at..].windows(4).position(|w| w == b":GPS") {
        at += next + 4;
        let rest = &bytes[at..];
        let Some(end) = rest.iter().position(|b| !b.is_ascii_alphanumeric()) else { break };
        let value = match rest[end] {
            b'>' => Some((end + 1, b'<')),
            _ => rest[end..]
                .iter()
                .position(|b| !matches!(b, b'=' | b' ' | b'\n' | b'\r' | b'\t'))
                .map(|skip| end + skip)
                .filter(|quote| {
                    matches!(rest[*quote], b'"' | b'\'') && rest[end..*quote].contains(&b'=')
                })
                .map(|quote| (quote + 1, rest[quote])),
        };
        let Some((start, stop)) = value else { continue };
        let len = rest[start..].iter().position(|b| *b == stop).unwrap_or(rest.len() - start);
        let value = &mut bytes[at + start..at + start + len];
        found |= value.iter().any(|b| !b.is_ascii_whitespace());
        value.fill(b' ');
        at += start + len;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dimensions;

    /// A TIFF with an orientation and a GPS list. The coordinate is 0x11 bytes.
    fn exif(little: bool) -> Vec<u8> {
        let n16 = |n: u16| if little { n.to_le_bytes() } else { n.to_be_bytes() };
        let n32 = |n: u32| if little { n.to_le_bytes() } else { n.to_be_bytes() };
        let mut out = if little { b"II".to_vec() } else { b"MM".to_vec() };
        out.extend(n16(42));
        out.extend(n32(8));
        out.extend(n16(2));
        let entry = |tag: u16, kind: u16, count: u32, value: [u8; 4]| {
            [&n16(tag)[..], &n16(kind), &n32(count), &value].concat()
        };
        let six = [n16(6), n16(0)].concat().try_into().unwrap();
        out.extend(entry(0x112, 3, 1, six));
        out.extend(entry(0x8825, 4, 1, n32(38)));
        out.extend(n32(0));
        assert_eq!(out.len(), 38);
        out.extend(n16(2));
        out.extend(entry(1, 2, 2, *b"N\0\0\0"));
        out.extend(entry(2, 5, 3, n32(68)));
        out.extend(n32(0));
        assert_eq!(out.len(), 68);
        out.extend([0x11; 24]);
        out
    }

    const PACKET: &str = r#"<x exif:GPSLatitude="37,23N" exif:GPSLongitude = '12,3W' a:b="keep">
        <exif:GPSAltitude>120</exif:GPSAltitude><c>keep</c></x>"#;

    fn segment(marker: u8, data: &[u8]) -> Vec<u8> {
        let len = u16::try_from(data.len() + 2).unwrap().to_be_bytes();
        [&[0xFF, marker][..], &len, data].concat()
    }

    fn jpeg_with(parts: &[Vec<u8>]) -> Vec<u8> {
        let size = [8, 0, 30, 0, 40, 1, 1, 0x11, 0];
        let body =
            [&segment(0xC0, &size)[..], &segment(0xDA, &[0; 6]), &[1, 0xFF, 0, 2, 0xFF, 0xD0, 3]];
        [&[0xFF, 0xD8], &parts.concat()[..], &body.concat(), &[0xFF, 0xD9]].concat()
    }

    fn png_chunk(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let part = [&name[..], data].concat();
        [&(data.len() as u32).to_be_bytes()[..], &part, &crc(&part).to_be_bytes()].concat()
    }

    fn iso(name: &[u8; 4], data: &[u8]) -> Vec<u8> {
        [&(data.len() as u32 + 8).to_be_bytes()[..], name, data].concat()
    }

    fn heic(exif: &[u8]) -> Vec<u8> {
        let item = |id: u16, kind: &[u8]| {
            iso(b"infe", &[&[2, 0, 0, 0][..], &id.to_be_bytes(), &[0, 0], kind].concat())
        };
        let mut list = vec![0, 0, 0, 0, 0, 2];
        list.extend(item(1, b"Exif\0"));
        list.extend(item(2, b"mime\0application/rdf+xml\0"));
        let sizes =
            iso(b"ispe", &[&[0; 4][..], &4000u32.to_be_bytes(), &3000u32.to_be_bytes()].concat());
        let tile =
            iso(b"ispe", &[&[0; 4][..], &512u32.to_be_bytes(), &512u32.to_be_bytes()].concat());
        let properties = iso(b"iprp", &iso(b"ipco", &[tile, sizes].concat()));
        let whole = |first: u32| {
            let mut places = vec![0, 0, 0, 0, 0x44, 0, 0, 2];
            for (id, at, len) in
                [(1u16, first, exif.len() + 10), (2, first + exif.len() as u32 + 10, PACKET.len())]
            {
                places.extend(id.to_be_bytes());
                places.extend([0, 0, 0, 1]);
                places.extend(at.to_be_bytes());
                places.extend((len as u32).to_be_bytes());
            }
            let meta =
                [&[0; 4][..], &iso(b"iinf", &list), &iso(b"iloc", &places), &properties].concat();
            let data = [&[0, 0, 0, 6][..], EXIF, exif, PACKET.as_bytes()].concat();
            [iso(b"ftyp", b"heic\0\0\0\0"), iso(b"meta", &meta), iso(b"mdat", &data)].concat()
        };
        let first = whole(0).len() - exif.len() - 10 - PACKET.len();
        whole(first as u32)
    }

    fn with_a_place() -> Vec<(&'static str, Vec<u8>)> {
        let tiff = exif(true);
        let part = segment(0xE1, &[EXIF, &exif(false)].concat());
        let packet = segment(0xE1, &[XMP, PACKET.as_bytes()].concat());
        let head = png_chunk(b"IHDR", &[0, 0, 0, 40, 0, 0, 0, 30, 8, 2, 0, 0, 0]);
        let png = |more: Vec<u8>| {
            [&b"\x89PNG\r\n\x1a\n"[..], &head, &more, &png_chunk(b"IEND", b"")].concat()
        };
        let text = [b"XML:com.adobe.xmp\0\0\0\0\0", PACKET.as_bytes()].concat();
        let riff = |name: &[u8], data: &[u8]| {
            let pad = vec![0; data.len() % 2];
            [name, &(data.len() as u32).to_le_bytes()[..], data, &pad].concat()
        };
        let frame = [0, 0, 0, 0, 39, 0, 0, 29, 0, 0];
        let webp = [riff(b"VP8X", &frame), riff(b"EXIF", &tiff), riff(b"XMP ", PACKET.as_bytes())];
        let webp = [&b"WEBP"[..], &webp.concat()].concat();
        vec![
            ("jpeg", jpeg_with(&[part.clone(), packet])),
            ("a second picture", [jpeg_with(&[]), jpeg_with(&[part])].concat()),
            ("png", png(png_chunk(b"eXIf", &tiff))),
            ("png xmp", png(png_chunk(b"iTXt", &text))),
            ("png raw", png(png_chunk(b"tEXt", b"Raw profile type exif\0 \x11\x11\x11\x11"))),
            ("webp", riff(b"RIFF", &webp)),
            ("heic", heic(&tiff)),
            ("tiff", tiff),
        ]
    }

    #[test]
    fn wipes_only_the_place() {
        for (name, before) in with_a_place() {
            let mut after = before.clone();
            assert_eq!(forget_place(&mut after), Place::Removed, "{name}");
            assert_eq!(after.len(), before.len());
            for trace in [&[0x11; 4][..], b"37,23", b"12,3W", b">120<"] {
                assert!(!after.windows(trace.len()).any(|w| w == trace), "{name} {trace:?}");
            }
            assert_eq!(dimensions(&after), dimensions(&before));
            assert_eq!(forget_place(&mut after.clone()), Place::None, "{name} a second time");
            let kept = |bytes: &[u8]| bytes.windows(4).filter(|w| w == b"keep").count();
            assert_eq!(kept(&after), kept(&before), "{name}");
        }
        let mut tiff = exif(true);
        forget_place(&mut tiff);
        assert_eq!(tiff[..38], exif(true)[..38], "the orientation stays");
    }

    #[test]
    fn knows_the_size_before_decoding() {
        for (name, bytes) in with_a_place() {
            let size = match name {
                "heic" => Some((4000, 3000)),
                "tiff" => None,
                _ => Some((40, 30)),
            };
            assert_eq!(dimensions(&bytes), size, "{name}");
        }
        assert_eq!(dimensions(b"GIF89a\x05\0\x06\0"), Some((5, 6)));
        assert_eq!(dimensions(b"<svg width='5' height='5'/>"), None);
    }

    /// Files from others and broken files must not stop the app.
    #[test]
    fn broken_photos_do_no_harm() {
        for (name, good) in with_a_place() {
            for end in 0..good.len() {
                forget_place(&mut good[..end].to_vec());
                dimensions(&good[..end]);
            }
            for at in 0..good.len() {
                for value in [0, 1, 0x7F, 0xFF] {
                    let mut bad = good.clone();
                    bad[at] = value;
                    dimensions(&bad);
                    forget_place(&mut bad);
                }
            }
            let mut short = good[..good.len() / 2].to_vec();
            if name == "heic" {
                assert_eq!(forget_place(&mut short), Place::Unsure);
            }
        }
    }
}
