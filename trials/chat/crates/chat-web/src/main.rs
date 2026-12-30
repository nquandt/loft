//! Web start program: single-threaded wasm on stable Rust, so no special server headers.

#[cfg(not(target_family = "wasm"))]
fn main() {
    eprintln!("This builds for wasm32 only: scripts/web.mjs");
}

#[cfg(target_family = "wasm")]
fn main() {
    web::start();
}

#[cfg(target_family = "wasm")]
mod web {
    use chat_ui::{Assets, Chat, Env};
    use gpui::{Application, ApplicationHandle, Entity, WindowOptions};
    use gpui_platform_web::{CanvasFontFallback, WebBackendPreference, WebPlatform, init_logging};
    use std::{cell::RefCell, rc::Rc};
    use wasm_bindgen::prelude::*;

    thread_local! {
        static APP: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
        static CHAT: RefCell<Option<Entity<Chat>>> = const { RefCell::new(None) };
    }

    fn query(name: &str) -> Option<String> {
        let search = web_sys::window()?.location().search().ok()?;
        search
            .trim_start_matches('?')
            .split('&')
            .filter_map(|pair| pair.split_once('='))
            .find_map(|(key, value)| (key == name).then(|| value.to_string()))
    }

    pub fn start() {
        init_logging();
        let matches = |rule| {
            web_sys::window()
                .and_then(|w| w.match_media(rule).ok().flatten())
                .is_some_and(|m| m.matches())
        };
        let touch = matches("(pointer: coarse)");
        // Only Safari knows -webkit-touch-callout.
        let blurred_top = matches("(display-mode: standalone)")
            && web_sys::css::supports_with_value("-webkit-touch-callout", "none").unwrap_or(false);
        let backend = match query("gpu").as_deref() {
            Some("webgl") => WebBackendPreference::WebGl,
            Some("webgpu") => WebBackendPreference::WebGpu,
            _ => WebBackendPreference::Auto,
        };
        // CJK fonts are many megabytes, so the browser draws those characters and the emoji.
        let platform = WebPlatform::new_with_backend_and_font_fallback(
            false,
            backend,
            CanvasFontFallback::EmojiAndCjk,
        );
        let app = Application::with_platform(Rc::new(platform)).with_assets(Assets).run_embedded(
            move |cx| {
                let env = Env { touch, browser_paste: true, blurred_top };
                chat_ui::open(env, WindowOptions::default(), cx, |chat, window, _| {
                    CHAT.set(Some(chat.clone()));
                    window.on_next_frame(|window, _| window.on_next_frame(|_, _| ready()));
                    if let Some(frames) = query("bench").and_then(|v| v.parse().ok()) {
                        let step = query("step").and_then(|v| v.parse().ok()).unwrap_or(40.);
                        Chat::start_bench(&chat, frames, step, window);
                    }
                });
            },
        );
        // The browser owns the event loop: keep the app for the life of the page.
        APP.set(Some(app));
    }

    /// Two frames are drawn: tell the page to remove its splash.
    fn ready() {
        if let Some(window) = web_sys::window()
            && let Ok(event) = web_sys::Event::new("chat-ready")
        {
            window.dispatch_event(&event).ok();
        }
    }

    /// The app's state as JSON, for browser tests and the debug overlay.
    #[wasm_bindgen]
    pub fn chat_state() -> Option<String> {
        APP.with_borrow(|app| {
            CHAT.with_borrow(|chat| {
                Some(
                    app.as_ref()?
                        .read(|cx| chat.as_ref().map(|chat| chat.read(cx).snapshot(cx)))?,
                )
            })
        })
    }
}
