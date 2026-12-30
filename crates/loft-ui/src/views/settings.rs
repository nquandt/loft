//! Settings: the person, their devices, the attic, notifications.

use gpui::{AnyElement, Context, Div, FontWeight, SharedString, div, prelude::*, px};
use loft_client::Attic;

use crate::{
    Host, Notifications,
    app::{Loft, Place},
    parts::{self, Kind},
    theme::Theme,
};

impl Loft {
    pub(crate) fn settings_page(
        &self,
        wide: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let snapshot = &self.snapshot;
        let (size, line) = parts::text_size(cx);
        let section = |name: &'static str| {
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(parts::small(name, theme.low, cx).font_weight(FontWeight::MEDIUM))
        };
        let row = |icon: Option<&str>, text: SharedString, note: Option<&'static str>| {
            div()
                .flex()
                .items_center()
                .gap(px(12.))
                .text_size(size)
                .line_height(line)
                .children(icon.map(|name| parts::icon(name, 17., theme.mid)))
                .child(div().flex_1().min_w_0().child(text))
                .children(note.map(|note| parts::small(note, theme.low, cx)))
        };
        let go = |label: &'static str, place: Place| {
            parts::button(
                label,
                Kind::Quiet,
                true,
                theme,
                cx,
                cx.listener(move |this, _, window, cx| this.go(place, window, cx)),
            )
        };
        let devices = snapshot.devices.iter().map(|device| {
            row(
                Some(if is_phone(&device.label) { "phone" } else { "laptop" }),
                device.label.clone().into(),
                device.this_one.then_some("This device"),
            )
        });
        let content = div()
            .gap(px(24.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.))
                    .child(parts::avatar(&snapshot.my_name, 48.))
                    .child(parts::title(snapshot.my_name.clone(), cx)),
            )
            .child(
                section("Your devices")
                    .child(parts::card(theme).children(devices))
                    .child(go("Add another device", Place::AddDevice)),
            )
            .child(
                section("Attic")
                    .child(parts::card(theme).child(match snapshot.attic {
                        Attic::None => row(Some("attic"), "No attic".into(), None),
                        Attic::Connected => row(
                            Some("attic"),
                            if snapshot.owns_attic { "Your attic" } else { "Attic" }.into(),
                            Some("Connected"),
                        ),
                        Attic::Away => row(
                            Some("attic"),
                            if snapshot.owns_attic { "Your attic" } else { "Attic" }.into(),
                            Some("Not reachable"),
                        ),
                    }))
                    .when(!snapshot.owns_attic, |d| {
                        d.child(go("I have an attic link", Place::Attic))
                    }),
            )
            .child(section("Notifications").child(self.notifications(theme, cx)))
            .child(parts::small(
                "People you talk to can see your IP address. It shows roughly where you are.",
                theme.low,
                cx,
            ))
            .child(parts::small(format!("Version {}", cx.global::<Host>().version), theme.low, cx))
            .children(
                cx.global::<Host>()
                    .sizes
                    .clone()
                    .map(|sizes| parts::small(format!("Screen {}", sizes()), theme.low, cx)),
            );
        self.page("Settings", wide, theme, cx, content)
    }

    fn notifications(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let host = cx.global::<Host>().clone();
        let text: SharedString = match &host.notifications {
            Notifications::None if host.home_screen_first => {
                "Put loft on your home screen first: in Safari, tap Share, then Add to Home Screen."
                    .into()
            }
            Notifications::None => "loft shows new messages while it is open.".into(),
            Notifications::Off => "Get told about new messages while loft is closed.".into(),
            Notifications::Asking => "One moment.".into(),
            Notifications::On => "On. Your attic tells this device about new messages.".into(),
            Notifications::Blocked => {
                "Turned off for loft. You can allow them in the settings of your device.".into()
            }
            Notifications::Failed(why) => format!("That did not work: {why}").into(),
        };
        let ask = matches!(host.notifications, Notifications::Off | Notifications::Failed(_));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(parts::card(theme).child(parts::small(text, theme.ink, cx)))
            .when(ask && self.snapshot.attic == Attic::None, |d| {
                d.child(parts::small("They need an attic.", theme.low, cx))
            })
            .when_some(host.turn_on_notifications.filter(|_| ask), |d, turn_on| {
                d.child(parts::button("Turn on", Kind::Quiet, true, theme, cx, move |_, _, cx| {
                    turn_on(cx);
                }))
            })
    }

    pub(crate) fn attic_page(
        &self,
        wide: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let connected = self.snapshot.owns_attic;
        let content = div()
            .child(parts::title("An attic is an extra", cx))
            .child(parts::say(
                "loft works without one while you are both here. An attic is a small program on a computer that is always on. It keeps messages while one of you is away, and it cannot read them.",
                theme,
                cx,
            ))
            .when(connected, |d| {
                d.child(
                    parts::card(theme).flex_row().items_center().child(parts::icon("check", 17., theme.accent)).child(
                        parts::small(
                            if self.snapshot.attic == Attic::Connected {
                                "Your attic is connected."
                            } else {
                                "You have an attic, but it is not reachable now."
                            },
                            theme.ink,
                            cx,
                        ),
                    ),
                )
            })
            .when(!connected || !self.link.read(cx).is_blank(), |d| {
                d.child(parts::say(
                    "Start loft-attic on that computer. It shows a link. Paste it here.",
                    theme,
                    cx,
                ))
                .child(self.with_paste(&self.link, theme, cx))
                .children(self.link_problem.map(|text| parts::small(text, theme.accent, cx)))
                .child(parts::small("Use only a link from your own computer.", theme.low, cx))
                .child(parts::button(
                    "Connect this attic",
                    Kind::Main,
                    !self.link.read(cx).is_blank(),
                    theme,
                    cx,
                    cx.listener(|this, _, window, cx| this.open_pasted(window, cx)),
                ))
            });
        self.page("Attic", wide, theme, cx, content)
    }

    pub(crate) fn add_device_page(
        &self,
        wide: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (size, line) = parts::text_size(cx);
        let step = |number: &'static str, text: &'static str| {
            div()
                .flex()
                .gap(px(12.))
                .text_size(size)
                .line_height(line)
                .child(div().w(px(10.)).flex_none().text_color(theme.low).child(number))
                .child(div().flex_1().min_w_0().child(text))
        };
        let link = self.snapshot.device_link.clone();
        let content = div()
            .child(parts::title("Add another device", cx))
            .child(
                parts::card(theme)
                    .child(step(
                        "1",
                        "On the other device, open loft.femur.dev or the loft program.",
                    ))
                    .child(step("2", "Choose: I already use loft on another device."))
                    .child(step("3", "Type your 24 words, and paste the link below.")),
            )
            .child(parts::button(
                self.copy_label("Copy the link", &link),
                Kind::Main,
                true,
                theme,
                cx,
                cx.listener(move |this, _, _, cx| this.copy(link.clone(), cx)),
            ))
            .child(parts::small(
                if self.snapshot.attic == Attic::Connected {
                    "The link says where your devices are. Nobody can use it without your 24 words."
                } else {
                    "Keep loft open here until the other device is ready. The link says where your devices are. Nobody can use it without your 24 words."
                },
                theme.low,
                cx,
            ));
        self.page("Add a device", wide, theme, cx, content)
    }
}

fn is_phone(label: &str) -> bool {
    ["iPhone", "Android", "iPad"].iter().any(|phone| label.contains(phone))
}
