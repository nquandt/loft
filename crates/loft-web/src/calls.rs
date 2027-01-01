//! Joins the calls of the page (`web/call.js`) with the client, which carries their signals, and
//! with the interface.

use data_encoding::HEXLOWER;
use gpui::App;
use js_sys::{Object, Reflect, Uint8Array};
use loft_client::{CallEvent, Command, ConversationId, Handle, Route};
use loft_net::{CallId, CallSignal};
use loft_ui::{Call, CallAction, CallChoices, CallPhase, set_call, set_call_choices};
use wasm_bindgen::{JsCast as _, JsValue};

use crate::host::{self, get};

/// Runs inside the person's tap.
pub fn act(action: CallAction, _: &mut App) {
    match action {
        CallAction::Start(ConversationId(id)) => host::call("startCall", &HEXLOWER.encode(&id)),
        CallAction::Answer => host::call("answerCall", ""),
        CallAction::HangUp => host::call("hangUp", ""),
        CallAction::Speaker(on) => host::call("speaker", if on { "yes" } else { "no" }),
        CallAction::Camera(on) => host::call("camera", if on { "yes" } else { "no" }),
        CallAction::Screen(on) => host::call("screen", if on { "yes" } else { "no" }),
        CallAction::Sharp(on) => host::call("sharp", if on { "yes" } else { "no" }),
        CallAction::Numbers(on) => host::call("showNumbers", if on { "yes" } else { "no" }),
        CallAction::Mute(on) => host::call("mute", if on { "yes" } else { "no" }),
    };
}

pub fn connect(handle: &Handle, cx: &App) {
    let to = handle.clone();
    host::listen_value("sendCall", move |message| match command(&message) {
        Some(command) => to.send(command),
        None => log::error!("the page sent a call signal that nobody knows"),
    });
    let to = handle.clone();
    host::listen_value("sendVoice", move |bytes| {
        if let Ok(bytes) = bytes.dyn_into::<Uint8Array>() {
            to.send(Command::Voice(bytes.to_vec()));
        }
    });
    let app = cx.to_async();
    host::listen_value("callChoices", move |on| {
        let on = |name| get(&on, name).is_truthy();
        let choices = CallChoices { numbers: on("numbers"), sharp: Some(on("sharp")) };
        app.clone().update(|cx| set_call_choices(choices, cx));
    });
    host::call("tellChoices", "");
    let app = cx.to_async();
    host::listen_value("callState", move |state| {
        app.clone().update(|cx| set_call(shown(&state), cx));
    });
    let Some(mut events) = handle.take_calls() else { return };
    cx.spawn(async move |_| {
        while let Some(event) = events.recv().await {
            match event {
                CallEvent::Voice(frame) => {
                    host::call_with("hearVoice", &Uint8Array::from(&frame[..]));
                }
                CallEvent::Rings { conversation, name, call } => {
                    let peer = HEXLOWER.encode(&conversation.0);
                    let more = [("peer", peer.into()), ("name", name.into())];
                    host::call_with("callEvent", &message("ring", &call, more));
                }
                CallEvent::Signal { call, signal } => {
                    host::call_with("callEvent", &from_signal(&call, signal));
                }
            }
        }
    })
    .detach();
}

fn message<const N: usize>(kind: &str, call: &CallId, more: [(&str, JsValue); N]) -> JsValue {
    let object = Object::new();
    let first = [("kind", kind.into()), ("call", HEXLOWER.encode(call).into())];
    for (name, value) in first.into_iter().chain(more) {
        Reflect::set(&object, &name.into(), &value).ok();
    }
    object.into()
}

fn from_signal(call: &CallId, signal: CallSignal) -> JsValue {
    match signal {
        CallSignal::Ring => message("ring", call, []),
        CallSignal::Offer(sdp) => message("offer", call, [("sdp", sdp.into())]),
        CallSignal::Answer(sdp) => message("answer", call, [("sdp", sdp.into())]),
        CallSignal::Candidate(json) => {
            let candidate = js_sys::JSON::parse(&json).unwrap_or_default();
            message("candidate", call, [("candidate", candidate)])
        }
        CallSignal::Mic(on) => message("mic", call, [("on", on.into())]),
        CallSignal::Picture(shows) => message("picture", call, [("shows", shows.into())]),
        CallSignal::Ping(number) => message("ping", call, [("number", number.into())]),
        CallSignal::Pong(number) => message("pong", call, [("number", number.into())]),
        CallSignal::End(reason) => message("end", call, [("reason", reason.into())]),
    }
}

fn command(message: &JsValue) -> Option<Command> {
    let text = |name| get(message, name).as_string();
    let call = HEXLOWER.decode(text("call")?.as_bytes()).ok()?.try_into().ok()?;
    let number = || get(message, "number").as_f64().map(|number| number as u32);
    let signal = match text("kind")?.as_str() {
        "ring" => {
            let conversation = conversation(&text("peer")?)?;
            return Some(Command::Ring { conversation, call });
        }
        "offer" => CallSignal::Offer(text("sdp")?),
        "answer" => CallSignal::Answer(text("sdp")?),
        "candidate" => {
            let json = js_sys::JSON::stringify(&get(message, "candidate")).ok()?;
            CallSignal::Candidate(json.into())
        }
        "mic" => CallSignal::Mic(get(message, "on").is_truthy()),
        "picture" => CallSignal::Picture(text("shows")?),
        "ping" => CallSignal::Ping(number()?),
        "pong" => CallSignal::Pong(number()?),
        "end" => CallSignal::End(text("reason")?),
        _ => return None,
    };
    Some(Command::CallSignal { call, signal })
}

fn conversation(hex: &str) -> Option<ConversationId> {
    Some(ConversationId(HEXLOWER.decode(hex.as_bytes()).ok()?.try_into().ok()?))
}

fn shown(state: &JsValue) -> Option<Call> {
    let text = |name| get(state, name).as_string();
    let on = |name| get(state, name).is_truthy();
    let can = on("canVideo");
    Some(Call {
        conversation: conversation(&text("peer")?)?,
        phase: match text("phase")?.as_str() {
            "calling" => CallPhase::Calling,
            "ringing" => CallPhase::Ringing,
            "connecting" => CallPhase::Connecting,
            "talking" => CallPhase::Talking,
            _ => CallPhase::Ended(text("reason")?),
        },
        route: match text("path").as_deref() {
            Some("direct") => Some(Route::Direct),
            Some("relay") => Some(Route::Relay),
            _ => None,
        },
        muted: on("muted"),
        paused: on("micPaused"),
        they_are_muted: !on("peerMic"),
        // The page draws it.
        they_show: false,
        // What is on can always be switched off.
        camera: (can || on("camera")).then(|| on("camera")),
        screen: (can && host::flag("canShareScreen") || on("screen")).then(|| on("screen")),
        speaker: get(state, "speaker").as_bool(),
        // The page draws them, also over a picture.
        numbers: None,
        seconds: get(state, "seconds").as_f64().unwrap_or_default() as u32,
    })
}
