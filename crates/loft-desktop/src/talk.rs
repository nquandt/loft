//! Shows the calls in the interface, and brings them what the person taps.

use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, Mutex, PoisonError},
    time::Duration,
};

use gpui::{AnyWindowHandle, App, AppContext as _, ImageFrame, RenderImage};
use loft_call::{Action, Calls, Options, Phase, Picture, Shows, State};
use loft_client::{ConversationId, Handle, Route};
use loft_ui::{
    Call, CallAction, CallChoices, CallNumbers, CallPhase, PictureNumbers, set_call,
    set_call_choices, set_call_picture,
};
use tokio::sync::{Notify, mpsc};

use crate::calls;

pub struct Talking {
    /// It holds the client, which ends only without it.
    calls: RefCell<Option<Calls>>,
    /// This file is there if the person wants to see how good the connection is.
    numbers: PathBuf,
    window: RefCell<Option<AnyWindowHandle>>,
}

/// `folder` holds what this person chose.
pub fn start(handle: &Handle, folder: &Path, cx: &mut App) -> Option<Rc<Talking>> {
    let mut events = handle.take_calls()?;
    let (show, mut shown) = mpsc::unbounded_channel();
    // One place for one picture. If the window is slow, a newer picture takes the place of the
    // one that waits, so what one sees is never old.
    let newest = Arc::new((Mutex::new(None::<Picture>), Notify::new()));
    let put = newest.clone();
    let calls = calls::start(
        handle,
        Options::default(),
        move |state| {
            show.send(state).ok();
        },
        move |picture| {
            *put.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(picture);
            put.1.notify_one();
        },
    );
    let calls = calls.inspect_err(|error| log::error!("no calls: {error}")).ok()?;
    let numbers = folder.join("call-numbers");
    calls.act(Action::Numbers(numbers.exists()));
    let calls = RefCell::new(Some(calls));
    let talking = Rc::new(Talking { calls, numbers, window: RefCell::default() });

    let this = talking.clone();
    cx.spawn(async move |_| {
        while let Some(event) = events.recv().await {
            if let Some(calls) = &*this.calls.borrow() {
                calls.hear(calls::heard(event));
            }
        }
    })
    .detach();
    let this = talking.clone();
    cx.spawn(async move |cx| {
        while let Some(state) = shown.recv().await {
            cx.update(|cx| this.show(state, cx));
        }
    })
    .detach();
    cx.spawn(async move |cx| {
        loop {
            newest.1.notified().await;
            let picture = newest.0.lock().unwrap_or_else(PoisonError::into_inner).take();
            let Some(picture) = picture else { continue };
            let image = cx.background_spawn(async move { image(&picture) }).await;
            cx.update(|cx| {
                let wanted =
                    cx.global::<loft_ui::Host>().call.as_ref().is_some_and(|it| it.they_show);
                if wanted {
                    set_call_picture(image, cx);
                }
            });
        }
    })
    .detach();
    // The other side should not wait for silence to notice.
    let this = talking.clone();
    cx.on_window_closed(move |cx, _| {
        if cx.windows().is_empty() {
            this.end();
        }
    })
    .detach();
    Some(talking)
}

impl Talking {
    pub fn choices(&self) -> CallChoices {
        CallChoices { numbers: self.numbers.exists(), sharp: None }
    }

    pub fn connect(&self, window: AnyWindowHandle) {
        *self.window.borrow_mut() = Some(window);
    }

    /// Hangs up, and lets go of the client.
    pub fn end(&self) {
        drop(self.calls.borrow_mut().take());
    }

    pub fn act(&self, action: CallAction, cx: &mut App) {
        let action = match action {
            CallAction::Start(ConversationId(peer)) => Action::Start(peer),
            CallAction::Answer => Action::Answer,
            CallAction::HangUp => Action::HangUp,
            CallAction::Mute(on) => Action::Mute(on),
            CallAction::Numbers(on) => {
                let kept =
                    if on { fs::write(&self.numbers, "") } else { fs::remove_file(&self.numbers) };
                if let Err(error) = kept {
                    log::warn!("the choice for calls was not kept: {error}");
                }
                set_call_choices(CallChoices { numbers: on, sharp: None }, cx);
                Action::Numbers(on)
            }
            // The interface offers none of them here.
            CallAction::Speaker(_)
            | CallAction::Camera(_)
            | CallAction::Screen(_)
            | CallAction::Sharp(_) => return,
        };
        if let Some(calls) = &*self.calls.borrow() {
            calls.act(action);
        }
    }

    fn show(&self, state: Option<State>, cx: &mut App) {
        let rings = |call: Option<&Call>| call.is_some_and(|it| it.phase == CallPhase::Ringing);
        let before = rings(cx.global::<loft_ui::Host>().call.as_ref());
        let call = state.map(shown);
        let now = rings(call.as_ref());
        if !call.as_ref().is_some_and(|it| it.they_show) {
            set_call_picture(None, cx);
        }
        set_call(call, cx);
        if now && !before {
            let window = *self.window.borrow();
            if let Some(window) = window {
                window.update(cx, |_, window, _| window.request_attention()).ok();
            }
        }
    }
}

fn image(picture: &Picture) -> Option<Arc<RenderImage>> {
    let (width, height) = picture.size();
    let frame = ImageFrame::from_bgra(width, height, picture.to_bgra(), Duration::ZERO);
    frame.ok().map(|frame| Arc::new(RenderImage::from_frames([frame])))
}

fn shown(state: State) -> Call {
    Call {
        conversation: ConversationId(state.peer),
        phase: match state.phase {
            Phase::Calling => CallPhase::Calling,
            Phase::Ringing => CallPhase::Ringing,
            Phase::Connecting => CallPhase::Connecting,
            Phase::Talking => CallPhase::Talking,
            Phase::Ended(why) => CallPhase::Ended(why),
        },
        route: state.direct.map(|direct| if direct { Route::Direct } else { Route::Relay }),
        muted: state.muted,
        paused: state.paused,
        they_are_muted: state.they_are_muted,
        they_show: state.they_show != Shows::Nothing,
        speaker: None,
        camera: None,
        screen: None,
        seconds: state.seconds,
        numbers: state.numbers.map(|it| CallNumbers {
            trip: it.trip,
            lost: it.lost,
            delay: it.delay,
            picture: it.picture.map(|it| PictureNumbers {
                size: it.size,
                frames: it.frames,
                rate: it.rate,
                lost: it.lost,
                delay: it.delay,
            }),
        }),
    }
}
