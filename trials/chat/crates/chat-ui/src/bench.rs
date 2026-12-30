//! Scrolls the list by itself and logs the time between frames. The first half goes up through
//! messages that have never been laid out; the second half comes back.
use gpui::{Entity, Instant, Window, px};

use crate::Chat;

struct Bench {
    chat: Entity<Chat>,
    frames: usize,
    total: usize,
    step: f32,
    last: Instant,
    times: Vec<f32>,
}

pub fn start(chat: Entity<Chat>, frames: usize, step: f32, window: &mut Window) {
    let bench =
        Bench { chat, frames: 0, total: frames, step, last: Instant::now(), times: Vec::new() };
    window.on_next_frame(move |window, cx| next(bench, window, cx));
}

fn next(mut bench: Bench, window: &mut Window, cx: &mut gpui::App) {
    let now = Instant::now();
    if bench.frames > 0 {
        bench.times.push((now - bench.last).as_secs_f32() * 1e3);
    }
    bench.last = now;
    bench.frames += 1;
    if bench.frames > bench.total {
        let line = summary(&mut bench.times);
        log::info!("BENCH step={}px frame interval: {line}", bench.step);
        return;
    }
    let direction = if bench.frames <= bench.total / 2 { -1. } else { 1. };
    let step = bench.step * direction;
    bench.chat.update(cx, |chat, cx| {
        chat.list.scroll_by(px(step));
        cx.notify();
    });
    window.on_next_frame(move |window, cx| next(bench, window, cx));
}

fn summary(times: &mut [f32]) -> String {
    if times.is_empty() {
        return "no frames".into();
    }
    times.sort_by(f32::total_cmp);
    let at = |q: f32| times[((times.len() - 1) as f32 * q) as usize];
    let mean = times.iter().sum::<f32>() / times.len() as f32;
    format!(
        "n={} mean={mean:.2}ms ({:.0}/s) p50={:.2} p95={:.2} p99={:.2} max={:.2}",
        times.len(),
        1000. / mean,
        at(0.5),
        at(0.95),
        at(0.99),
        at(1.)
    )
}
