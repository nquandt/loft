//! Test pictures that carry the time in them, real screens, and a look at what arrives.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use futures_util::StreamExt;
use libwebrtc::{
    desktop_capturer::{DesktopCaptureSourceType, DesktopCapturer, DesktopCapturerOptions},
    native::yuv_helper,
    video_frame::{BoxVideoFrame, I420Buffer, NV12Buffer, VideoFrame, VideoRotation},
    video_source::{VideoResolution, native::NativeVideoSource},
    video_stream::native::NativeVideoStream,
    video_track::RtcVideoTrack,
};

use crate::now_ms;

pub const FPS: u32 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shows {
    None,
    /// A test picture of 1280 x 720 with a little noise, like a camera.
    Camera,
    /// A test picture of 1920 x 1080 with small text that scrolls every other two seconds.
    Screen,
    /// The real screen with this place in the list. NOT RUN YET. It needs the permission.
    RealScreen(usize),
}

impl Shows {
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Camera => "camera",
            Self::Screen | Self::RealScreen(_) => "screen",
        }
    }

    pub fn is_screen(self) -> bool {
        self.name() == "screen"
    }
}

/// Pictures on their way out. Dropping it stops them.
pub struct Source {
    native: NativeVideoSource,
    running: Arc<AtomicBool>,
}

impl Source {
    /// Inside a tokio runtime: the source has a task until its first picture.
    pub fn start(shows: Shows) -> Result<Self> {
        // An ordinary source sends black pictures of this size until the first real one, and with a
        // size of 0 it stops the whole program.
        let native = match shows.is_screen() {
            true => NativeVideoSource::new(VideoResolution { width: 1920, height: 1080 }, true),
            false => NativeVideoSource::new_encoded(VideoResolution { width: 1280, height: 720 }),
        };
        let running = Arc::new(AtomicBool::new(true));
        let (to, run) = (native.clone(), running.clone());
        thread::Builder::new().name("pictures".into()).spawn(move || match shows {
            Shows::RealScreen(place) => {
                if let Err(error) = capture(place, &to, &run) {
                    eprintln!("screen: {error:#}");
                }
            }
            _ => {
                let mut test = TestPicture::new(shows.is_screen());
                let start = Instant::now();
                for n in 0u32.. {
                    thread::sleep(
                        (Duration::from_secs(1) * n / FPS).saturating_sub(start.elapsed()),
                    );
                    if !run.load(Relaxed) {
                        break;
                    }
                    to.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, test.draw()));
                }
            }
        })?;
        Ok(Self { native, running })
    }

    pub fn native(&self) -> NativeVideoSource {
        self.native.clone()
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        self.running.store(false, Relaxed);
    }
}

fn screens() -> Result<DesktopCapturer> {
    let mut options = DesktopCapturerOptions::new(DesktopCaptureSourceType::Screen);
    options.set_include_cursor(true);
    // With the picker of the system, the list of screens is empty and macOS asks the person.
    #[cfg(target_os = "macos")]
    options.set_sck_system_picker(false);
    DesktopCapturer::new(options).context("no screen capture")
}

/// NOT RUN YET: tests capture no real screen.
fn capture(place: usize, to: &NativeVideoSource, run: &AtomicBool) -> Result<()> {
    let mut capturer = screens()?;
    let list = capturer.get_source_list();
    list.iter().enumerate().for_each(|(n, it)| println!("screen {n}: {} {}", it.id(), it.title()));
    let source = list.into_iter().nth(place).context("no such screen, or no permission")?;
    let to = to.clone();
    capturer.start_capture(Some(source), move |frame| {
        let Ok(frame) = frame else { return };
        let (width, height) = (frame.width() & !1, frame.height() & !1);
        if width == 0 || height == 0 {
            return;
        }
        let mut picture = NV12Buffer::new(width as u32, height as u32);
        let (stride_y, stride_uv) = picture.strides();
        let (y, uv) = picture.data_mut();
        yuv_helper::argb_to_nv12(
            frame.data(),
            frame.stride(),
            y,
            stride_y,
            uv,
            stride_uv,
            width,
            height,
        );
        to.capture_frame(&VideoFrame::new(VideoRotation::VideoRotation0, picture));
    });
    while run.load(Relaxed) {
        let next = Instant::now() + Duration::from_secs(1) / FPS;
        capturer.capture_frame();
        thread::sleep(next.saturating_duration_since(Instant::now()));
    }
    Ok(())
}

pub struct TestPicture {
    screen: bool,
    width: usize,
    height: usize,
    /// More than one picture high, to scroll through.
    page: Vec<u8>,
    n: usize,
}

struct Random(u32);

impl Random {
    fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0
    }
}

const PAGES: usize = 3;

impl TestPicture {
    pub fn new(screen: bool) -> Self {
        let (width, height) = if screen { (1920, 1080) } else { (1280, 720) };
        let mut random = Random(7);
        let mut page = vec![if screen { 24 } else { 0 }; width * height * PAGES];
        if screen {
            // Lines of letters: 5 by 9 dots each, as hard edges as real ones.
            let letters: Vec<u64> = (0..60)
                .map(|_| u64::from(random.next()) << 13 ^ u64::from(random.next()))
                .collect();
            for row in 0..height * PAGES / 18 {
                let length = 40 + random.next() as usize % 190;
                for column in 0..length {
                    let letter = letters[random.next() as usize % letters.len()];
                    if random.next() % 6 == 0 {
                        continue;
                    }
                    for dot in 0..45 {
                        if letter >> dot & 1 == 1 {
                            page[(row * 18 + 4 + dot / 5) * width + 8 + column * 8 + dot % 5] = 210;
                        }
                    }
                }
            }
        } else {
            for (at, pixel) in page.iter_mut().enumerate() {
                let (x, y) = ((at % width) as f32, (at / width) as f32);
                let light = (x / 90.0).sin() + (y / 70.0).cos() + (x * y / 40_000.0).sin();
                *pixel = (118.0 + 28.0 * light) as u8 + (random.next() % 5) as u8;
            }
        }
        Self { screen, width, height, page, n: 0 }
    }

    pub fn draw(&mut self) -> I420Buffer {
        let mut picture = I420Buffer::new(self.width as u32, self.height as u32);
        let (stride, ..) = picture.strides();
        assert_eq!(stride as usize, self.width);
        let (y, u, v) = picture.data_mut();
        let turn = (FPS * 4) as usize;
        let moved = self.n / turn * turn / 2 + (self.n % turn).min(turn / 2);
        let (across, down) = if self.screen { (0, moved * 6) } else { (self.n * 3, self.n * 2) };
        let end = self.height * (PAGES - 1);
        let from = (down % end) * self.width + across % self.width;
        y.copy_from_slice(&self.page[from..from + self.width * self.height]);
        u.fill(124);
        v.fill(132);
        write_time(y, self.width, now_ms() as u64 as u32);
        self.n += 1;
        picture
    }
}

/// The time goes into the picture as 40 squares in the first rows: 32 bits, and 8 to check them.
const SQUARES: usize = 40;

fn check(time: u32) -> u8 {
    time.to_be_bytes().iter().fold(0x5A, |sum, it| sum ^ it.rotate_left(3) ^ sum.rotate_left(1))
}

fn write_time(y: &mut [u8], width: usize, time: u32) {
    let side = width / SQUARES;
    let word = u64::from(time) << 8 | u64::from(check(time));
    for row in y.chunks_exact_mut(width).take(side) {
        for (n, square) in row.chunks_exact_mut(side).enumerate().take(SQUARES) {
            square.fill(if word >> (SQUARES - 1 - n) & 1 == 1 { 235 } else { 16 });
        }
    }
}

/// None if there is no time in it, or if it cannot be read.
pub fn read_time(y: &[u8], stride: usize, width: usize) -> Option<u32> {
    let side = width as f32 / SQUARES as f32;
    let row = (side / 2.0) as usize;
    let word = (0..SQUARES).try_fold(0u64, |word, n| {
        let light = *y.get(row * stride + ((n as f32 + 0.5) * side) as usize)?;
        Some(word << 1 | u64::from(light > 128))
    })?;
    let time = (word >> 8) as u32;
    (check(time) == word as u8).then_some(time)
}

/// Counts the pictures of the other side.
#[derive(Clone, Default)]
pub struct Seen(Arc<Mutex<Record>>);

pub type OnFrame = Box<dyn Fn(BoxVideoFrame) + Send>;

#[derive(Default)]
pub struct Record {
    pub frames: u64,
    pub size: (u32, u32),
    pub kind: String,
    /// When each came, and how long it was on its way if it says so.
    pub times: Vec<(f64, Option<f64>)>,
    /// It holds the track, and after the end of a call no picture comes to wake it.
    task: Option<tokio::task::AbortHandle>,
    on_frame: Option<OnFrame>,
}

impl Seen {
    pub fn read<T>(&self, look: impl FnOnce(&Record) -> T) -> T {
        look(&self.0.lock().expect("poisoned"))
    }

    /// Whoever draws the pictures.
    pub fn on_frame(&self, show: impl Fn(BoxVideoFrame) + Send + 'static) {
        self.0.lock().expect("poisoned").on_frame = Some(Box::new(show));
    }

    pub fn stop(&self) {
        if let Some(task) = self.0.lock().expect("poisoned").task.take() {
            task.abort();
        }
    }

    pub fn watch(&self, track: RtcVideoTrack) {
        self.stop();
        let mut record = self.0.lock().expect("poisoned");
        (record.frames, record.times) = (0, vec![]);
        let to = Arc::downgrade(&self.0);
        let task = tokio::spawn(async move {
            // The newest only: a late picture is worth nothing.
            let mut stream = NativeVideoStream::new(track);
            while let Some(frame) = stream.next().await {
                let Some(to) = to.upgrade() else { break };
                let time = now_ms();
                let (width, height) = (frame.buffer.width(), frame.buffer.height());
                let stamp = |picture: &I420Buffer| {
                    read_time(picture.data().0, picture.strides().0 as usize, width as usize)
                };
                let stamp = match frame.buffer.as_i420() {
                    Some(picture) => stamp(picture),
                    None => stamp(&frame.buffer.to_i420()),
                };
                let mut record = to.lock().expect("poisoned");
                record.frames += 1;
                record.size = (width, height);
                record.kind = format!("{:?}", frame.buffer.buffer_type());
                let delay = stamp.map(|it| f64::from((time as u64 as u32).wrapping_sub(it) as i32));
                record.times.push((time, delay));
                if let Some(show) = &record.on_frame {
                    show(frame);
                }
            }
        });
        record.task = Some(task.abort_handle());
    }
}

#[cfg(test)]
mod tests {
    use libwebrtc::video_frame::VideoBuffer;

    use super::*;

    #[test]
    fn the_time_can_be_read_and_a_wrong_one_is_refused() {
        let mut y = vec![90; 1280 * 40];
        assert_eq!(read_time(&y, 1280, 1280), None);
        write_time(&mut y, 1280, 0xDEAD_BEEF);
        assert_eq!(read_time(&y, 1280, 1280), Some(0xDEAD_BEEF));
        y[16 * 1280..17 * 1280][32 * 3..32 * 4].fill(16);
        y[16 * 1280..17 * 1280][32 * 2..32 * 3].fill(16);
        assert_eq!(read_time(&y, 1280, 1280), None);
    }

    #[test]
    fn the_test_pictures_move() {
        for screen in [false, true] {
            let mut test = TestPicture::new(screen);
            let (first, second) = (test.draw(), test.draw());
            let rows = 60 * first.width() as usize..;
            assert_ne!(first.data().0[rows.clone()], second.data().0[rows]);
        }
    }
}
