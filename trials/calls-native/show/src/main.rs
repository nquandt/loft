//! `show measure`: what it costs to draw 30 pictures a second, without a window on the screen.
//! `show live`: a real browser sends pictures, and this draws them offscreen (test/show.mjs).
//! `show call ...`: the same in a window, for a person. It takes what `call serve` takes.

use std::{
    cell::Cell,
    process::Command,
    rc::Rc,
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use call::{
    now_ms,
    picture::{FPS, Seen, TestPicture, read_time},
    serve,
};
use gpui::{
    AnyWindowHandle, App, AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement,
    Point, Render, Styled, TaskExt as _, TestAppContext, Window, WindowBounds, WindowOptions,
    black, div, px, size,
};
use libwebrtc::video_frame::BoxVideoBuffer;
use show::Picture;

#[derive(Clone, Copy, PartialEq)]
enum Way {
    /// Draws the window again without a picture, to know what the rest costs.
    Nothing,
    #[cfg(target_os = "macos")]
    Surface,
    Image,
    /// GPUI keeps at most 64 MB of images that nobody draws, so this does not leak.
    ImageKept,
    /// Wrong on purpose: shows that the measurement finds a leak.
    #[cfg(target_os = "macos")]
    Leak,
}

const WAYS: &[(&str, Way)] = &[
    ("no picture", Way::Nothing),
    #[cfg(target_os = "macos")]
    ("surface", Way::Surface),
    ("image", Way::Image),
    ("image, never dropped", Way::ImageKept),
    #[cfg(target_os = "macos")]
    ("surface, kept on purpose", Way::Leak),
];

struct View(Option<Picture>);

impl View {
    fn put(&mut self, picture: Option<Picture>, forget: bool, cx: &mut Context<Self>) {
        let old = std::mem::replace(&mut self.0, picture);
        if let Some(old) = old
            && forget
        {
            old.forget(cx);
        }
        cx.notify();
    }
}

impl Render for View {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(black()).children(self.0.as_ref().map(Picture::draw))
    }
}

struct Maker {
    way: Way,
    leaked: Vec<Picture>,
    #[cfg(target_os = "macos")]
    buffers: show::mac::Buffers,
}

impl Maker {
    fn new(way: Way) -> Self {
        Self {
            way,
            leaked: vec![],
            #[cfg(target_os = "macos")]
            buffers: Default::default(),
        }
    }

    fn picture(&mut self, buffer: &BoxVideoBuffer) -> Result<Option<Picture>> {
        Ok(match self.way {
            Way::Nothing => None,
            #[cfg(target_os = "macos")]
            Way::Surface => Some(self.buffers.picture(buffer)?),
            #[cfg(target_os = "macos")]
            Way::Leak => {
                self.leaked.push(self.buffers.picture(buffer)?);
                self.leaked.last().cloned()
            }
            Way::Image | Way::ImageKept => Some(Picture::image(buffer)?),
        })
    }
}

/// Megabytes, with what the graphics card shares with the program.
fn memory() -> Result<f64> {
    let id = std::process::id().to_string();
    let out = Command::new("footprint").args(["-f", "bytes", &id]).output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|it| it.contains("Footprint:")).context("no footprint")?;
    let number = line.split("Footprint:").nth(1).and_then(|it| it.split_whitespace().next());
    Ok(number.context("no number")?.parse::<f64>()? / 1e6)
}

/// Processor seconds of this program.
fn processor() -> Result<f64> {
    let id = std::process::id().to_string();
    let out = Command::new("ps").args(["-o", "time=", "-p", &id]).output()?;
    let text = String::from_utf8(out.stdout)?;
    let (minutes, seconds) = text.trim().split_once(':').context("time")?;
    Ok(minutes.parse::<f64>()? * 60.0 + seconds.parse::<f64>()?)
}

fn offscreen() -> TestAppContext {
    TestAppContext::builder()
        .with_text_system(gpui_platform::current_text_system())
        .with_renderer_factory(gpui_platform::current_headless_renderer)
        .build()
}

fn options(show: bool) -> WindowOptions {
    let bounds = Bounds::new(Point::default(), size(px(1280.), px(720.)));
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        focus: show,
        show,
        ..Default::default()
    }
}

fn open(cx: &mut TestAppContext) -> Result<(AnyWindowHandle, Entity<View>)> {
    let view = cx.update(|cx| cx.new(|_| View(None)));
    let root = view.clone();
    let slot: Rc<Cell<Option<AnyWindowHandle>>> = Rc::default();
    let opened = slot.clone();
    cx.update(|cx| {
        cx.open_window(options(false), move |window, _| {
            opened.set(Some(window.window_handle()));
            root
        })
        .detach_and_log_err(cx);
    });
    cx.run_until_parked();
    let window = slot.get().context("no window")?;
    cx.platform().window(window).context("window")?.simulate_scale_factor_change(2.);
    Ok((window, view))
}

fn draw(cx: &mut TestAppContext, view: &Entity<View>, picture: Option<Picture>, forget: bool) {
    view.update(cx, |view, cx| view.put(picture, forget, cx));
    cx.run_until_parked_with_frame();
}

/// The time that the window shows, as a check that the right picture is there.
fn shown_time(cx: &mut TestAppContext, window: AnyWindowHandle) -> Result<Option<u32>> {
    let image = cx.capture_screenshot(window)?;
    let width = image.size().width.0 as usize;
    let green: Vec<u8> = image.as_bytes().as_chunks::<4>().0.iter().map(|it| it[1]).collect();
    Ok(read_time(&green, width, width))
}

fn measure(seconds: u32, rude: bool) -> Result<()> {
    let mut test = TestPicture::new(true);
    // Made before, so that making them does not count.
    let frames: Vec<BoxVideoBuffer> =
        (0..60).map(|_| Box::new(test.draw()) as BoxVideoBuffer).collect();
    println!("1920 x 1080, 30 pictures a second, a window of 2560 x 1440 dots, {seconds} s each");
    println!("| Way | Processor | To make one | To draw one | Memory before | after |");
    println!("| --- | --- | --- | --- | --- | --- |");
    for &(name, way) in WAYS {
        let mut cx = offscreen();
        let (window, view) = open(&mut cx)?;
        let mut maker = Maker::new(way);
        for frame in &frames[..10] {
            let picture = maker.picture(frame)?;
            draw(&mut cx, &view, picture, way != Way::ImageKept);
        }
        let (before, used, start) = (memory()?, processor()?, Instant::now());
        let (mut making, mut drawing) = (Duration::ZERO, Duration::ZERO);
        let count = seconds * FPS;
        for n in 0..count {
            thread::sleep((Duration::from_secs(1) * n / FPS).saturating_sub(start.elapsed()));
            let began = Instant::now();
            let picture = maker.picture(&frames[n as usize % frames.len()])?;
            making += began.elapsed();
            let began = Instant::now();
            draw(&mut cx, &view, picture, way != Way::ImageKept);
            drawing += began.elapsed();
        }
        let share = (processor()? - used) / start.elapsed().as_secs_f64() * 100.0;
        println!(
            "| {name} | {share:.1} % | {:.2} ms | {:.2} ms | {before:.0} MB | {:.0} MB |",
            making.as_secs_f64() * 1e3 / f64::from(count),
            drawing.as_secs_f64() * 1e3 / f64::from(count),
            memory()?,
        );
        if way != Way::Nothing {
            ensure!(shown_time(&mut cx, window)?.is_some(), "{name}: the picture is not there");
            draw(&mut cx, &view, None, true);
        }
        ensure!(shown_time(&mut cx, window)?.is_none(), "{name}: the picture stays");
        cx.update_window(window, |_, window, _| window.remove_window())?;
        cx.run_until_parked();
    }
    println!("\nOpened and closed, 60 pictures each time. Memory after 1, 10, 20 and 40 times:");
    for &(name, way) in WAYS.iter().filter(|(_, way)| !matches!(way, Way::Nothing)) {
        let mut cx = offscreen();
        let mut sizes = vec![];
        for turn in 1..=40 {
            let (window, view) = open(&mut cx)?;
            let mut maker = Maker::new(way);
            for frame in &frames {
                let picture = maker.picture(frame)?;
                draw(&mut cx, &view, picture, way != Way::ImageKept);
            }
            draw(&mut cx, &view, None, way != Way::ImageKept);
            // GPUI crashes if the window goes while the graphics card still draws a surface: its
            // answer needs a cache that went with the window.
            if !rude {
                thread::sleep(Duration::from_millis(50));
            }
            cx.update_window(window, |_, window, _| window.remove_window())?;
            drop(view);
            cx.run_until_parked();
            if [1, 10, 20, 40].contains(&turn) {
                sizes.push(format!("{:.0} MB", memory()?));
            }
        }
        println!("{name}: {}", sizes.join(", "));
    }
    Ok(())
}

type Slot = Arc<Mutex<Option<BoxVideoBuffer>>>;

/// The call runs in its own threads. The newest picture waits in the slot.
fn serve(args: Vec<String>) -> (Slot, tokio::sync::watch::Receiver<u64>) {
    let (slot, seen) = (Slot::default(), Seen::default());
    let (tell, told) = tokio::sync::watch::channel(0);
    let to = slot.clone();
    seen.on_frame(move |frame| {
        *to.lock().expect("poisoned") = Some(frame.buffer);
        tell.send_modify(|n| *n += 1);
    });
    thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().expect("start tokio");
        if let Err(error) = runtime.block_on(serve::run(args.into_iter(), seen)) {
            eprintln!("{error:#}");
            std::process::exit(1);
        }
    });
    (slot, told)
}

/// Draws what the browser sends, and says each second what came out at the end.
fn live(args: Vec<String>) -> Result<()> {
    let (slot, _) = serve(args);
    let mut cx = offscreen();
    let (window, view) = open(&mut cx)?;
    let mut maker = Maker::new(WAYS[1].1);
    let (mut drawn, mut used, mut start) = (0, processor()?, Instant::now());
    loop {
        if let Some(buffer) = slot.lock().expect("poisoned").take() {
            let picture = maker.picture(&buffer)?;
            draw(&mut cx, &view, picture, true);
            drawn += 1;
        }
        if start.elapsed() > Duration::from_secs(2) {
            let share = (processor()? - used) / start.elapsed().as_secs_f64() * 100.0;
            let time = now_ms() as u64 as u32;
            let age = shown_time(&mut cx, window)?.map(|it| time.wrapping_sub(it) as i32);
            #[cfg(target_os = "macos")]
            let copies =
                format!("{} without a copy, {} with", maker.buffers.shared, maker.buffers.copied);
            #[cfg(not(target_os = "macos"))]
            let copies = "";
            println!(
                "live: {:.1} fps drawn | age {age:?} ms | {copies} | {share:.0} % of a core | {:.0} MB",
                f64::from(drawn) / start.elapsed().as_secs_f64(),
                memory()?,
            );
            (drawn, used, start) = (0, processor()?, Instant::now());
        }
        thread::sleep(Duration::from_millis(2));
    }
}

/// NOT RUN YET with a real window: nobody was at the screen.
fn window(args: Vec<String>) {
    let (slot, mut told) = serve(args);
    gpui_platform::application().run(move |cx: &mut App| {
        let view = cx.new(|_| View(None));
        let root = view.clone();
        cx.open_window(options(true), move |_, _| root).detach_and_log_err(cx);
        cx.on_window_closed(|cx, _| cx.quit()).detach();
        cx.activate(true);
        cx.spawn(async move |cx| {
            let mut maker = Maker::new(WAYS[1].1);
            while told.changed().await.is_ok() {
                let Some(buffer) = slot.lock().expect("poisoned").take() else { continue };
                match maker.picture(&buffer) {
                    Ok(picture) => view.update(cx, |view, cx| view.put(picture, true, cx)),
                    Err(error) => eprintln!("draw: {error:#}"),
                }
            }
        })
        .detach();
    });
}

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("measure") => {
            let seconds = args.next().map_or(Ok(10), |it| it.parse())?;
            measure(seconds, args.any(|it| it == "--close-at-once"))?
        }
        Some("live") => live(args.collect())?,
        Some("call") => window(args.collect()),
        _ => println!(
            "show measure [seconds] [--close-at-once]\nshow live ...\nshow call {}",
            serve::HELP
        ),
    }
    Ok(())
}
