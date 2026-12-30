//! `CHAT_SHOT=<folder>`: draw the app offscreen with the Mac text system and the Metal renderer,
//! press some keys, and write PNG files. No window appears on the screen.
use chat_ui::{Assets, Chat, Env};
use gpui::{AnyWindowHandle, AppContext as _, Entity, TestAppContext, WindowOptions, px, size};
use std::{cell::RefCell, fs::File, path::Path, rc::Rc, sync::Arc};

pub fn run(folder: std::path::PathBuf) {
    std::fs::create_dir_all(&folder).expect("make the folder");
    let text = gpui_platform::current_text_system();
    for (name, width, height) in [("wide", 1280., 800.), ("narrow", 390., 760.)] {
        let mut cx = TestAppContext::builder()
            .with_assets(Arc::new(Assets))
            .with_text_system(text.clone())
            .with_renderer_factory(gpui_platform::current_headless_renderer)
            .build();
        let slot: Rc<RefCell<Option<(Entity<Chat>, AnyWindowHandle)>>> = Rc::default();
        let bounds = gpui::Bounds::new(gpui::Point::default(), size(px(width), px(height)));
        let options = WindowOptions {
            window_bounds: Some(gpui::WindowBounds::Windowed(bounds)),
            focus: false,
            show: false,
            ..Default::default()
        };
        cx.update(|cx| {
            let slot = slot.clone();
            chat_ui::open(Env::default(), options, cx, move |chat, window, _| {
                *slot.borrow_mut() = Some((chat, window.window_handle()));
            });
        });
        cx.run_until_parked();
        let (chat, window) = slot.borrow_mut().take().expect("the window is open");
        cx.platform().window(window).expect("test window").simulate_scale_factor_change(2.);

        save(&mut cx, window, &folder.join(format!("desktop-{name}.png")));
        cx.simulate_input(window, "Sent from the keyboard 🎉 録画");
        cx.simulate_keystrokes(window, "shift-enter");
        cx.simulate_input(window, "second line");
        cx.simulate_keystrokes(window, "enter");
        cx.simulate_input(window, "Still typing");
        cx.simulate_keystrokes(window, "alt-shift-left");
        println!("{name}: {}", cx.read(|cx| chat.read(cx).snapshot(cx)));
        save(&mut cx, window, &folder.join(format!("desktop-{name}-typed.png")));

        // Layout and paint while scrolling up through messages that were never laid out.
        let mut times: Vec<f32> = (0..600)
            .map(|_| {
                cx.update(|cx| {
                    chat.update(cx, |chat, cx| {
                        chat.list.scroll_by(px(-40.));
                        cx.notify();
                    })
                });
                let begin = std::time::Instant::now();
                cx.update_window(window, |_, window, cx| window.draw(cx)).expect("draw");
                begin.elapsed().as_secs_f32() * 1e3
            })
            .collect();
        times.sort_by(f32::total_cmp);
        println!(
            "{name}: layout and paint per scrolled frame p50={:.2} p95={:.2} max={:.2} ms",
            times[300], times[570], times[599]
        );
    }
}

fn save(cx: &mut TestAppContext, window: AnyWindowHandle, path: &Path) {
    for _ in 0..3 {
        cx.update_window(window, |_, window, cx| {
            window.refresh();
            window.draw(cx);
        })
        .expect("draw");
        cx.run_until_parked_with_frame();
    }
    let image = cx.capture_screenshot(window).expect("capture");
    let (width, height) = (u32::from(image.size().width), u32::from(image.size().height));
    let mut pixels = image.into_bytes();
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    let mut encoder =
        png::Encoder::new(File::create(path).expect("create the file"), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().and_then(|mut w| w.write_image_data(&pixels)).expect("write the PNG");
}
