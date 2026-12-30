//! Opens a push message in the service worker, while loft is closed. It gives the worker one
//! function, `readPush`: the bytes in, a promise of `{ title, text }` or null out.

#[cfg(not(target_family = "wasm"))]
fn main() {
    eprintln!(
        "This program is for browsers. crates/loft-web/build.mjs puts it in the service worker."
    );
}

#[cfg(target_family = "wasm")]
fn main() {
    use js_sys::{Reflect, Uint8Array};
    use wasm_bindgen::{JsValue, closure::Closure};

    let read = Closure::<dyn Fn(Uint8Array) -> js_sys::Promise>::new(|payload: Uint8Array| {
        wasm_bindgen_futures::future_to_promise(async move { read(&payload.to_vec()).await })
    });
    Reflect::set(&js_sys::global(), &"readPush".into(), &read.into_js_value())
        .unwrap_or_else(|error: JsValue| wasm_bindgen::throw_val(error));
}

#[cfg(target_family = "wasm")]
async fn read(payload: &[u8]) -> Result<wasm_bindgen::JsValue, wasm_bindgen::JsValue> {
    use wasm_bindgen::JsValue;

    let store = loft_store::Store::open("loft").await.map_err(|e| e.to_string())?;
    let row = async |key: Vec<u8>| store.get(&key).await.ok().flatten();
    let Some(notice) = loft_client::read_push(payload, row).await else {
        return Ok(JsValue::NULL);
    };
    let result = js_sys::Object::new();
    js_sys::Reflect::set(&result, &"title".into(), &notice.title.into())?;
    js_sys::Reflect::set(&result, &"text".into(), &notice.text.into())?;
    Ok(result.into())
}
