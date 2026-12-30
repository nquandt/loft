//! Files in a conversation: those that wait in the message box, and those in messages.

use std::{
    rc::Rc,
    sync::atomic::{AtomicU64, Ordering},
};

use gpui::{
    AnyElement, App, Context, Div, ElementId, Hsla, MouseButton, ObjectFit, Role, Stateful, Task,
    Window, canvas, div, img, prelude::*, px, rgba, white,
};
use loft_client::{Command, File, FileOut, FileState, Message, MessageId, NewFile, SendingId};

use crate::{
    Host,
    conversation::{ConversationView, Event},
    files::{self, Chosen, Held, Saved, is_image, size, type_label},
    parts, pictures,
    theme::Theme,
};

const MAX_FILE: u64 = 100 * 1024 * 1024;
const MAX_AT_ONCE: usize = 20;

/// The files in the message box, and the one that is being opened.
#[derive(Default)]
pub(crate) struct FileBox {
    chosen: Vec<(SendingId, Chosen)>,
    /// Why a file is not in the box.
    note: Option<String>,
    opening: Option<(MessageId, Opening)>,
}

enum Opening {
    Reading {
        _task: Task<()>,
    },
    /// It took so long that the system wants to see another tap.
    TapAgain(Rc<dyn Held>),
    Failed,
}

/// What a file says about itself, and what a tap on it does.
struct Status {
    text: Option<String>,
    tap: Tap,
    can_stop: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Tap {
    Open,
    Get,
    Nothing,
}

fn status(file: &File, friend: &str, opening: Option<&Opening>) -> Status {
    let say = |text: &str| Some(text.to_string());
    let direct = || say("Larger than 5 MB. Waits for a direct connection.");
    let (text, tap, can_stop) = match (file.state, file.out) {
        (FileState::Here, out) => {
            let text = match (opening, out) {
                (Some(Opening::Reading { .. }), _) => say("Opening"),
                (Some(Opening::TapAgain(_)), _) => say("Tap again to open it"),
                (Some(Opening::Failed), _) => say("It could not be opened"),
                (None, Some(FileOut::Going(percent))) => Some(format!("{percent} % sent")),
                (None, Some(FileOut::WhenBothHere)) => Some(format!("Goes when {friend} is here")),
                (None, Some(FileOut::NeedsDirect)) => direct(),
                (None, None) => None,
            };
            (text, Tap::Open, false)
        }
        (FileState::Offered, _) => (say("Tap to get"), Tap::Get, false),
        (FileState::Getting(percent), _) => (Some(format!("{percent} %")), Tap::Nothing, true),
        (FileState::Waiting, _) => (Some(format!("Waits for {friend}")), Tap::Nothing, true),
        (FileState::NeedsDirect, _) => (direct(), Tap::Nothing, true),
        (FileState::NoSpace, _) => (say("No space here. Tap to try again"), Tap::Get, false),
        (FileState::Gone, _) => (say("Not available any more"), Tap::Get, false),
    };
    Status { text, tap, can_stop }
}

/// Keeps the proportions, and leaves enough to tap at.
fn fit(width: u32, height: u32, most: (f32, f32)) -> (f32, f32) {
    let (w, h) = (width.max(1) as f32, height.max(1) as f32);
    let scale = (most.0 / w).min(most.1 / h).min(1.);
    ((w * scale).round().clamp(120_f32.min(most.0), most.0), (h * scale).round().clamp(80., most.1))
}

impl ConversationView {
    pub(crate) fn has_files(&self) -> bool {
        !self.files.chosen.is_empty() || !self.conversation.sending.is_empty()
    }

    pub(crate) fn has_chosen_files(&self) -> bool {
        !self.files.chosen.is_empty()
    }

    pub(crate) fn attach(&mut self, new: Vec<Chosen>, cx: &mut Context<Self>) {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        self.files.note = None;
        for chosen in new {
            if chosen.size > MAX_FILE {
                self.files.note =
                    Some(format!("{} is larger than 100 MB. loft cannot send it.", chosen.name));
            } else if self.files.chosen.len() == MAX_AT_ONCE {
                self.files.note = Some(format!("{MAX_AT_ONCE} files at a time are the most."));
            } else {
                let id = SendingId(NEXT.fetch_add(1, Ordering::Relaxed));
                self.files.chosen.push((id, chosen));
            }
        }
        cx.notify();
    }

    pub(crate) fn send_files(&mut self, cx: &mut App) {
        self.files.note = None;
        let mut files = Vec::new();
        for (id, chosen) in std::mem::take(&mut self.files.chosen) {
            let Chosen { name, kind, size, picture, open } = chosen;
            files.push(NewFile { id, name, kind, size, picture, bytes: open(cx) });
        }
        if !files.is_empty() {
            let conversation = self.conversation.id;
            self.handle.send(Command::SendFiles { conversation, files });
        }
    }

    // The message box

    pub(crate) fn plus(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Stateful<Div>> {
        let files = cx.global::<Host>().files.clone()?;
        Some(
            parts::icon_button("plus", "Add a photo or file", theme, cx)
                .when(cx.global::<Host>().touch, |d| d.rounded(px(22.)))
                .on_mouse_down(MouseButton::Left, |_, window, cx| {
                    window.prevent_default();
                    cx.stop_propagation();
                })
                .on_click(move |_, _, cx| files.pick(cx)),
        )
    }

    /// What will go out, and what is on its way into the conversation.
    pub(crate) fn chips(&self, theme: Theme, cx: &mut Context<Self>) -> Option<Div> {
        if !self.has_files() && self.files.note.is_none() {
            return None;
        }
        let mut chips = Vec::new();
        for sending in &self.conversation.sending {
            let id = sending.id;
            let text = format!("{} %", sending.percent);
            chips.push(self.chip(id, &sending.name, text, None, theme, cx).on_click(
                cx.listener(move |this, _, _, _| this.handle.send(Command::CancelSending(id))),
            ));
        }
        for (id, chosen) in &self.files.chosen {
            let id = *id;
            let picture = chosen.picture.as_ref().map(|picture| picture.preview.clone());
            let picture = picture.and_then(|jpeg| pictures::chosen(id, &jpeg, cx.entity_id(), cx));
            let picture = picture.map(|picture| {
                img(picture)
                    .size(px(CHIP - 16.))
                    .flex_none()
                    .rounded(px(if cx.global::<Host>().touch { 11. } else { 6. }))
                    .object_fit(ObjectFit::Cover)
                    .into_any_element()
            });
            let text = size(chosen.size);
            chips.push(self.chip(id, &chosen.name, text, picture, theme, cx).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.files.chosen.retain(|(other, _)| *other != id);
                    cx.notify();
                }),
            ));
        }
        let row = (!chips.is_empty()).then(|| {
            div()
                .id("chosen files")
                .debug_selector(|| "chosen files".into())
                .flex()
                .gap(px(8.))
                .overflow_x_scroll()
                .children(chips.into_iter().map(|chip| chip.0))
        });
        let note = self.files.note.clone();
        Some(
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .px(px(8.))
                .pt(px(8.))
                .children(row)
                .children(note.map(|note| parts::small(note, theme.accent, cx).px(px(8.)))),
        )
    }

    fn chip(
        &self,
        id: SendingId,
        name: &str,
        detail: String,
        picture: Option<AnyElement>,
        theme: Theme,
        cx: &App,
    ) -> Chip {
        let square = || {
            div()
                .size(px(CHIP - 16.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(if cx.global::<Host>().touch { 11. } else { 6. }))
                .bg(theme.sel)
                .child(parts::icon("file", 22., theme.mid))
                .into_any_element()
        };
        let label = format!("Remove {name}");
        let remove = div()
            .id(ElementId::NamedInteger("remove".into(), id.0))
            .role(Role::Button)
            .aria_label(label.clone())
            .debug_selector(move || label)
            .flex_none()
            .size(px(44.))
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, window, cx| {
                window.prevent_default();
                cx.stop_propagation();
            })
            .child(parts::icon("x", 17., theme.mid));
        let chip = div()
            .flex_none()
            .h(px(CHIP))
            .w(px(214.))
            .pl(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .rounded(px(if cx.global::<Host>().touch { 19. } else { 9. }))
            .border_1()
            .border_color(theme.line)
            .child(picture.unwrap_or_else(square))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(parts::small(name.to_string(), theme.ink, cx).truncate())
                    .child(parts::small(detail, theme.low, cx).truncate()),
            );
        Chip(chip, remove)
    }

    // Messages

    fn command(&self, message: MessageId, get: bool) {
        let conversation = self.conversation.id;
        self.handle.send(if get {
            Command::GetFile { conversation, message }
        } else {
            Command::StopFile { conversation, message }
        });
    }

    fn tap_file(&mut self, message: &Message, tap: Tap, cx: &mut Context<Self>) {
        let loft_client::Content::File(file) = &message.content else { return };
        match tap {
            Tap::Nothing => {}
            Tap::Get => self.command(message.id, true),
            Tap::Open if is_image(file) => cx.emit(Event::View(message.id, file.clone())),
            Tap::Open => self.save_file(message.id, file, cx),
        }
    }

    /// Gives the file to the system, which lets the person open, share or keep it.
    pub(crate) fn save_file(&mut self, message: MessageId, file: &File, cx: &mut Context<Self>) {
        let ready = match self.files.opening.take() {
            Some((id, Opening::TapAgain(held))) if id == message => Some(held),
            _ => None,
        };
        let Some(system) = cx.global::<Host>().files.clone() else { return };
        // Saving begins at once if it can: the system wants to see the tap.
        let saving = ready.map(|held| (held.save(cx), held));
        let (handle, conversation, size) = (self.handle.clone(), self.conversation.id, file.size);
        let (name, kind) = (file.name.clone(), file.kind.clone());
        let task = cx.spawn(async move |this, cx| {
            let (saved, held) = match saving {
                Some((saving, held)) => (saving.await, held),
                None => {
                    let held = system.hold(&name, &kind);
                    let read = files::read(handle, conversation, message, size, &held).await;
                    let saved = match read {
                        Some(_) => cx.update(|cx| held.save(cx)).await,
                        None => Saved::Failed,
                    };
                    (saved, held)
                }
            };
            this.update(cx, |this, cx| {
                this.files.opening = match saved {
                    Saved::Done => None,
                    Saved::TapAgain => Some((message, Opening::TapAgain(held))),
                    Saved::Failed => Some((message, Opening::Failed)),
                };
                cx.notify();
            })
            .ok();
        });
        self.files.opening = Some((message, Opening::Reading { _task: task }));
        cx.notify();
    }

    pub(crate) fn file(
        &self,
        ix: usize,
        message: &Message,
        file: &File,
        theme: Theme,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let opening = self.files.opening.as_ref().filter(|(id, _)| *id == message.id);
        let friend =
            if self.conversation.notes { "your other device" } else { &self.conversation.name };
        let status = status(file, friend, opening.map(|(_, opening)| opening));
        // What is left beside the person's picture on a narrow phone.
        let room = (window.fully_visible_bounds().size.width.as_f32() - 90.).max(120.);
        let image = file.picture.as_ref().map(|p| fit(p.width, p.height, (room.min(300.), 320.)));
        let boxes = self.boxes.clone();
        let place =
            canvas(|_, _, _| {}, move |bounds, _, _, _| boxes.borrow_mut().push((ix, bounds)))
                .absolute()
                .size_full();
        let (tapped, tap) = (message.clone(), status.tap);
        let id = message.id;
        let stop = status.can_stop.then(|| {
            div()
                .id(("stop", ix))
                .role(Role::Button)
                .aria_label("Stop")
                .debug_selector(move || format!("stop {ix}"))
                .flex_none()
                .size(px(44.))
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.command(id, false);
                    cx.stop_propagation();
                }))
        });
        let base = div()
            .id(("file", ix))
            .role(Role::Button)
            .aria_label(format!("{}, {}", file.name, status.text.clone().unwrap_or_default()))
            .debug_selector(move || format!("file {ix}"))
            .relative()
            .flex_none()
            .overflow_hidden()
            .when(status.tap != Tap::Nothing, |d| d.cursor_pointer())
            .on_click(cx.listener(move |this, _, _, cx| this.tap_file(&tapped, tap, cx)));
        let shape = match image {
            Some((width, height)) => {
                let conversation = self.conversation.id;
                let found = pictures::of_message(
                    &self.handle,
                    conversation,
                    message.id,
                    file,
                    cx.entity_id(),
                    cx,
                );
                // What is no photo says what it is.
                let label = (!is_image(file)).then(|| {
                    format!("{} · {}", type_label(&file.name, &file.kind), size(file.size))
                });
                let text = match (label, status.text) {
                    (Some(label), Some(text)) => Some(format!("{label} · {text}")),
                    (label, Some(text)) if status.tap == Tap::Get && label.is_none() => {
                        Some(format!("{text} · {}", size(file.size)))
                    }
                    (label, text) => text.or(label),
                };
                base.w(px(width))
                    .h(px(height))
                    .rounded(px(14.))
                    .bg(theme.sel)
                    .children(found.map(|found| {
                        img(found)
                            .absolute()
                            .size_full()
                            .rounded(px(14.))
                            .object_fit(ObjectFit::Cover)
                    }))
                    .children((!is_image(file)).then(|| {
                        div().absolute().size_full().flex().items_center().justify_center().child(
                            div()
                                .size(px(48.))
                                .rounded_full()
                                .bg(shade())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(parts::icon("play", 24., white())),
                        )
                    }))
                    .children(text.map(|text| {
                        div().absolute().left(px(8.)).right(px(8.)).bottom(px(8.)).flex().child(
                            div()
                                .min_w_0()
                                .px(px(10.))
                                .py(px(4.))
                                .rounded(px(13.))
                                .bg(shade())
                                .text_size(px(13.))
                                .line_height(px(18.))
                                .text_color(white())
                                .child(text),
                        )
                    }))
                    .children(stop.map(|stop| {
                        stop.absolute().top_0().right_0().child(
                            div()
                                .size(px(28.))
                                .rounded_full()
                                .bg(shade())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(parts::icon("x", 15., white())),
                        )
                    }))
            }
            None => {
                let about = format!("{} · {}", type_label(&file.name, &file.kind), size(file.size));
                let detail = match (status.text, status.tap) {
                    (Some(text), Tap::Get) if file.state == FileState::Offered => {
                        format!("{about} · {text}")
                    }
                    (Some(text), _) => text,
                    (None, _) => about,
                };
                // A large one has more to say at times. It keeps the space for that, so that
                // nothing moves.
                let lines = if file.size > 5 * 1024 * 1024 { 2. } else { 1. };
                let line = if cx.global::<Host>().touch { 20. } else { 18. };
                base.w(px(room.min(300.)))
                    .h(px((1. + lines) * line + 22.))
                    .pl(px(12.))
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .rounded(px(14.))
                    .bg(theme.up)
                    .border_1()
                    .border_color(theme.line)
                    .hover(|d| d.bg(theme.sel))
                    .child(parts::icon("file", 26., theme.mid))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .pr(px(if stop.is_some() { 0. } else { 14. }))
                            .child(parts::small(file.name.clone(), theme.ink, cx).truncate())
                            .child(
                                parts::small(detail, theme.low, cx)
                                    .h(px(lines * line))
                                    .when(lines < 2., |d| d.truncate()),
                            ),
                    )
                    .children(stop.map(|stop| stop.child(parts::icon("x", 17., theme.mid))))
            }
        };
        // The name of the person or the message above needs a little distance.
        div().py(px(4.)).flex().child(shape.child(place)).into_any_element()
    }
}

/// The height of a file in the message box.
const CHIP: f32 = 60.;

/// Behind words on a picture.
fn shade() -> Hsla {
    rgba(0x0000_00A8).into()
}

struct Chip(Div, Stateful<Div>);

impl Chip {
    fn on_click(self, run: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static) -> (Div,) {
        (self.0.child(self.1.on_click(run)),)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_keep_their_proportions() {
        assert_eq!(fit(4000, 3000, (300., 320.)), (300., 225.));
        assert_eq!(fit(3000, 4000, (300., 320.)), (240., 320.));
        assert_eq!(fit(200, 100, (300., 320.)), (200., 100.));
        assert_eq!(fit(1, 100_000, (300., 320.)), (120., 320.));
        assert_eq!(fit(100_000, 1, (300., 320.)), (300., 80.));
        assert_eq!(fit(0, 0, (300., 320.)), (120., 80.));
    }
}
