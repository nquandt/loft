//! Adding a device: a code on one device, three words on both, and a yes on the one that is in.
//! The new device and the one that is in show nearly the same pages.

use gpui::{Context, Div, Entity, Subscription, Window, div, prelude::*, px};
use loft_client::{AddState, Command, Stage};

use crate::{
    Host,
    app::{Loft, Place},
    parts::{self, Kind},
    qr,
    text_box::{BoxEvent, TextBox, Typing},
    theme::Theme,
    views::start::Way,
};

pub(crate) struct Adding {
    /// For a link that the person pastes instead of scanning the code.
    link: Entity<TextBox>,
    pasting: bool,
    _changes: Subscription,
}

impl Adding {
    pub fn new(window: &mut Window, cx: &mut Context<Loft>) -> Self {
        let link =
            cx.new(|cx| TextBox::new(Typing::Link, "Link from your other device", window, cx));
        let changes = cx.subscribe_in(&link, window, |this, link, event, window, cx| {
            let text = link.read(cx).text().trim().to_string();
            // A whole link needs no further tap.
            if is_add_link(&text) || (matches!(event, BoxEvent::Submit) && !text.is_empty()) {
                this.adding.close(window, cx);
                this.use_code(text, true, cx);
            }
            cx.notify();
        });
        Self { link, pasting: false, _changes: changes }
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Loft>) {
        self.pasting = false;
        if !self.link.read(cx).text().is_empty() {
            self.link.update(cx, |b, cx| b.set_text("", window, cx));
        }
    }
}

pub(crate) fn is_add_link(link: &str) -> bool {
    // 64 bytes in 86 letters.
    ["#n=", "#o="]
        .iter()
        .any(|kind| link.split_once(kind).is_some_and(|(_, code)| code.len() == 86))
}

/// Is it from a device that is new, too?
pub(crate) fn is_from_new_device(link: &str) -> bool {
    link.contains("#n=")
}

impl Loft {
    pub(crate) fn show_code(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.adding.close(window, cx);
        let device_label = cx.global::<Host>().device_label.clone();
        self.handle.send(Command::ShowAddCode { device_label });
    }

    /// Ends what is under way and starts again with a code.
    fn restart_adding(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.handle.send(Command::StopAddCode);
        self.show_code(window, cx);
    }

    /// `sure`: the person took it from the other device by hand.
    pub(crate) fn use_code(&mut self, link: String, sure: bool, cx: &mut Context<Self>) {
        let device_label = cx.global::<Host>().device_label.clone();
        self.handle.send(Command::UseAddLink { link, device_label, sure });
        cx.notify();
    }

    /// What the camera saw.
    pub fn scanned(&mut self, link: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.adding.close(window, cx);
        self.use_code(link.trim().to_string(), true, cx);
    }

    /// A code that was opened as a link, outside loft.
    pub(crate) fn open_add_link(
        &mut self,
        link: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.stage == Stage::Ready {
            self.go(Place::AddDevice, window, cx);
        } else {
            self.start.way = Way::Code;
        }
        self.use_code(link, false, cx);
    }

    pub(crate) fn adding_pages(&self, theme: Theme, cx: &mut Context<Self>) -> Div {
        let new = self.snapshot.stage != Stage::Ready;
        let page = div().flex().flex_col().gap(px(16.));
        let answer = |yes: bool| {
            cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, _| {
                this.handle.send(Command::AnswerAdding(yes));
            })
        };
        let restart = cx.listener(|this: &mut Self, _: &gpui::ClickEvent, window, cx| {
            this.restart_adding(window, cx);
        });
        match &self.snapshot.adding {
            AddState::None => page.child(parts::say("One moment.", theme, cx)),
            AddState::Code(link) => self.code_page(page, link, new, theme, cx),
            AddState::Waiting => page
                .child(parts::title("Looking for your other device", cx))
                .child(parts::say("Keep loft open there.", theme, cx))
                .child(parts::button("Cancel", Kind::Plain, true, theme, cx, restart)),
            AddState::Compare { words, new_device: Some(name), .. } => page
                .child(parts::title("Add this device?", cx))
                .child(parts::say(
                    format!("“{name}” wants to come in. It must show the same three words."),
                    theme,
                    cx,
                ))
                .child(parts::three_words(words, theme))
                .child(parts::small(
                    "It will read and write everything, like this device. Say yes only if you hold it yourself.",
                    theme.low,
                    cx,
                ))
                .child(parts::button("Add", Kind::Main, true, theme, cx, answer(true)))
                .child(parts::button(
                    "The words are different",
                    Kind::Quiet,
                    true,
                    theme,
                    cx,
                    answer(false),
                )),
            AddState::Compare { words, sure: false, .. } => page
                .child(parts::title("Are the words the same?", cx))
                .child(parts::say("Your other device must show these three words.", theme, cx))
                .child(parts::three_words(words, theme))
                .child(parts::button(
                    "Yes, the same words",
                    Kind::Main,
                    true,
                    theme,
                    cx,
                    answer(true),
                ))
                .child(parts::button(
                    "The words are different",
                    Kind::Quiet,
                    true,
                    theme,
                    cx,
                    answer(false),
                )),
            AddState::Compare { words, .. } => page
                .child(parts::title("Tap Add on your other device", cx))
                .child(parts::say("It must show the same three words.", theme, cx))
                .child(parts::three_words(words, theme))
                .child(parts::button("Cancel", Kind::Plain, true, theme, cx, restart)),
            AddState::Added => page
                .child(parts::title("Your device is in", cx))
                .child(parts::say(
                    "Keep loft open on both for a moment, while your messages go over.",
                    theme,
                    cx,
                ))
                .child(parts::button(
                    "Done",
                    Kind::Main,
                    true,
                    theme,
                    cx,
                    cx.listener(|this, _, window, cx| this.go(Place::Settings, window, cx)),
                )),
            AddState::Ended(why) => page
                .child(parts::title("That did not work", cx))
                .child(parts::say(why.clone(), theme, cx))
                .child(parts::button("Show a new code", Kind::Main, true, theme, cx, restart))
                .children(self.scan_button("Scan a code", Kind::Quiet, theme, cx)),
        }
    }

    fn scan_button(
        &self,
        label: &'static str,
        kind: Kind,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let scan = cx.global::<Host>().scan.clone()?;
        Some(parts::button(label, kind, true, theme, cx, move |_, _, _| scan()))
    }

    fn code_page(
        &self,
        page: Div,
        link: &str,
        new: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let host = cx.global::<Host>().clone();
        let copied = link.to_string();
        let pass_on = match host.share {
            Some(share) => parts::button("Share the link", Kind::Quiet, true, theme, cx, {
                let link = link.to_string();
                move |_, _, _| share(&link)
            }),
            None => parts::button(
                self.copy_label("Copy the link", link),
                Kind::Quiet,
                true,
                theme,
                cx,
                cx.listener(move |this, _, _, cx| this.copy(copied.clone(), cx)),
            ),
        };
        let paste = parts::button(
            "Paste a link",
            Kind::Quiet,
            true,
            theme,
            cx,
            cx.listener(|this, _, window, cx| {
                this.adding.pasting = true;
                this.adding.link.update(cx, |b, cx| b.paste(window, cx));
                if !cx.global::<Host>().touch {
                    this.adding.link.read(cx).focus_handle().focus(window, cx);
                }
                cx.notify();
            }),
        );
        page.child(parts::title(if new { "Add this device" } else { "Add another device" }, cx))
            .child(parts::say(
                if new {
                    "On a device where you use loft, open Settings, Add another device. Scan this code there."
                } else {
                    "On the new device, open loft and tap I already use loft. Scan this code there."
                },
                theme,
                cx,
            ))
            .child(
                div()
                    .w_full()
                    .flex()
                    .justify_center()
                    .py(px(4.))
                    .child(qr::code(link, if host.touch { 272. } else { 265. })),
            )
            .children(self.scan_button(
                "Scan a code instead",
                // A computer is easier to scan than to hold in front of a phone.
                if host.touch { Kind::Main } else { Kind::Quiet },
                theme,
                cx,
            ))
            .child(div().w_full().flex().gap(px(8.)).child(pass_on.flex_1()).child(paste.flex_1()))
            .when(self.adding.pasting, |d| {
                d.child(self.with_paste(&self.adding.link, theme, cx))
            })
            .child(parts::small(
                "Keep this page open. A code works once, for about 10 minutes.",
                theme.low,
                cx,
            ))
    }
}
