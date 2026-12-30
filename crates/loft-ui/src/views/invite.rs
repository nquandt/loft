//! From an invite link to a conversation: make or open the link, call, compare three words.

use gpui::{AnyElement, Context, Div, FontWeight, div, prelude::*, px};
use loft_client::{Attic, Command, InviteId, InviteState};

use crate::{
    Host,
    app::{Contact, Loft, Place},
    parts::{self, Kind},
    theme::Theme,
};

fn three_words(words: &[String; 3], theme: Theme) -> Div {
    parts::card(theme).gap(px(4.)).children(words.iter().map(|word| {
        div()
            .text_size(px(26.))
            .line_height(px(36.))
            .font_weight(FontWeight::SEMIBOLD)
            .text_center()
            .child(word.clone())
    }))
}

impl Loft {
    pub(crate) fn new_page(&self, wide: bool, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let content = div()
            .child(parts::title("Invite a friend", cx))
            .child(parts::say(
                "loft makes a link for one person. Send it to them in any way you like.",
                theme,
                cx,
            ))
            .child(parts::button(
                "Make an invite link",
                Kind::Main,
                true,
                theme,
                cx,
                cx.listener(|this, _, window, cx| this.contact(Contact::Invite, window, cx)),
            ))
            .child(div().h(px(1.)).w_full().my(px(8.)).bg(theme.line))
            .child(parts::title("Did you get a link?", cx))
            .child(self.with_paste(&self.link, theme, cx))
            .children(self.link_problem.map(|text| parts::small(text, theme.accent, cx)))
            .child(parts::button(
                "Open it",
                Kind::Quiet,
                !self.link.read(cx).is_blank(),
                theme,
                cx,
                cx.listener(|this, _, window, cx| this.open_pasted(window, cx)),
            ));
        self.page("New conversation", wide, theme, cx, content)
    }

    pub(crate) fn before_contact(
        &self,
        wide: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = div()
            .child(parts::title("Before you start", cx))
            .child(parts::say(
                "People you talk to can see your IP address. It shows roughly where you are.",
                theme,
                cx,
            ))
            .child(parts::say("So talk here with people you know.", theme, cx))
            .child(parts::button(
                "Go on",
                Kind::Main,
                true,
                theme,
                cx,
                cx.listener(|this, _, window, cx| {
                    if let Some(contact) = this.contact.clone() {
                        this.contact(contact, window, cx);
                    }
                }),
            ));
        self.page("New conversation", wide, theme, cx, content)
    }

    pub(crate) fn invite_page(
        &self,
        id: InviteId,
        wide: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(invite) = self.snapshot.invites.iter().find(|i| i.id == id) else {
            let text = "You two are connected. The conversation appears here in a moment.";
            let content = div().child(parts::say(text, theme, cx));
            return self.page("New conversation", wide, theme, cx, content);
        };
        let cancel = |label: &'static str, cx: &mut Context<Self>| {
            parts::button(
                label,
                Kind::Plain,
                true,
                theme,
                cx,
                cx.listener(move |this, _, window, cx| {
                    this.handle.send(Command::CancelInvite(id));
                    this.go(Place::Home, window, cx);
                }),
            )
        };
        let content = match &invite.state {
            InviteState::Link(link) => {
                let share = cx.global::<Host>().share.clone();
                let label = self.copy_label("Copy the link", link);
                let (copied, shared) = (link.clone(), link.clone());
                div()
                    .child(parts::title("Send this link to your friend", cx))
                    .child(parts::say(
                        "It works for one person and for 7 days. Anyone who gets it can ask to join, so send it only to them.",
                        theme,
                        cx,
                    ))
                    .child(
                        parts::card(theme)
                            .child(parts::small(link.clone(), theme.mid, cx).whitespace_normal()),
                    )
                    .when_some(share, |d, share| {
                        d.child(parts::button("Share", Kind::Main, true, theme, cx, move |_, _, _| {
                            share(&shared);
                        }))
                    })
                    .child(parts::button(
                        label,
                        if cx.global::<Host>().share.is_some() { Kind::Quiet } else { Kind::Main },
                        true,
                        theme,
                        cx,
                        cx.listener(move |this, _, _, cx| this.copy(copied.clone(), cx)),
                    ))
                    .child(parts::small(
                        if self.snapshot.attic == Attic::Connected {
                            "When they open it, you compare three words. This page changes by itself."
                        } else {
                            "Keep loft open until your friend has opened the link. Then you compare three words. This page changes by itself."
                        },
                        theme.low,
                        cx,
                    ))
                    .child(cancel("Cancel this invite", cx))
            }
            InviteState::Compare { name, words } => {
                let answer = |matches: bool| {
                    cx.listener(move |this: &mut Self, _: &gpui::ClickEvent, _, _| {
                        this.handle.send(Command::WordsMatch { invite: id, matches });
                    })
                };
                let (yes, no) = (answer(true), answer(false));
                div()
                    .child(parts::title(format!("Call {name} now"), cx))
                    .child(parts::say(
                        format!("Someone who says they are {name} opened your link. Call them on the phone, so you hear that it is really them. Then ask for their three words."),
                        theme,
                        cx,
                    ))
                    .child(three_words(words, theme))
                    .child(parts::small(
                        "Do not compare by text message. Someone else could answer.",
                        theme.low,
                        cx,
                    ))
                    .child(parts::button("I called, the words match", Kind::Main, true, theme, cx, yes))
                    .child(parts::button("They do not match", Kind::Quiet, true, theme, cx, no))
            }
            InviteState::Asked { name, words: Some(words) } => {
                let who = name.clone().unwrap_or("Your friend".into());
                div()
                    .child(parts::title(format!("{who} will call you"), cx))
                    .child(parts::say(
                        format!("Wait for the call. Then read these three words to {who}, who confirms them on the other side."),
                        theme,
                        cx,
                    ))
                    .child(three_words(words, theme))
                    .child(cancel("Cancel", cx))
            }
            InviteState::Asked { name, words: None } => {
                let who = name.clone().unwrap_or("your friend".into());
                div()
                    .child(parts::title(format!("Waiting for {who}"), cx))
                    .child(parts::say(
                        format!("loft goes on when {who} has it open too. You can close loft and come back."),
                        theme,
                        cx,
                    ))
                    .child(cancel("Cancel", cx))
            }
            InviteState::Ended(why) => div()
                .child(parts::title("This invite has ended", cx))
                .child(parts::say(why.clone(), theme, cx))
                .child(cancel("Remove it", cx)),
        };
        self.page("Invite", wide, theme, cx, content)
    }
}
