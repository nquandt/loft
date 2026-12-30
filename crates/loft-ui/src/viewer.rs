//! One picture on the whole screen.

use std::{rc::Rc, sync::Arc};

use gpui::{
    Context, EventEmitter, FocusHandle, KeyDownEvent, MouseButton, ObjectFit, RenderImage, Role,
    Task, Window, div, img, prelude::*, px, rgb,
};
use loft_client::{ConversationId, File, Handle, MessageId};

use crate::{
    Host,
    files::{self, Held, Saved},
    parts, pictures,
    theme::Theme,
};

pub struct Closed;

pub struct Viewer {
    file: Arc<File>,
    handle: Handle,
    conversation: ConversationId,
    message: MessageId,
    full: Option<Arc<RenderImage>>,
    /// Complete, so that a tap can share it at once: the system allows it only then.
    held: Option<Rc<dyn Held>>,
    note: Option<&'static str>,
    focus: FocusHandle,
    _reading: Task<()>,
    saving: Task<()>,
}

impl EventEmitter<Closed> for Viewer {}

/// Larger ones do not fit into the memory of all graphics chips.
const SIDE: u32 = 2048;

impl Viewer {
    pub fn new(
        handle: Handle,
        conversation: ConversationId,
        message: MessageId,
        file: Arc<File>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        cx.on_release(|this, cx| {
            if let Some(full) = this.full.take() {
                cx.drop_image(full, None);
            }
        })
        .detach();
        let client = handle.clone();
        let system = cx.global::<Host>().files.clone();
        let (kind, name, size) = (file.kind.clone(), file.name.clone(), file.size);
        let reading = cx.spawn(async move |this, cx| {
            let Some(held) = system.map(|system| system.hold(&name, &kind)) else { return };
            let head = files::read(handle, conversation, message, size, &held).await;
            let whole = head.is_some();
            let decode = head.is_some_and(|head| files::may_decode(&head));
            let task = this.update(cx, |this, cx| {
                if whole {
                    this.held = Some(held.clone());
                } else {
                    this.note = Some("This photo could not be read.");
                }
                cx.notify();
                decode.then(|| held.picture(SIDE, cx))
            });
            let full = match task {
                Ok(Some(task)) => task.await,
                Ok(None) => None,
                Err(_) => return,
            };
            this.update(cx, |this, cx| {
                if full.is_none() && whole {
                    this.note =
                        Some("Only a small version can be shown here. Save it to see it all.");
                }
                this.full = full;
                cx.notify();
            })
            .ok();
        });
        Self {
            file,
            handle: client,
            conversation,
            message,
            full: None,
            held: None,
            note: None,
            focus,
            _reading: reading,
            saving: Task::ready(()),
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let Some(held) = &self.held else { return };
        let saving = held.save(cx);
        self.saving = cx.spawn(async move |this, cx| {
            let note = match saving.await {
                Saved::Done => None,
                Saved::TapAgain => Some("Tap once more."),
                Saved::Failed => Some("It could not be saved."),
            };
            this.update(cx, |this, cx| {
                this.note = note;
                cx.notify();
            })
            .ok();
        });
    }
}

impl Render for Viewer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Photos look best on black, also in the light theme.
        let theme = Theme::dark();
        let touch = cx.global::<Host>().touch;
        let area = window.fully_visible_bounds();
        let height = window.viewport_size().height;
        let label = if touch { "Share or save" } else { "Save" };
        let save = parts::icon_button(if touch { "share" } else { "save" }, label, theme, cx)
            .when(self.held.is_none(), |d| d.opacity(0.4))
            .on_click(cx.listener(|this, _, _, cx| this.save(cx)));
        let close = parts::icon_button("x", "Close", theme, cx)
            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed)));
        // The one from the conversation shows until the whole picture is decoded.
        let picture = self.full.clone().or_else(|| {
            let (handle, view) = (&self.handle, cx.entity_id());
            pictures::of_message(handle, self.conversation, self.message, &self.file, view, cx)
        });
        div()
            .id("viewer")
            .debug_selector(|| "viewer".into())
            .role(Role::Dialog)
            .aria_label(self.file.name.clone())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|_, event: &KeyDownEvent, _, cx| {
                if event.keystroke.key == "escape" {
                    cx.emit(Closed);
                }
            }))
            .absolute()
            .size_full()
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .bg(rgb(0x000000))
            .text_color(theme.ink)
            .flex()
            .flex_col()
            .pt(area.top())
            .pb(height - area.bottom())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .px(px(8.))
                    .py(px(4.))
                    .child(close)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_center()
                            .text_size(px(13.))
                            .text_color(theme.mid)
                            .child(self.file.name.clone()),
                    )
                    .child(save),
            )
            .child(div().relative().flex_1().min_h_0().w_full().children(picture.map(|picture| {
                // Out of the layout, which would make room for the whole picture.
                img(picture)
                    .absolute()
                    .size_full()
                    .object_fit(ObjectFit::Contain)
                    .debug_selector(|| "photo".into())
            })))
            .child(
                // It has its place always, so the photo does not move.
                div()
                    .flex_none()
                    .h(px(40.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .px(px(16.))
                    .child(parts::small(self.note.unwrap_or_default(), theme.mid, cx).truncate()),
            )
    }
}
