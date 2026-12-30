//! Desktop start program.
//!   cargo run --profile desktop -p chat-desktop
//!   CHAT_BENCH=600   scroll by itself for 600 frames, log frame times, quit
//!   CHAT_QUIET=1     open the window without taking the focus
use chat_ui::{Assets, Chat, Env};
use gpui::{App, Bounds, QuitMode, WindowBounds, WindowOptions, px, size};

#[cfg(feature = "shot")]
mod shot;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    #[cfg(feature = "shot")]
    if let Some(folder) = std::env::var_os("CHAT_SHOT") {
        return shot::run(folder.into());
    }
    let bench: Option<usize> = std::env::var("CHAT_BENCH").ok().and_then(|v| v.parse().ok());
    let quiet = std::env::var_os("CHAT_QUIET").is_some();
    gpui_platform::application()
        .with_assets(Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(800.)),
                    cx,
                ))),
                focus: !quiet,
                window_min_size: Some(size(px(340.), px(400.))),
                // Else the bench measures the limit for inactive windows.
                inactive_frame_interval: bench
                    .is_none()
                    .then_some(std::time::Duration::from_millis(33)),
                ..Default::default()
            };
            chat_ui::open(Env::default(), options, cx, move |chat, window, cx| {
                if let Some(frames) = bench {
                    Chat::start_bench(&chat, frames, 40., window);
                    cx.spawn(async move |cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(5 + frames as u64 / 50))
                            .await;
                        cx.update(|cx| cx.quit());
                    })
                    .detach();
                } else if !quiet {
                    cx.activate(true);
                }
            });
        });
}
