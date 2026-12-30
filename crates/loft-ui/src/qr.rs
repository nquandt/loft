//! Draws a link as a QR code.

use gpui::{Bounds, IntoElement, Role, canvas, div, fill, point, prelude::*, px, rgb, size};
use qrcodegen::{QrCode, QrCodeEcc};

/// Readers need this many light modules around the code.
const QUIET: i32 = 4;

/// Dark on light also in the dark look: many readers do not see it the other way round.
pub fn code(link: &str, width: f32) -> impl IntoElement + use<> {
    let code = QrCode::encode_text(link, QrCodeEcc::Medium).ok();
    div()
        .id("qr")
        .role(Role::Image)
        .aria_label("A code for the camera of your other device")
        .debug_selector(|| "qr".into())
        .flex_none()
        .size(px(width))
        .rounded(px(14.))
        .overflow_hidden()
        .bg(rgb(0xFFFFFF))
        .children(code.map(|code| {
            canvas(
                |_, _, _| {},
                move |bounds, (), window, _| {
                    // Whole pixels of the screen, or thin light lines appear between the modules.
                    let scale = window.scale_factor();
                    let all = code.size() + 2 * QUIET;
                    let module =
                        (f32::from(bounds.size.width) * scale / all as f32).floor() / scale;
                    let space = (bounds.size.width - px(module * all as f32)) / 2.;
                    let whole = |at: gpui::Pixels| px((f32::from(at) * scale).round() / scale);
                    let start = point(
                        whole(bounds.origin.x + space) + px(module * QUIET as f32),
                        whole(bounds.origin.y + space) + px(module * QUIET as f32),
                    );
                    for y in 0..code.size() {
                        let mut x = 0;
                        while x < code.size() {
                            let run =
                                (x..code.size()).take_while(|x| code.get_module(*x, y)).count();
                            let run = i32::try_from(run).unwrap_or(0);
                            if run > 0 {
                                let at = point(px(x as f32 * module), px(y as f32 * module));
                                let dark = size(px(run as f32 * module), px(module));
                                window
                                    .paint_quad(fill(Bounds::new(start + at, dark), rgb(0x101114)));
                            }
                            x += run + 1;
                        }
                    }
                },
            )
            .size_full()
        }))
}
