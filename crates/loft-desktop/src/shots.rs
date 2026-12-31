//! Every screen as a PNG file: phone and desktop size, dark and light. No window appears.

use std::{cell::RefCell, fs::File, path::Path, rc::Rc, sync::Arc};

use gpui::{
    AnyWindowHandle, AppContext as _, Bounds, Point, TestAppContext, WindowAppearance,
    WindowBounds, WindowOptions, px, size,
};
use loft_ui::{Assets, Host, Notifications, Update, Updates, testing};

pub fn run(folder: &Path) {
    std::fs::create_dir_all(folder).expect("make the folder");
    let text = gpui_platform::current_text_system();
    for (form, width, height) in [("desktop", 1040., 720.), ("phone", 390., 760.)] {
        for (theme, look) in [("dark", WindowAppearance::Dark), ("light", WindowAppearance::Light)]
        {
            for scene in testing::SCENES.iter().chain(&["home-screen"]) {
                let mut cx = TestAppContext::builder()
                    .with_assets(Arc::new(Assets))
                    .with_text_system(text.clone())
                    .with_renderer_factory(gpui_platform::current_headless_renderer)
                    .build();
                let phone = form == "phone";
                let host = Host {
                    touch: phone,
                    look: Some(look),
                    home_screen_first: *scene == "home-screen",
                    notifications: if *scene == "home-screen" {
                        Notifications::None
                    } else {
                        Notifications::Off
                    },
                    turn_on_notifications: Some(Rc::new(|_| {})),
                    files: Some(Rc::new(testing::System::default())),
                    share: phone.then(|| Rc::new(|_: &str| {}) as Rc<_>),
                    updates: (*scene == "settings" && !phone).then(|| Updates {
                        state: Update::Found("0.2.0".into()),
                        by_itself: false,
                    }),
                    update: Some(Rc::new(|_, _| {})),
                    ..Host::default()
                };
                let bounds = Bounds::new(Point::default(), size(px(width), px(height)));
                let options = WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    focus: false,
                    show: false,
                    ..Default::default()
                };
                let slot: Rc<RefCell<Option<AnyWindowHandle>>> = Rc::default();
                cx.update(|cx| {
                    let slot = slot.clone();
                    let handle = testing::start(scene, cx);
                    loft_ui::open(handle, host, options, cx, move |loft, window, cx| {
                        loft.update(cx, |loft, cx| testing::visit(loft, scene, window, cx));
                        *slot.borrow_mut() = Some(window.window_handle());
                    });
                });
                cx.run_until_parked();
                // The offline strip has patience.
                cx.advance_clock(std::time::Duration::from_secs(5));
                cx.run_until_parked();
                let window = slot.borrow_mut().take().expect("the window is open");
                cx.platform().window(window).expect("window").simulate_scale_factor_change(2.);
                save(&mut cx, window, &folder.join(format!("{form}-{theme}-{scene}.png")));
            }
        }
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
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    let mut encoder = png::Encoder::new(File::create(path).expect("create"), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header().and_then(|mut w| w.write_image_data(&pixels)).expect("write");
}
