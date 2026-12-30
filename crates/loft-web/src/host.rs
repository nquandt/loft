//! The Rust side of `web/host.js`, which puts one object named `loft` on the page.

use gpui::App;
use js_sys::{Function, Promise, Reflect, Uint8Array};
use loft_client::Command;
use wasm_bindgen::{JsCast as _, JsValue, closure::Closure};
use wasm_bindgen_futures::JsFuture;

fn page() -> JsValue {
    get(&js_sys::global(), "loft")
}

pub fn get(object: &JsValue, name: &str) -> JsValue {
    Reflect::get(object, &name.into()).unwrap_or_default()
}

pub fn flag(name: &str) -> bool {
    get(&page(), name).is_truthy()
}

pub fn text(name: &str) -> Option<String> {
    get(&page(), name).as_string()
}

/// Calls a function of the page at once, so that a tap still counts as a tap.
pub fn call(name: &str, argument: &str) -> JsValue {
    call_with(name, &argument.into())
}

pub fn call_with(name: &str, argument: &JsValue) -> JsValue {
    let page = page();
    let result = get(&page, name)
        .dyn_into::<Function>()
        .and_then(|function| function.call1(&page, argument));
    result.unwrap_or_else(|error| {
        log::error!("{name}: {error:?}");
        JsValue::UNDEFINED
    })
}

/// Gives the page a function to call for the rest of its life.
pub fn listen(name: &str, run: impl Fn(String) + 'static) {
    listen_value(name, move |value| run(value.as_string().unwrap_or_default()));
}

pub fn listen_value(name: &str, run: impl Fn(JsValue) + 'static) {
    let closure = Closure::<dyn Fn(JsValue)>::new(run);
    Reflect::set(&page(), &name.into(), &closure.into_js_value()).ok();
}

/// What a finished push subscription gives.
pub fn push_command(result: &JsValue) -> Option<Command> {
    let bytes = |name| get(result, name).dyn_into::<Uint8Array>().ok().map(|b| b.to_vec());
    Some(Command::EnablePush {
        endpoint: get(result, "endpoint").as_string()?,
        p256dh: bytes("p256dh")?,
        auth: bytes("auth")?,
        vapid_private: bytes("vapidPrivate")?,
    })
}

/// Runs `then` with what a promise of the page gives, or with its error in words.
pub fn wait(
    promise: JsValue,
    cx: &App,
    then: impl FnOnce(Result<JsValue, String>, &mut App) + 'static,
) {
    let promise = Promise::resolve(&promise);
    cx.spawn(async move |cx| {
        let result = JsFuture::from(promise).await.map_err(|error| {
            get(&error, "message").as_string().unwrap_or_else(|| format!("{error:?}"))
        });
        cx.update(|cx| then(result, cx));
    })
    .detach();
}
