//! What the interface needs from the system to send, show and save files.

use std::{rc::Rc, sync::Arc};

use gpui::{App, RenderImage, Task};
use loft_client::{Bytes, ConversationId, File, Handle, MessageId, Picture};

/// The program implements it. What a person chooses comes back through `Loft::attach`.
pub trait Files {
    /// Opens the system's picker. Runs inside the person's tap.
    fn pick(&self, cx: &mut App);
    /// Files that were dropped on the window, where GPUI and not the program hears of them.
    fn dropped(&self, _paths: &[std::path::PathBuf], _cx: &mut App) {}
    /// A picture from the clipboard, likewise.
    fn pasted(&self, _kind: &str, _bytes: Vec<u8>, _cx: &mut App) {}
    /// A place for the bytes of one file on their way to the person.
    fn hold(&self, name: &str, kind: &str) -> Rc<dyn Held>;
}

/// The bytes of one file, held by the system. It may keep large ones outside of memory.
pub trait Held {
    fn add(&self, bytes: Vec<u8>);
    /// Decodes it as a picture that fits into a square of `side` pixels. `None` if the system
    /// cannot. Only for bytes that `may_decode`.
    fn picture(&self, side: u32, cx: &mut App) -> Task<Option<Arc<RenderImage>>>;
    /// Lets the person share, open or save it. Runs inside a tap, if it can.
    fn save(&self, cx: &mut App) -> Task<Saved>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    Done,
    /// Reading the file took so long that the system wants to see a new tap.
    TapAgain,
    Failed,
}

/// A file that a person wants to send.
pub struct Chosen {
    pub name: String,
    pub kind: String,
    pub size: u64,
    pub picture: Option<Picture>,
    /// Starts to read it. `None` when the bytes were read before.
    pub open: Box<dyn FnOnce(&mut App) -> Bytes>,
}

/// Phones stop a page that decodes much more than this. It is enough for any phone's camera.
const MAX_PIXELS: u64 = 64_000_000;
/// The size of a picture stands near its start, behind at most a color profile and a thumbnail.
const HEAD: usize = 512 * 1024;

/// Whether a picture is as small as it says, before anything unpacks it.
pub(crate) fn may_decode(head: &[u8]) -> bool {
    loft_files::dimensions(head)
        .is_some_and(|(width, height)| u64::from(width) * u64::from(height) <= MAX_PIXELS)
}

/// Moves a whole file of a message into `held`. Returns its start, or `None` if it broke off.
pub(crate) async fn read(
    handle: Handle,
    conversation: ConversationId,
    message: MessageId,
    size: u64,
    held: &Rc<dyn Held>,
) -> Option<Vec<u8>> {
    let mut bytes = handle.read_file(conversation, message);
    let (mut head, mut got) = (Vec::new(), 0);
    while let Some(part) = bytes.recv().await {
        got += part.len() as u64;
        if head.len() < HEAD {
            head.extend_from_slice(&part);
        }
        held.add(part);
    }
    (got == size).then_some(head)
}

pub(crate) fn is_image(file: &File) -> bool {
    file.picture.is_some() && file.kind.starts_with("image/")
}

/// Such as "2.4 MB".
pub(crate) fn size(bytes: u64) -> String {
    let one = |n: u64, unit: u64| format!("{}.{}", n / unit, n % unit * 10 / unit);
    match bytes {
        0..1000 => format!("{bytes} bytes"),
        1000..1_000_000 => format!("{} KB", bytes / 1000),
        1_000_000..10_000_000 => format!("{} MB", one(bytes, 1_000_000)),
        _ => format!("{} MB", bytes / 1_000_000),
    }
}

/// A short word for the type: the ending of the name, which people know best.
pub(crate) fn type_label(name: &str, kind: &str) -> String {
    match name.rsplit_once('.') {
        Some((stem, end)) if !stem.is_empty() && (1..=5).contains(&end.len()) => end.to_uppercase(),
        _ => match kind.split('/').next() {
            Some("image") => "Photo".into(),
            Some("video") => "Video".into(),
            Some("audio") => "Audio".into(),
            _ => "File".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_types_in_words() {
        assert_eq!([0, 999, 1000, 45_600].map(size), ["0 bytes", "999 bytes", "1 KB", "45 KB"]);
        assert_eq!([1_250_000, 99_900_000].map(size), ["1.2 MB", "99 MB"]);
        assert_eq!(type_label("a.b.pdf", ""), "PDF");
        assert_eq!(type_label("README", "video/mp4"), "Video");
        assert_eq!(type_label("a.verylongending", ""), "File");
    }

    #[test]
    fn a_small_file_that_claims_to_be_a_giant_picture_is_not_decoded() {
        let png = |side: u32| {
            let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
            png.extend(side.to_be_bytes());
            png.extend(side.to_be_bytes());
            png
        };
        assert!(may_decode(&png(8000)));
        assert!(!may_decode(&png(60_000)));
        assert!(!may_decode(b"<html>"));
    }
}
