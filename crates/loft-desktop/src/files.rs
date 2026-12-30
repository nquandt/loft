//! Files of this computer: the system's dialogs, small versions of pictures, and saving.

use std::{
    cell::RefCell,
    ffi::OsStr,
    io::{Cursor, Read as _},
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use gpui::{
    AnyWindowHandle, App, Entity, ImageFrame, PathPromptOptions, RenderImage, Task, TaskExt as _,
};
use image::{DynamicImage, ImageDecoder as _, ImageReader, RgbImage, codecs::jpeg::JpegEncoder};
use loft_client::{Bytes, Picture};
use loft_ui::{Chosen, Files, Held, Loft, Saved};

/// How much is read at once.
const PART: usize = 256 * 1024;
/// Larger pictures go out without a preview.
const MAX_PICTURE: u64 = 60 * 1024 * 1024;
const PREVIEW_SIDE: u32 = 360;
const MAX_PREVIEW: usize = 14 * 1024;

#[derive(Default)]
pub struct Disk {
    window: RefCell<Option<(Entity<Loft>, AnyWindowHandle)>>,
}

impl Disk {
    pub fn connect(&self, loft: Entity<Loft>, window: AnyWindowHandle) {
        *self.window.borrow_mut() = Some((loft, window));
    }

    /// Looks at the files, then puts them into the message box.
    fn attach(&self, look: impl FnOnce() -> Vec<Found> + Send + 'static, cx: &mut App) {
        let Some((loft, window)) = self.window.borrow().clone() else { return };
        let looking = cx.background_executor().spawn(async move { look() });
        cx.spawn(async move |cx| {
            let files = looking.await.into_iter().map(Found::into_chosen).collect();
            window.update(cx, |_, window, cx| {
                loft.update(cx, |loft, cx| loft.attach(files, window, cx));
            })
        })
        .detach_and_log_err(cx);
    }
}

enum Source {
    Path(PathBuf),
    Memory(Vec<u8>),
}

struct Found {
    name: String,
    kind: String,
    size: u64,
    picture: Option<Picture>,
    source: Source,
}

impl Found {
    fn at(path: PathBuf) -> Option<Self> {
        let about = std::fs::metadata(&path).ok().filter(|about| about.is_file())?;
        let picture = (about.len() <= MAX_PICTURE && Format::may_be(&path))
            .then(|| std::fs::read(&path).ok())
            .flatten()
            .and_then(|bytes| preview(&bytes));
        Some(Self {
            name: path.file_name()?.to_string_lossy().into_owned(),
            kind: kind(&path).into(),
            size: about.len(),
            picture,
            source: Source::Path(path),
        })
    }

    fn into_chosen(self) -> Chosen {
        let Self { name, kind, size, picture, source } = self;
        let open = move |cx: &mut App| {
            let (parts, bytes) = Bytes::channel();
            cx.background_executor()
                .spawn(async move {
                    let mut source: Box<dyn std::io::Read + Send> = match source {
                        Source::Memory(bytes) => Box::new(Cursor::new(bytes)),
                        Source::Path(path) => match std::fs::File::open(&path) {
                            Ok(file) => Box::new(file),
                            // The client says that it could not be read.
                            Err(_) => return,
                        },
                    };
                    loop {
                        let mut part = vec![0; PART];
                        match source.read(&mut part) {
                            Ok(0) | Err(_) => return,
                            Ok(len) => part.truncate(len),
                        }
                        if parts.send(part).await.is_err() {
                            return;
                        }
                    }
                })
                .detach();
            bytes
        };
        Chosen { name, kind, size, picture, open: Box::new(open) }
    }
}

struct Format;

impl Format {
    fn may_be(path: &Path) -> bool {
        kind(path).starts_with("image/")
    }
}

/// Only for a word and an icon on the other side.
fn kind(path: &Path) -> &'static str {
    let end = path.extension().and_then(OsStr::to_str).unwrap_or_default().to_ascii_lowercase();
    match end.as_str() {
        "jpg" | "jpeg" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        _ => "application/octet-stream",
    }
}

/// The picture as a camera meant it, if it is not larger than it should be.
fn decode(bytes: &[u8]) -> Option<DynamicImage> {
    let (width, height) = loft_files::dimensions(bytes)?;
    if u64::from(width) * u64::from(height) > 64_000_000 {
        return None;
    }
    let mut decoder =
        ImageReader::new(Cursor::new(bytes)).with_guessed_format().ok()?.into_decoder().ok()?;
    let turned = decoder.orientation().ok()?;
    let mut picture = DynamicImage::from_decoder(decoder).ok()?;
    picture.apply_orientation(turned);
    Some(picture)
}

fn preview(bytes: &[u8]) -> Option<Picture> {
    let picture = decode(bytes)?;
    let (width, height) = (picture.width(), picture.height());
    let small = if width.max(height) > PREVIEW_SIDE {
        picture.thumbnail(PREVIEW_SIDE, PREVIEW_SIDE)
    } else {
        picture
    };
    // JPEG has no transparency, and white is what most such pictures expect.
    let small = small.to_rgba8();
    let mut flat = RgbImage::new(small.width(), small.height());
    for (to, from) in flat.pixels_mut().zip(small.pixels()) {
        let [r, g, b, a] = from.0.map(u32::from);
        let on_white = |c: u32| u8::try_from((c * a + 255 * (255 - a)) / 255).unwrap_or(255);
        to.0 = [on_white(r), on_white(g), on_white(b)];
    }
    for quality in [72, 50, 30, 12] {
        let mut jpeg = Vec::new();
        flat.write_with_encoder(JpegEncoder::new_with_quality(&mut jpeg, quality)).ok()?;
        if jpeg.len() <= MAX_PREVIEW {
            return Some(Picture { width, height, preview: jpeg.into() });
        }
    }
    Some(Picture { width, height, preview: Vec::new().into() })
}

impl Files for Disk {
    fn pick(&self, cx: &mut App) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            starting_directory: None,
            prompt: Some("Add".into()),
        });
        let Some((loft, window)) = self.window.borrow().clone() else { return };
        cx.spawn(async move |cx| {
            if let Ok(Ok(Some(paths))) = chosen.await {
                let disk = Self { window: RefCell::new(Some((loft, window))) };
                cx.update(|cx| disk.dropped(&paths, cx));
            }
        })
        .detach();
    }

    fn dropped(&self, paths: &[PathBuf], cx: &mut App) {
        let paths = paths.to_vec();
        self.attach(move || paths.into_iter().filter_map(Found::at).collect(), cx);
    }

    fn pasted(&self, kind: &str, bytes: Vec<u8>, cx: &mut App) {
        let kind = kind.to_string();
        let look = move || {
            let end = kind.rsplit('/').next().unwrap_or("png").replace("jpeg", "jpg");
            let (name, size) = (format!("Pasted picture.{end}"), bytes.len() as u64);
            let picture = preview(&bytes);
            vec![Found { name, kind, size, picture, source: Source::Memory(bytes) }]
        };
        self.attach(look, cx);
    }

    fn hold(&self, name: &str, _: &str) -> Rc<dyn Held> {
        Rc::new(Memory { name: name.into(), bytes: RefCell::default() })
    }
}

/// Computers have the memory for the largest file that loft allows.
struct Memory {
    name: String,
    bytes: RefCell<Vec<u8>>,
}

impl Held for Memory {
    fn add(&self, bytes: Vec<u8>) {
        self.bytes.borrow_mut().extend(bytes);
    }

    fn picture(&self, side: u32, cx: &mut App) -> Task<Option<Arc<RenderImage>>> {
        let bytes = self.bytes.borrow().clone();
        cx.background_executor().spawn(async move {
            let mut picture = decode(&bytes)?;
            if picture.width().max(picture.height()) > side {
                picture = picture.thumbnail(side, side);
            }
            let mut pixels = picture.into_rgba8();
            for pixel in pixels.pixels_mut() {
                pixel.0.swap(0, 2);
            }
            let (width, height) = pixels.dimensions();
            let frame = ImageFrame::from_bgra(width, height, pixels.into_raw(), Duration::ZERO);
            Some(Arc::new(RenderImage::from_frames([frame.ok()?])))
        })
    }

    fn save(&self, cx: &mut App) -> Task<Saved> {
        let bytes = self.bytes.borrow().clone();
        let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
        let folder = PathBuf::from(home.unwrap_or_default()).join("Downloads");
        let chosen = cx.prompt_for_new_path(&folder, Some(&self.name));
        cx.background_executor().spawn(async move {
            match chosen.await {
                Ok(Ok(Some(path))) => match std::fs::write(&path, bytes) {
                    Ok(()) => Saved::Done,
                    Err(_) => Saved::Failed,
                },
                Ok(Ok(None)) => Saved::Done,
                _ => Saved::Failed,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_gets_a_small_preview_with_its_real_size() {
        let noisy = RgbImage::from_fn(900, 600, |x, y| {
            image::Rgb([(x * 7 + y * 13) as u8, (x * y) as u8, (x ^ y) as u8])
        });
        let mut png = Cursor::new(Vec::new());
        noisy.write_to(&mut png, image::ImageFormat::Png).unwrap();
        let picture = preview(png.get_ref()).unwrap();
        assert_eq!((picture.width, picture.height), (900, 600));
        assert!(picture.preview.len() <= MAX_PREVIEW);
        let small = decode(&picture.preview).unwrap();
        assert_eq!((small.width(), small.height()), (360, 240));
        assert!(preview(b"no picture").is_none());
    }
}
