//! The bar of a voice call, above everything while there is one.

use gpui::{Context, Div, FontWeight, Hsla, Role, Stateful, div, prelude::*, px, rgb, white};
use loft_client::Route;

use crate::{CallAction, CallPhase, Host, app::Loft, parts, theme::Theme};

impl Loft {
    pub(crate) fn call_bar(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        let call = cx.global::<Host>().call.clone()?;
        let name = self
            .snapshot
            .conversations
            .iter()
            .find(|c| c.id == call.conversation)
            .map_or("Someone".into(), |c| c.name.clone());
        let status = match &call.phase {
            CallPhase::Calling => "Calling",
            CallPhase::Ringing => "Calls you",
            CallPhase::Connecting => "Connecting",
            CallPhase::Talking if call.paused => "Your microphone is paused",
            CallPhase::Talking if call.they_are_muted => "Their microphone is off",
            CallPhase::Talking => match call.route {
                Some(Route::Direct) => "In a call · Direct",
                Some(Route::Relay) => "In a call · Relay",
                None => "In a call",
            },
            CallPhase::Ended(why) => ended(why),
        };
        let (red, green) = (rgb(0xc9_36_2c).into(), rgb(0x1f_84_47).into());
        let buttons = match call.phase {
            CallPhase::Ringing => vec![
                round("hang-up", "Decline", red, white(), CallAction::HangUp),
                round("phone", "Answer", green, white(), CallAction::Answer),
            ],
            CallPhase::Ended(_) => vec![],
            _ => {
                let (icon, label) =
                    if call.muted { ("mic-off", "Unmute") } else { ("mic", "Mute") };
                let (back, ink) =
                    if call.muted { (theme.ink, theme.bg) } else { (theme.sel, theme.ink) };
                vec![
                    round(icon, label, back, ink, CallAction::Mute(!call.muted)),
                    round("hang-up", "Hang up", red, white(), CallAction::HangUp),
                ]
            }
        };
        Some(
            div()
                .debug_selector(|| "call".into())
                .flex_none()
                .w_full()
                .flex()
                .items_center()
                .gap(px(12.))
                .px(px(14.))
                .py(px(8.))
                .bg(theme.up)
                .border_b_1()
                .border_color(theme.line)
                .child(parts::avatar(&name, 36.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(15.))
                                .line_height(px(20.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(name),
                        )
                        .child(parts::small(status, theme.mid, cx)),
                )
                .children(buttons),
        )
    }
}

fn round(
    icon: &'static str,
    label: &'static str,
    back: Hsla,
    ink: Hsla,
    action: CallAction,
) -> Stateful<Div> {
    div()
        .id(label)
        .role(Role::Button)
        .aria_label(label)
        .debug_selector(move || label.into())
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .size(px(44.))
        .rounded_full()
        .bg(back)
        .cursor_pointer()
        .active(|d| d.opacity(0.7))
        .on_click(move |_, _, cx| {
            if let Some(act) = cx.global::<Host>().calls.clone() {
                act(action);
            }
        })
        .child(parts::icon(icon, 21., ink))
}

/// `why` comes from `web/call.js`, `loft-client` or the other side.
fn ended(why: &str) -> &'static str {
    match why {
        "missed" => "Missed call",
        "declined" => "Cannot talk now",
        "busy" => "In another call",
        "no answer" => "No answer",
        "not here" => "Not here now",
        "no calls" => "Their loft cannot make calls yet",
        "lost" => "The connection was lost",
        "no microphone" => "No microphone. Check that loft may use it.",
        "failed" => "The call did not work",
        "elsewhere" => "Taken on another device",
        _ => "The call ended",
    }
}
