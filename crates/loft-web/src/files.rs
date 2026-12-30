//! Files through `web/files.js`. The bytes stay with the browser as far as possible.

use std::{rc::Rc, sync::Arc, time::Duration};

use gpui::{App, ImageFrame, RenderImage, Task};
use js_sys::{Object, Promise, Reflect, Uint8Array};
use loft_client::{Bytes, Picture};
use loft_ui::{Chosen, Files, Held, Saved};
use wasm_bindgen::{JsCast as _, JsValue};
use wasm_bindgen_futures::JsFuture;

use crate::host::{call, call_with, get};

/// How much is read at once.
const PART: u32 = 256 * 1024;

fn object(fields: &[(&str, JsValue)]) -> JsValue {
    let object = Object::new();
    for (name, value) in fields {
        Reflect::set(&object, &(*name).into(), value).ok();
    }
    object.into()
}

fn number(object: &JsValue, name: &str) -> Option<u32> {
    // Sizes of pictures and numbers of files are whole and small.
    get(object, name).as_f64().map(|n| n as u32)
}

fn bytes(object: &JsValue, name: &str) -> Option<Vec<u8>> {
    get(object, name).dyn_into::<Uint8Array>().ok().map(|bytes| bytes.to_vec())
}

async fn result(promise: JsValue) -> Option<JsValue> {
    JsFuture::from(Promise::resolve(&promise))
        .await
        .inspect_err(|error| log::warn!("files: {error:?}"))
        .ok()
}

/// The page forgets a chosen file with this.
struct Source(u32);

impl Drop for Source {
    fn drop(&mut self) {
        call_with("forgetFile", &self.0.into());
    }
}

/// A file that the page offers for the message box.
pub fn chosen(file: &JsValue) -> Option<Chosen> {
    let source = Source(number(file, "id")?);
    let size = get(file, "size").as_f64()? as u64;
    let picture = || {
        let (width, height) = (number(file, "width")?, number(file, "height")?);
        Some(Picture { width, height, preview: bytes(file, "jpeg")?.into() })
    };
    let open = move |cx: &mut App| {
        // As a whole, or only its number would move in here and the page would forget the file.
        let source = source;
        let (parts, bytes) = Bytes::channel();
        cx.spawn(async move |_| {
            let source = source;
            let mut from = 0;
            while from < size {
                let ask = object(&[
                    ("id", source.0.into()),
                    ("from", (from as f64).into()),
                    ("length", PART.into()),
                ]);
                let part = result(call_with("readFile", &ask)).await;
                let Some(part) = part.and_then(|part| part.dyn_into::<Uint8Array>().ok()) else {
                    return;
                };
                from += u64::from(part.length());
                if part.length() == 0 || parts.send(part.to_vec()).await.is_err() {
                    return;
                }
            }
        })
        .detach();
        bytes
    };
    Some(Chosen {
        name: get(file, "name").as_string()?,
        kind: get(file, "kind").as_string().unwrap_or_default(),
        size,
        picture: picture(),
        open: Box::new(open),
    })
}

pub struct Browser;

impl Files for Browser {
    fn pick(&self, _: &mut App) {
        call("pickFiles", "");
    }

    fn hold(&self, name: &str, kind: &str) -> Rc<dyn Held> {
        let id = call_with("holdFile", &object(&[("name", name.into()), ("kind", kind.into())]));
        Rc::new(Page { id: id.as_f64().unwrap_or_default() as u32 })
    }
}

/// A file on the page.
struct Page {
    id: u32,
}

impl Drop for Page {
    fn drop(&mut self) {
        call_with("dropFile", &self.id.into());
    }
}

impl Held for Page {
    fn add(&self, bytes: Vec<u8>) {
        let bytes = Uint8Array::from(bytes.as_slice()).into();
        call_with("addToFile", &object(&[("id", self.id.into()), ("bytes", bytes)]));
    }

    fn picture(&self, side: u32, cx: &mut App) -> Task<Option<Arc<RenderImage>>> {
        let drawing =
            call_with("drawFile", &object(&[("id", self.id.into()), ("side", side.into())]));
        cx.spawn(async move |_| {
            let drawn = result(drawing).await?;
            let mut pixels = bytes(&drawn, "pixels")?;
            for pixel in pixels.as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            let (width, height) = (number(&drawn, "width")?, number(&drawn, "height")?);
            let frame = ImageFrame::from_bgra(width, height, pixels, Duration::ZERO).ok()?;
            Some(Arc::new(RenderImage::from_frames([frame])))
        })
    }

    fn save(&self, cx: &mut App) -> Task<Saved> {
        let saving = call_with("saveFile", &self.id.into());
        cx.spawn(async move |_| match result(saving).await.and_then(|r| r.as_string()).as_deref() {
            Some("done") => Saved::Done,
            Some("again") => Saved::TapAgain,
            _ => Saved::Failed,
        })
    }
}
