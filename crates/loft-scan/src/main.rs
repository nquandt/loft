//! Reads QR codes for `web/camera.js`, in browsers that cannot do it themselves. The page loads it
//! only when someone scans. It gives the page one function, `readCode`: grey pixels, width and
//! height in, the text or null out.

#[cfg(not(target_family = "wasm"))]
fn main() {
    eprintln!(
        "This program is for browsers. crates/loft-web/build.mjs puts it beside the web app."
    );
}

#[cfg(target_family = "wasm")]
fn main() {
    use js_sys::{Reflect, Uint8Array};
    use wasm_bindgen::{JsValue, closure::Closure};

    let read = Closure::<dyn Fn(Uint8Array, usize, usize) -> JsValue>::new(
        |grey: Uint8Array, width: usize, height: usize| {
            let grey = grey.to_vec();
            if width == 0 || grey.len() != width.saturating_mul(height) {
                return JsValue::NULL;
            }
            let mut image = rqrr::PreparedImage::prepare_from_greyscale(width, height, |x, y| {
                grey.get(y * width + x).copied().unwrap_or_default()
            });
            let text = image.detect_grids().iter().find_map(|grid| Some(grid.decode().ok()?.1));
            text.map_or(JsValue::NULL, JsValue::from)
        },
    );
    Reflect::set(&js_sys::global(), &"readCode".into(), &read.into_js_value())
        .unwrap_or_else(|error: JsValue| wasm_bindgen::throw_val(error));
}
