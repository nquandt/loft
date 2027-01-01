//! A call. It rings as a card over any screen. Then it lives in the header of its
//! conversation, and on other screens in a small pill.

use gpui::{
    App, Context, Div, FontWeight, Hsla, Role, SharedString, Stateful, div, prelude::*, px, rgb,
    white,
};
use loft_client::{ConversationId, Route};

use crate::{
    Call, CallAction, CallNumbers, CallPhase, Host,
    app::{Loft, Place},
    parts,
    theme::Theme,
};

/// The call of this conversation, if it has one.
pub(crate) fn call_with(conversation: ConversationId, cx: &App) -> Option<&Call> {
    cx.global::<Host>().call.as_ref().filter(|call| call.conversation == conversation)
}

impl Call {
    pub(crate) fn over(&self) -> bool {
        matches!(self.phase, CallPhase::Ended(_))
    }

    pub(crate) fn color(&self, theme: Theme) -> Hsla {
        if self.over() { theme.mid } else { theme.live }
    }

    /// How good the connection is, the most important first. As `describeNumbers` in `video.js`.
    fn numbers(&self) -> Option<(&'static str, Vec<String>)> {
        let numbers = self.numbers.filter(|_| self.phase == CallPhase::Talking)?;
        let CallNumbers { trip, lost, delay, picture } = numbers;
        // More than this and people talk over each other, or miss words.
        let worst = |it: Option<f64>, fair: f64, poor: f64| {
            it.map_or(0, |it| usize::from(it > fair) + usize::from(it > poor))
        };
        let grade = [
            worst(trip, 200., 400.),
            worst(delay, 250., 500.),
            worst(lost, 2., 6.),
            worst(picture.and_then(|it| it.delay), 300., 700.),
            worst(picture.and_then(|it| it.lost), 2., 6.),
        ]
        .into_iter()
        .fold(0, usize::max);
        let word = if numbers == CallNumbers::default() {
            "Measuring"
        } else {
            ["Good", "Fair", "Poor"][grade]
        };
        let lines = [
            trip.map(|it| format!("There and back  {it:.0} ms")),
            delay.map(|it| format!("Sound delay  about {it:.0} ms")),
            lost.map(|it| format!("Sound lost  {it:.1} %")),
        ];
        let picture = picture.into_iter().flat_map(|it| {
            let (width, height) = it.size;
            let rate = it.rate / 1e6;
            [
                Some(format!(
                    "Their picture  {width} × {height} · {:.0} fps · {rate:.1} Mbit/s",
                    it.frames
                )),
                it.delay.map(|it| format!("  Delay  about {it:.0} ms")),
                it.lost.map(|it| format!("  Lost  {it:.1} %")),
            ]
        });
        Some((word, lines.into_iter().chain(picture).flatten().collect()))
    }

    /// The same in one line, for the small card.
    pub(crate) fn short_numbers(&self, theme: Theme) -> Option<(Hsla, String)> {
        let (word, _) = self.numbers()?;
        let numbers = self.numbers?;
        let trip = numbers.trip.map(|it| format!(" · {it:.0} ms")).unwrap_or_default();
        let frames = numbers.picture.map(|it| format!(" · {:.0} fps", it.frames));
        Some((color(word, theme), format!("{word}{trip}{}", frames.unwrap_or_default())))
    }

    pub(crate) fn status(&self) -> SharedString {
        let time = format!("{}:{:02}", self.seconds / 60, self.seconds % 60);
        match &self.phase {
            CallPhase::Calling => "Calling".into(),
            CallPhase::Ringing => "Calling you".into(),
            CallPhase::Connecting => "Connecting".into(),
            CallPhase::Talking if self.paused => "Microphone paused".into(),
            CallPhase::Talking if self.they_are_muted => format!("{time} · Muted there").into(),
            CallPhase::Talking => match self.route {
                Some(Route::Direct) => format!("{time} · Direct").into(),
                // With a camera on, its card says that it is paused.
                Some(Route::Relay) if self.camera.is_some() => format!("{time} · Relay").into(),
                Some(Route::Relay) => format!("{time} · Relay, voice only").into(),
                None => time.into(),
            },
            CallPhase::Ended(why) => ended(why).into(),
        }
    }

    /// Camera, screen, speaker, mute and hang up.
    pub(crate) fn buttons(&self, size: f32, pictures: bool, theme: Theme) -> Vec<Stateful<Div>> {
        if self.over() || self.phase == CallPhase::Ringing {
            return vec![];
        }
        let switch = |icon, label, on: bool, action| {
            let (back, ink) = if on { (theme.ink, theme.bg) } else { (theme.sel, theme.ink) };
            round(icon, label, size, back, ink, action)
        };
        let speaker = self.speaker.map(|on| {
            let label = if on { "Use the earpiece" } else { "Use the speaker" };
            switch("speaker", label, on, CallAction::Speaker(!on))
        });
        let camera = self.camera.filter(|_| pictures).map(|on| {
            let label = if on { "Turn the camera off" } else { "Turn the camera on" };
            switch("camera", label, on, CallAction::Camera(!on))
        });
        let screen = self.screen.filter(|_| pictures).map(|on| {
            let label = if on { "Stop sharing the screen" } else { "Share the screen" };
            switch("screen", label, on, CallAction::Screen(!on))
        });
        let (icon, label) = if self.muted { ("mic-off", "Unmute") } else { ("mic", "Mute") };
        let mute = switch(icon, label, self.muted, CallAction::Mute(!self.muted));
        let end = round("hang-up", "Hang up", size, red(), white(), CallAction::HangUp);
        [camera, screen, speaker].into_iter().flatten().chain([mute, end]).collect()
    }
}

impl Loft {
    /// What floats over the screen: the card while it rings, or the pill away from the
    /// conversation.
    pub(crate) fn call_over(
        &self,
        wide: bool,
        strip: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let call = cx.global::<Host>().call.clone()?;
        let id = call.conversation;
        let known = self.snapshot.conversations.iter().find(|c| c.id == id);
        let name = known.map_or("Someone".into(), |c| c.name.clone());
        let float = div()
            .debug_selector(|| "call".into())
            .occlude()
            .absolute()
            .bg(theme.up)
            .border_1()
            .border_color(theme.line)
            .shadow_lg();
        if call.phase == CallPhase::Ringing {
            return Some(
                float
                    .bottom(px(if wide { 18. } else { 4. }))
                    .right(px(if wide { 18. } else { 10. }))
                    .map(|d| if wide { d.w(px(340.)) } else { d.left(px(10.)) })
                    .rounded(px(if wide { 18. } else { 32. }))
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(14.))
                            .child(parts::avatar(&name, 48.))
                            .child(two_lines(name, &call, 17., theme)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(10.))
                            .child(long("hang-up", "Decline", red(), CallAction::HangUp))
                            .child(long(
                                "phone",
                                "Answer",
                                rgb(0x1F8447).into(),
                                CallAction::Answer,
                            )),
                    ),
            );
        }
        if self.place == Place::Conversation(id) {
            return None;
        }
        // Under the header, where it does not cover the newest messages.
        let below_header = if strip { 84. } else { 62. };
        let pill = float
            .map(|d| match (wide, self.place) {
                (true, _) => d.right(px(18.)).top(px(66.)),
                (false, Place::Home) => d.left(px(10.)).right(px(10.)).bottom(px(4.)),
                (false, _) => d.left(px(10.)).right(px(10.)).top(px(below_header)),
            })
            .rounded(px(29.))
            .p(px(6.))
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .id("to the call")
                    .role(Role::Button)
                    .aria_label("Open the conversation of the call")
                    .debug_selector(|| "to the call".into())
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .pr(px(10.))
                    .cursor_pointer()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.go(Place::Conversation(id), window, cx);
                    }))
                    .child(parts::avatar(&name, 44.))
                    .child(two_lines(name, &call, 15., theme)),
            )
            .children(call.buttons(44., false, theme));
        Some(pill)
    }
}

/// Under the header, over the messages. It takes no taps.
pub(crate) fn numbers(wide: bool, theme: Theme, cx: &App) -> Option<Div> {
    let (word, lines) = cx.global::<Host>().call.as_ref()?.numbers()?;
    let color = color(word, theme);
    Some(
        div()
            .debug_selector(|| "call numbers".into())
            .absolute()
            .top(px(136.))
            .right(px(if wide { 18. } else { 12. }))
            .px(px(10.))
            .py(px(5.))
            .rounded(px(11.))
            .bg(theme.up)
            .border_1()
            .border_color(theme.line)
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(theme.ink)
            .child(div().font_weight(FontWeight::SEMIBOLD).text_color(color).child(word))
            .children(lines),
    )
}

fn color(word: &str, theme: Theme) -> Hsla {
    match word {
        "Good" => theme.live,
        "Fair" => rgb(0xB7791F).into(),
        "Poor" => red(),
        _ => theme.mid,
    }
}

fn red() -> Hsla {
    rgb(0xC9362C).into()
}

fn two_lines(name: String, call: &Call, size: f32, theme: Theme) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .child(
            div()
                .truncate()
                .text_size(px(size))
                .line_height(px(size + 6.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(name),
        )
        .child(
            div()
                .truncate()
                .text_size(px(13.))
                .line_height(px(18.))
                .text_color(call.color(theme))
                .child(call.status()),
        )
}

fn button(label: &'static str, back: Hsla, action: CallAction) -> Stateful<Div> {
    div()
        .id(label)
        .role(Role::Button)
        .aria_label(label)
        .debug_selector(move || label.into())
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(back)
        .cursor_pointer()
        .active(|d| d.opacity(0.7))
        .on_click(move |_, _, cx| {
            if let Some(act) = cx.global::<Host>().calls.clone() {
                act(action, cx);
            }
        })
}

fn round(
    icon: &'static str,
    label: &'static str,
    size: f32,
    back: Hsla,
    ink: Hsla,
    action: CallAction,
) -> Stateful<Div> {
    button(label, back, action).flex_none().size(px(size)).child(parts::icon(
        icon,
        (size * 0.47).round(),
        ink,
    ))
}

fn long(icon: &'static str, label: &'static str, back: Hsla, action: CallAction) -> Stateful<Div> {
    button(label, back, action)
        .flex_1()
        .h(px(50.))
        .gap(px(10.))
        .text_color(white())
        .text_size(px(16.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(parts::icon(icon, 20., white()))
        .child(label)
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
