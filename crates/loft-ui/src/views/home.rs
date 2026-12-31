//! The list of conversations: a screen on a phone, a sidebar on a wide window.

use gpui::{AnyElement, Context, FontWeight, MouseButton, Role, SharedString, div, prelude::*, px};
use loft_client::{Attic, Conversation, ConversationId, Invite, InviteState};

use crate::{
    Host, Notifications, Update, UpdateAction,
    app::{Loft, Place},
    conversation::shown,
    parts::{self, Kind},
    text::when,
    theme::Theme,
    views::call::call_with,
};

/// An invite in the list: its title, and what it waits for.
fn invite_text(invite: &Invite) -> (SharedString, &'static str, bool) {
    match &invite.state {
        InviteState::Link(_) => ("Invite link".into(), "Nobody has opened it yet", false),
        InviteState::Compare { name, .. } => {
            (name.clone().into(), "Call and compare three words", true)
        }
        InviteState::Asked { name, words } => (
            name.clone().map_or("Invite".into(), Into::into),
            if words.is_some() {
                "Will call you, wait for it"
            } else {
                "Waiting for the other person"
            },
            words.is_some(),
        ),
        InviteState::Ended(_) => ("Invite".into(), "Ended", false),
    }
}

impl Loft {
    pub(crate) fn home(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let invites: Vec<_> =
            self.snapshot.invites.iter().map(|i| self.invite_row(i, theme, cx)).collect();
        let conversations: Vec<_> =
            self.snapshot.all_conversations().into_iter().map(|c| self.row(c, theme, cx)).collect();
        let empty = self.snapshot.conversations.is_empty() && invites.is_empty();
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .pl(px(18.))
                    .pr(px(8.))
                    .py(px(4.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(26.))
                            .line_height(px(34.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("loft"),
                    )
                    .child(self.search_button(theme, cx))
                    .child(self.open_button("plus", "New conversation", Place::New, theme, cx))
                    .children(self.update_button(theme, cx))
                    .child(self.open_button("gear", "Settings", Place::Settings, theme, cx)),
            )
            .child(
                div().id("list").flex_1().min_h_0().overflow_y_scroll().child(
                    div()
                        .flex()
                        .flex_col()
                        .children(invites)
                        .when(empty, |d| d.child(self.first_steps(theme, cx)))
                        .children(conversations)
                        .children(self.tips(theme, cx)),
                ),
            )
            .into_any_element()
    }

    pub(crate) fn sidebar(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let invites: Vec<_> =
            self.snapshot.invites.iter().map(|i| self.invite_row(i, theme, cx)).collect();
        let conversations: Vec<_> =
            self.snapshot.all_conversations().into_iter().map(|c| self.row(c, theme, cx)).collect();
        let me = self.snapshot.my_name.clone();
        div()
            .w(px(248.))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(px(10.))
            .py(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .pl(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(15.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("loft"),
                    )
                    .child(self.search_button(theme, cx))
                    .child(self.open_button("plus", "New conversation", Place::New, theme, cx)),
            )
            .child(div().id("list").flex_1().min_h_0().overflow_y_scroll().child(
                div().flex().flex_col().gap(px(1.)).children(invites).children(conversations),
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .pl(px(8.))
                    .child(parts::avatar(&me, 22.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(13.))
                            .font_weight(FontWeight::MEDIUM)
                            .child(me),
                    )
                    .children(self.update_button(theme, cx))
                    .child(self.open_button("gear", "Settings", Place::Settings, theme, cx)),
            )
    }

    /// A new version is here. The settings say more about it.
    fn update_button(&self, theme: Theme, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let host = cx.global::<Host>();
        let act = host.update.clone()?;
        let waits = match host.updates.as_ref()?.state {
            Update::Found(_) => false,
            // The settings say what a restart would lose.
            Update::Ready(_) => true,
            _ => return None,
        };
        let press = cx.listener(move |this, _, window, cx| {
            if waits {
                this.go(Place::Settings, window, cx);
            } else {
                act(UpdateAction::Install, cx);
            }
        });
        Some(parts::button("Update", Kind::Quiet, true, theme, cx, press))
    }

    fn search_button(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        parts::icon_button("search", "Search everything", theme, cx)
            .on_click(cx.listener(|this, _, window, cx| this.open_finder(false, true, window, cx)))
    }

    fn open_button(
        &self,
        icon: &str,
        label: &'static str,
        place: Place,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        parts::icon_button(icon, label, theme, cx)
            .on_click(cx.listener(move |this, _, window, cx| this.go(place, window, cx)))
    }

    fn row(&self, c: &Conversation, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let last = c.messages.last();
        let nothing = if c.notes { "For you, on all your devices" } else { "" };
        let text = last.map_or(nothing.into(), |m| {
            let text = shown(&m.content).replace('\n', " ");
            if m.mine && !c.notes { format!("You: {text}") } else { text }
        });
        self.entry(
            Place::Conversation(c.id),
            &c.name,
            c.here,
            text,
            last.map(|m| when(m.at_ms)),
            c.unread,
            theme,
            cx,
        )
    }

    fn is_notes(&self, id: ConversationId) -> bool {
        self.snapshot.notes.as_ref().is_some_and(|notes| notes.id == id)
    }

    fn invite_row(&self, invite: &Invite, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let (name, text, now) = invite_text(invite);
        self.entry(
            Place::Invite(invite.id),
            &name,
            false,
            text.into(),
            None,
            usize::from(now),
            theme,
            cx,
        )
    }

    #[expect(clippy::too_many_arguments, reason = "one row, drawn in one place")]
    fn entry(
        &self,
        place: Place,
        name: &str,
        here: bool,
        text: String,
        time: Option<String>,
        new: usize,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let touch = cx.global::<Host>().touch;
        let call = match place {
            Place::Conversation(id) => call_with(id, cx).filter(|call| !call.over()),
            _ => None,
        };
        let color = match call {
            Some(call) => call.color(theme),
            None if new > 0 => theme.mid,
            None => theme.low,
        };
        let text = call.map_or(text.into(), |call| call.status());
        let selected = self.place == place;
        let picture = if touch { 44. } else { 30. };
        let id: SharedString = format!("{place:?}").into();
        let selector = name.to_string();
        let label = match new {
            0 => name.to_string(),
            n => format!("{name}, {n} new"),
        };
        div()
            .id(id)
            .role(Role::Button)
            .aria_label(label)
            .debug_selector(move || format!("row {selector}"))
            .w_full()
            .flex()
            .items_center()
            .gap(px(if touch { 13. } else { 10. }))
            .px(px(if touch { 18. } else { 8. }))
            .py(px(if touch { 9. } else { 6. }))
            .when(!touch, |d| d.rounded(px(7.)))
            .when(selected, |d| d.bg(theme.sel))
            .cursor_pointer()
            .hover(|d| d.bg(theme.sel))
            .active(|d| d.bg(theme.sel))
            .on_click(cx.listener(move |this, _, window, cx| this.go(place, window, cx)))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .child(match place {
                        Place::Invite(_) => div()
                            .size(px(picture))
                            .rounded_full()
                            .bg(theme.up)
                            .border_1()
                            .border_color(theme.line)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(parts::icon("link", picture * 0.45, theme.mid)),
                        Place::Conversation(id) if self.is_notes(id) => {
                            parts::note_picture(picture, theme)
                        }
                        _ => parts::avatar(name, picture),
                    })
                    .when(here, |d| {
                        d.child(
                            div()
                                .absolute()
                                .right(px(-1.))
                                .bottom(px(-1.))
                                .size(px(if touch { 13. } else { 10. }))
                                .rounded_full()
                                .bg(gpui::rgb(0x3FA66B))
                                .border_2()
                                .border_color(theme.bg),
                        )
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_baseline()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(if touch { 16. } else { 13. }))
                                    .line_height(px(if touch { 22. } else { 18. }))
                                    .font_weight(if new > 0 {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .child(name.to_string()),
                            )
                            .children(time.map(|time| {
                                div()
                                    .flex_none()
                                    .text_size(px(if touch { 13. } else { 11. }))
                                    .text_color(theme.low)
                                    .child(time)
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(if touch { 14. } else { 12. }))
                                    .line_height(px(if touch { 20. } else { 17. }))
                                    .text_color(color)
                                    .child(text),
                            )
                            .when(new > 0, |d| {
                                d.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(if touch { 14. } else { 12. }))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.accent)
                                        .child(new.to_string()),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }

    fn first_steps(&self, theme: Theme, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(18.))
            .py(px(16.))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(parts::say(
                "Nobody is here yet. Invite a friend, or open the link that a friend sent you.",
                theme,
                cx,
            ))
            .child(parts::button(
                "Invite or join",
                Kind::Main,
                true,
                theme,
                cx,
                cx.listener(|this, _, window, cx| this.go(Place::New, window, cx)),
            ))
    }

    /// Things worth setting up, each until it is done.
    fn tips(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut tips = Vec::new();
        let mut tip = |icon: &str, text: &'static str, place: Place, cx: &mut Context<Self>| {
            tips.push(
                div()
                    .px(px(14.))
                    .pt(px(12.))
                    .child(
                        parts::card(theme)
                            .id(text)
                            .role(Role::Button)
                            .aria_label(text)
                            .flex_row()
                            .items_center()
                            .cursor_pointer()
                            .active(|d| d.bg(theme.sel))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(
                                cx.listener(move |this, _, window, cx| this.go(place, window, cx)),
                            )
                            .child(parts::icon(icon, 18., theme.mid))
                            .child(parts::small(text, theme.ink, cx).flex_1().min_w_0())
                            .child(parts::icon("right", 14., theme.low)),
                    )
                    .into_any_element(),
            );
        };
        if self.snapshot.conversations.is_empty() {
            return tips;
        }
        if self.snapshot.attic == Attic::None {
            tip(
                "attic",
                "Connect an attic, so messages arrive while the other person is away.",
                Place::Attic,
                cx,
            );
        }
        if cx.global::<Host>().notifications == Notifications::Off {
            tip("bell", "Get told about new messages while loft is closed.", Place::Settings, cx);
        }
        tips
    }

    /// The wide window with no conversation open.
    pub(crate) fn nothing_open(&self, theme: Theme, cx: &mut Context<Self>) -> AnyElement {
        let empty = self.snapshot.conversations.is_empty();
        let tips = self.tips(theme, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .child(
                div()
                    .w_full()
                    .max_w(px(420.))
                    .map(|d| {
                        if empty {
                            d.child(self.first_steps(theme, cx))
                        } else {
                            d.child(div().flex().justify_center().child(parts::small(
                                "Choose a conversation.",
                                theme.low,
                                cx,
                            )))
                        }
                    })
                    .children(tips),
            )
            .into_any_element()
    }
}
