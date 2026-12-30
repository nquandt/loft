//! Before this device has a person: make one, or add the device to one; then save the words.

use gpui::{AnyElement, Context, Entity, FontWeight, Subscription, Window, div, prelude::*, px};
use loft_client::Command;

use crate::{
    Host,
    app::Loft,
    parts::{self, Kind},
    text_box::{BoxEvent, TextBox, Typing},
    theme::Theme,
};

/// What the person has typed and chosen so far.
pub struct Start {
    name: Entity<TextBox>,
    words: Entity<TextBox>,
    attic: Entity<TextBox>,
    /// This person already uses loft on another device.
    adding: bool,
    in_browser: bool,
    sent: bool,
    /// The words are saved, so ask for these two (places from 0).
    checking: bool,
    asked: [usize; 2],
    answers: [Entity<TextBox>; 2],
    wrong: bool,
    _submits: Vec<Subscription>,
}

impl Start {
    pub fn new(window: &mut Window, cx: &mut Context<Loft>) -> Self {
        let mut text_box = |typing, name| cx.new(|cx| TextBox::new(typing, name, window, cx));
        let name = text_box(Typing::Name, "Your name");
        let words = text_box(Typing::Words, "Your 24 words");
        let attic = text_box(Typing::Link, "Link from your other device");
        let answers =
            [text_box(Typing::Link, "Type the word"), text_box(Typing::Link, "Type the word")];
        let mut submits = Vec::new();
        for (content, run) in [
            (&name, Loft::create as fn(&mut Loft, &mut Window, &mut Context<Loft>)),
            (&words, Loft::add_this),
            (&attic, Loft::add_this),
            (&answers[0], |_, window, cx| window.focus_next(cx)),
            (&answers[1], Loft::check_words),
        ] {
            submits.push(cx.subscribe_in(content, window, move |this, _, event, window, cx| {
                match event {
                    BoxEvent::Submit => run(this, window, cx),
                    BoxEvent::Changed => {
                        this.start.wrong = false;
                        this.start.sent = false;
                        cx.notify();
                    }
                }
            }));
        }
        Self {
            name,
            words,
            attic,
            adding: false,
            in_browser: false,
            sent: false,
            checking: false,
            asked: [0, 1],
            answers,
            wrong: false,
            _submits: submits,
        }
    }

    /// Chooses the two words to ask for. The words are random, so they decide it.
    pub fn new_words(&mut self, words: &[String]) {
        let count = words.len().max(2);
        let sum = words.concat().bytes().fold(7usize, |s, b| (s * 31 + usize::from(b)) % 99_991);
        let first = sum % count;
        let second = (first + 1 + sum / count % (count - 1)) % count;
        self.asked = [first.min(second), first.max(second)];
        self.checking = false;
    }

    /// Forgets the secrets that were typed.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Loft>) {
        self.sent = false;
        self.checking = false;
        for content in [&self.words, &self.attic, &self.answers[0], &self.answers[1]] {
            content.update(cx, |b, cx| b.set_text("", window, cx));
        }
    }

    #[cfg(feature = "testing")]
    pub fn jump(&mut self, adding: bool, checking: bool) {
        self.adding = adding;
        self.checking = checking;
    }

    /// The words are on their way, and this device waits for an answer.
    pub fn is_adding(&self) -> bool {
        self.adding && self.sent
    }

    pub fn use_link(&mut self, link: &str, window: &mut Window, cx: &mut Context<Loft>) {
        if link.contains("#a=") || link.contains("#d=") {
            self.attic.update(cx, |b, cx| b.set_text(link, window, cx));
        }
    }
}

impl Loft {
    fn create(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let name = self.start.name.read(cx).text().trim().to_string();
        if !name.is_empty() && !self.start.sent {
            self.start.sent = true;
            let device_label = cx.global::<Host>().device_label.clone();
            self.handle.send(Command::CreatePerson { name, device_label });
            cx.notify();
        }
    }

    fn add_this(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let words =
            self.start.words.read(cx).text().split_whitespace().collect::<Vec<_>>().join(" ");
        if words.is_empty() || self.start.sent {
            return;
        }
        self.start.sent = true;
        let link = self.start.attic.read(cx).text().trim().to_string();
        self.handle.send(Command::AddThisDevice {
            words: words.to_lowercase(),
            attic_link: (!link.is_empty()).then_some(link),
            device_label: cx.global::<Host>().device_label.clone(),
        });
        cx.notify();
    }

    fn check_words(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let loft_client::Stage::SaveWords(words) = &self.snapshot.stage else { return };
        let right = self.start.asked.iter().zip(&self.start.answers).all(|(&place, answer)| {
            words.get(place).is_some_and(|w| answer.read(cx).text().trim().eq_ignore_ascii_case(w))
        });
        self.start.wrong = !right;
        if right {
            self.handle.send(Command::WordsSaved);
        }
        cx.notify();
    }

    pub(crate) fn welcome(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let start = &self.start;
        if cx.global::<Host>().home_screen_first && !start.in_browser {
            return self.home_screen(theme, cx);
        }
        // A problem makes the button work again.
        let busy = start.sent && self.snapshot.problem.is_none();
        let content = div().flex().flex_col().gap(px(16.));
        if start.adding {
            let ready = !start.words.read(cx).is_blank() && !busy;
            return self.alone(
                content
                    .child(parts::title("Add this device", cx))
                    .child(parts::say(
                        "Type the 24 words that you saved when you started loft. They stay on this device only until you are in.",
                        theme,
                        cx,
                    ))
                    .child(parts::field(&start.words, 10., theme).min_h(px(120.)).items_start())
                    .child(self.with_paste(&start.attic, theme, cx))
                    .child(parts::small(
                        "It is on your other device under Settings, Add another device. The link of your attic works too.",
                        theme.low,
                        cx,
                    ))
                    .child(parts::button(
                        if busy { "One moment" } else { "Add this device" },
                        Kind::Main,
                        ready,
                        theme,
                        cx,
                        cx.listener(|this, _, window, cx| this.add_this(window, cx)),
                    ))
                    .child(self.switch("I am new to loft", false, theme, cx)),
            );
        }
        let ready = !start.name.read(cx).is_blank() && !busy;
        let invited = self.waiting_link.as_ref().is_some_and(|link| link.contains("#i="));
        self.alone(
            content
                .child(parts::title("loft", cx))
                .child(parts::say(
                    "Talk with your friends. Your messages go from your device to theirs, locked on the way.",
                    theme,
                    cx,
                ))
                .when(invited, |d| {
                    d.child(parts::card(theme).child(parts::small(
                        "You opened an invite. It goes on right after this.",
                        theme.ink,
                        cx,
                    )))
                })
                .child(parts::field(&start.name, 10., theme).debug_selector(|| "name".into()))
                .child(parts::small("Your friends see this name.", theme.low, cx))
                .child(parts::button(
                    if busy { "One moment" } else { "Start" },
                    Kind::Main,
                    ready,
                    theme,
                    cx,
                    cx.listener(|this, _, window, cx| this.create(window, cx)),
                ))
                .child(self.switch("I already use loft on another device", true, theme, cx)),
        )
    }

    fn switch(
        &self,
        label: &'static str,
        adding: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        parts::button(
            label,
            Kind::Plain,
            true,
            theme,
            cx,
            cx.listener(move |this, _, _, cx| {
                this.start.adding = adding;
                cx.notify();
            }),
        )
    }

    /// An iPhone keeps the storage of a tab and of a home-screen app apart. So the app comes first.
    fn home_screen(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let step = |number: &'static str, text: &'static str| {
            div()
                .flex()
                .gap(px(12.))
                .child(div().w(px(10.)).flex_none().text_color(theme.low).child(number))
                .child(div().flex_1().min_w_0().child(text))
        };
        let (size, line) = parts::text_size(cx);
        let invite = self.waiting_link.clone().map(|link| {
            let label = self.copy_label("Copy the link", &link);
            parts::card(theme)
                .child(parts::small(
                    "You opened a link. Copy it now, and paste it in the new loft.",
                    theme.ink,
                    cx,
                ))
                .child(parts::button(
                    label,
                    Kind::Quiet,
                    true,
                    theme,
                    cx,
                    cx.listener(move |this, _, _, cx| this.copy(link.clone(), cx)),
                ))
        });
        self.alone(
            div()
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(parts::title("Put loft on your home screen", cx))
                .child(parts::say(
                    "There it opens like an app and can tell you about new messages.",
                    theme,
                    cx,
                ))
                .children(invite)
                .child(
                    parts::card(theme)
                        .text_size(size)
                        .line_height(line)
                        .child(step("1", "Tap Share in Safari."))
                        .child(step("2", "Choose Add to Home Screen."))
                        .child(step("3", "Open loft from your home screen.")),
                )
                .child(parts::button(
                    "Stay in the browser",
                    Kind::Plain,
                    true,
                    theme,
                    cx,
                    cx.listener(|this, _, _, cx| {
                        this.start.in_browser = true;
                        cx.notify();
                    }),
                )),
        )
    }

    pub(crate) fn save_words(
        &self,
        words: &[String],
        wide: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let start = &self.start;
        let content = div().flex().flex_col().gap(px(16.));
        if start.checking {
            let ready = !start.answers.iter().any(|answer| answer.read(cx).is_blank());
            let asked = start.asked.iter().zip(&start.answers).map(|(&place, answer)| {
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(parts::small(format!("Word {}", place + 1), theme.mid, cx))
                    .child(
                        parts::field(answer, 10., theme)
                            .debug_selector(move || format!("word {}", place + 1)),
                    )
            });
            return self.alone(
                content
                    .child(parts::title("Check your words", cx))
                    .child(parts::say("Look at what you saved and type these two.", theme, cx))
                    .children(asked)
                    .when(start.wrong, |d| {
                        d.child(parts::small("That does not match your words.", theme.accent, cx))
                    })
                    .child(parts::button(
                        "Done",
                        Kind::Main,
                        ready,
                        theme,
                        cx,
                        cx.listener(|this, _, window, cx| this.check_words(window, cx)),
                    ))
                    .child(parts::button(
                        "Show the words again",
                        Kind::Plain,
                        true,
                        theme,
                        cx,
                        cx.listener(|this, _, _, cx| {
                            this.start.checking = false;
                            cx.notify();
                        }),
                    )),
            );
        }
        let (size, _) = parts::text_size(cx);
        let columns = if wide { 3 } else { 2 };
        let rows = words.len().div_ceil(columns);
        // Down the columns, as people write lists.
        let grid = div().flex().gap(px(16.)).children((0..columns).map(|column| {
            div().flex_1().min_w_0().flex().flex_col().children(
                words.iter().enumerate().skip(column * rows).take(rows).map(|(i, word)| {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .h(px(30.))
                        .text_size(size)
                        .child(
                            div()
                                .w(px(20.))
                                .text_size(px(12.))
                                .text_color(theme.low)
                                .child((i + 1).to_string()),
                        )
                        .child(div().font_weight(FontWeight::MEDIUM).child(word.clone()))
                }),
            )
        }));
        let all = words.join(" ");
        let label = self.copy_label("Copy all", &all);
        self.alone(
            content
                .child(parts::title("Save these 24 words", cx))
                .child(parts::say(
                    "They bring you back if you lose this device, and they add your other devices. Nobody can get them back for you. Anyone who has them can be you.",
                    theme,
                    cx,
                ))
                .child(parts::card(theme).child(grid))
                .child(parts::small(
                    "Put them in a password app or on paper. loft shows them only now.",
                    theme.low,
                    cx,
                ))
                .child(parts::button(
                    "I saved them",
                    Kind::Main,
                    true,
                    theme,
                    cx,
                    cx.listener(|this, _, window, cx| {
                        this.start.checking = true;
                        this.start.wrong = false;
                        if !cx.global::<Host>().touch {
                            this.start.answers[0].read(cx).focus_handle().focus(window, cx);
                        }
                        cx.notify();
                    }),
                ))
                .child(parts::button(
                    label,
                    Kind::Quiet,
                    true,
                    theme,
                    cx,
                    cx.listener(move |this, _, _, cx| this.copy(all.clone(), cx)),
                )),
        )
    }

    /// A box for a link with a Paste button: an iPhone shows no paste menu on a canvas.
    pub(crate) fn with_paste(
        &self,
        content: &Entity<TextBox>,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let target = content.clone();
        div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                parts::field(content, if cx.global::<Host>().touch { 11. } else { 5. }, theme)
                    .debug_selector(|| "link".into())
                    .flex_1()
                    .min_w_0(),
            )
            .child(parts::button("Paste", Kind::Quiet, true, theme, cx, move |_, window, cx| {
                target.update(cx, |b, cx| {
                    b.set_text("", window, cx);
                    b.paste(window, cx);
                });
            }))
    }
}
