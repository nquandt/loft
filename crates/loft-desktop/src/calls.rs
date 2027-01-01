//! Joins the calls with the client, which carries what both sides say. The driver of the tests
//! uses this file too, so nothing here knows the interface.

use loft_call::{Calls, Heard, Options, Picture, Say, State};
use loft_client::{CallEvent, Command, ConversationId, Handle};

/// The other person's name in the calls is their conversation. `show` and `see` run on another
/// thread.
pub fn start(
    handle: &Handle,
    options: Options,
    show: impl Fn(Option<State>) + Send + 'static,
    see: impl Fn(Picture) + Send + Sync + 'static,
) -> std::io::Result<Calls> {
    let to = handle.clone();
    let say = move |say| {
        to.send(match say {
            Say::Ring { peer, call } => Command::Ring { conversation: ConversationId(peer), call },
            Say::Signal { call, signal } => Command::CallSignal { call, signal },
            Say::Voice(frame) => Command::Voice(frame),
        });
    };
    Calls::start(options, say, show, see)
}

pub fn heard(event: CallEvent) -> Heard {
    match event {
        CallEvent::Rings { conversation, call, .. } => Heard::Rings { peer: conversation.0, call },
        CallEvent::Signal { call, signal } => Heard::Signal { call, signal },
        CallEvent::Voice(frame) => Heard::Voice(frame),
    }
}
