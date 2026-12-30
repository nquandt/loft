//! Pinned messages in a conversation, and the way to one message far up.

use std::time::Duration;

use gpui::{
    AnyElement, Context, Div, FontWeight, ListOffset, Role, Stateful, Window, div, prelude::*, px,
};
use loft_client::{Command, Content, Message, MessageId};

use crate::{
    Host,
    conversation::{ConversationView, Event},
    parts,
    theme::Theme,
};

/// A message that was looked for is marked for this long.
const MARKED: Duration = Duration::from_millis(2200);
/// Frames to wait for the layout of a conversation that just opened.
const PATIENCE: u8 = 10;

impl ConversationView {
    /// Goes to a message and marks it for a moment. If it is on the screen, nothing moves.
    pub(crate) fn jump(&mut self, id: MessageId, cx: &mut Context<Self>) {
        let Some(ix) = self.conversation.messages.iter().position(|m| m.id == id) else { return };
        self.leave_menu();
        let view = self.list.viewport_bounds();
        let seen = self.list.bounds_for_item(ix).is_some_and(|item| {
            item.top() >= view.top() && item.bottom().min(item.top() + px(60.)) <= view.bottom()
        });
        if !seen {
            self.list.scroll_to(ListOffset { item_ix: ix, offset_in_item: px(0.) });
            self.lowering = Some((ix, PATIENCE));
        }
        let end = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(MARKED).await;
            this.update(cx, |this, cx| {
                this.marked = None;
                cx.notify();
            })
            .ok();
        });
        self.marked = Some((id, end));
        cx.notify();
    }

    /// The list can only put a message at its upper edge, and knows the heights of the messages
    /// above it one frame later. Then this one moves down, so that they show too.
    pub(crate) fn lower_soon(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some((ix, frames)) = self.lowering.take() else { return };
        let this = cx.weak_entity();
        window.on_next_frame(move |_, cx| {
            this.update(cx, |this, cx| {
                let view = this.list.viewport_bounds();
                let goal = view.top() + view.size.height * 0.3;
                let Some(item) = this.list.bounds_for_item(ix).filter(|_| !view.is_empty()) else {
                    // A conversation that just opened is not laid out yet.
                    if frames > 0 {
                        this.lowering = this.lowering.or(Some((ix, frames - 1)));
                        cx.notify();
                    }
                    return;
                };
                if item.top() < goal {
                    this.list.scroll_by(item.top() - goal);
                    cx.notify();
                }
            })
            .ok();
        });
    }

    pub(crate) fn is_pinned(&self, id: MessageId) -> bool {
        self.conversation.pinned.contains(&id)
    }

    /// For the menu of a message.
    pub(crate) fn pin_item(
        &self,
        message: &Message,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if !matches!(message.content, Content::Text(_) | Content::File(_)) {
            return None;
        }
        let (id, on) = (message.id, !self.is_pinned(message.id));
        let item = parts::menu_item(if on { "Pin" } else { "Unpin" }, theme);
        Some(item.on_click(cx.listener(move |this, _, _, cx| {
            let conversation = this.conversation.id;
            this.handle.send(Command::Pin { conversation, message: id, on });
            this.leave_menu();
            cx.notify();
        })))
    }

    /// In the header. A phone has no room for a button of its own for the pinned messages: there
    /// the name of the conversation leads to them (`pin_count`).
    pub(crate) fn find_buttons(&self, theme: Theme, cx: &mut Context<Self>) -> Vec<Stateful<Div>> {
        let touch = cx.global::<Host>().touch;
        let button = |icon, label, typing, cx: &mut Context<Self>| {
            parts::icon_button(icon, label, theme, cx)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(Event::Find { typing })))
        };
        let pins = (!touch && !self.conversation.pinned.is_empty())
            .then(|| button("pin", "Pinned messages", false, cx));
        pins.into_iter().chain([button("search", "Search in this chat", true, cx)]).collect()
    }

    /// Beside the name on a phone, while something is pinned.
    pub(crate) fn pin_count(&self, theme: Theme, cx: &Context<Self>) -> Option<Div> {
        let count = self.conversation.pinned.len();
        (count > 0 && cx.global::<Host>().touch).then(|| {
            div()
                .debug_selector(|| "pin count".into())
                .flex_none()
                .flex()
                .items_center()
                .gap(px(2.))
                .text_size(px(13.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.mid)
                .child(parts::icon("pin", 14., theme.mid))
                .child(count.to_string())
        })
    }

    /// The name in the header, on a phone. It leads to the pinned messages while there are some.
    pub(crate) fn title_button(&self, title: Div, cx: &mut Context<Self>) -> AnyElement {
        if self.conversation.pinned.is_empty() || !cx.global::<Host>().touch {
            return title.into_any_element();
        }
        title
            .id("to the pins")
            .debug_selector(|| "to the pins".into())
            .role(Role::Button)
            .aria_label("Pinned messages")
            .min_h(px(44.))
            .justify_center()
            .active(|d| d.opacity(0.6))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Event::Find { typing: false })))
            .into_any_element()
    }
}
