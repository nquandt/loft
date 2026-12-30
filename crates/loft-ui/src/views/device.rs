//! One device of the person: its name, and how to shut it out.

use std::collections::BTreeSet;

use gpui::{AnyElement, Context, Window, div, prelude::*, px};
use loft_client::{Command, Device};

use crate::{
    app::{Loft, Place},
    parts::{self, Kind},
    theme::Theme,
    views::settings::is_phone,
};

/// What the person has chosen on this page so far.
#[derive(Default)]
pub(crate) struct Removing {
    /// Devices that go together with the open one.
    too: BTreeSet<[u8; 32]>,
    sent: bool,
}

impl Loft {
    fn device(&self, id: [u8; 32]) -> Option<&Device> {
        self.snapshot.devices.iter().find(|d| d.id == id && !d.this_one)
    }

    /// Those that came in through it. This device always stays.
    fn added_by<'a>(&'a self, device: &'a Device) -> impl Iterator<Item = &'a Device> {
        device.added.iter().filter_map(|id| self.device(*id))
    }

    pub(crate) fn remove_device(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let Place::Device(id) = self.place else { return };
        let words = self.start.typed_words(cx);
        let waits = self.removing.sent && self.snapshot.problem.is_none();
        let Some(device) = self.device(id).filter(|_| !words.is_empty() && !waits) else { return };
        let too = self.added_by(device).map(|d| d.id).filter(|id| self.removing.too.contains(id));
        let devices = [id].into_iter().chain(too).collect();
        self.removing.sent = true;
        self.handle.send(Command::DismissProblem);
        self.handle.send(Command::RemoveDevices { devices, words });
        cx.notify();
    }

    pub(crate) fn name_device(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Place::NameDevice(device) = self.place else { return };
        let Some(known) = self.snapshot.devices.iter().find(|d| d.id == device) else { return };
        let typed = self.device_name.read(cx).text().trim().to_owned();
        // Its kind is what it is called without a name.
        let name = if typed == known.kind { String::new() } else { typed };
        self.handle.send(Command::NameDevice { device, name });
        self.go(Place::Settings, window, cx);
    }

    pub(crate) fn name_page(
        &self,
        id: [u8; 32],
        wide: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(device) = self.snapshot.devices.iter().find(|d| d.id == id) else {
            return self.page("Device", wide, theme, cx, div());
        };
        let content = div()
            .gap(px(16.))
            .child(parts::title(if device.this_one { "This device" } else { "Your device" }, cx))
            .child(
                parts::field(&self.device_name, 10., theme).debug_selector(|| "device name".into()),
            )
            .child(parts::small(
                format!(
                    "Only your devices see this name. Leave it empty to call it {}.",
                    device.kind
                ),
                theme.low,
                cx,
            ))
            .child(parts::button(
                "Save",
                Kind::Main,
                true,
                theme,
                cx,
                cx.listener(|this, _, window, cx| this.name_device(window, cx)),
            ))
            .when(!device.this_one, |d| {
                d.child(parts::button(
                    "Remove this device",
                    Kind::Quiet,
                    true,
                    theme,
                    cx,
                    cx.listener(move |this, _, window, cx| {
                        this.go(Place::Device(id), window, cx);
                    }),
                ))
            });
        self.page("Device", wide, theme, cx, content)
    }

    pub(crate) fn device_page(
        &self,
        id: [u8; 32],
        wide: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // It is gone, and the page changes in a moment.
        let Some(device) = self.device(id) else {
            return self.page("Remove a device", wide, theme, cx, div());
        };
        let busy = self.removing.sent && self.snapshot.problem.is_none();
        let ready = !self.start.words.read(cx).is_blank() && !busy;
        let added: Vec<_> = self
            .added_by(device)
            .map(|other| {
                let (id, goes) = (other.id, self.removing.too.contains(&other.id));
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .child(parts::icon(
                        if is_phone(&other.kind) { "phone" } else { "laptop" },
                        17.,
                        theme.mid,
                    ))
                    .child(div().flex_1().min_w_0().child(other.label.clone()).child(parts::small(
                        if goes { "Is removed too" } else { "Stays" },
                        if goes { theme.accent } else { theme.low },
                        cx,
                    )))
                    .child(parts::button(
                        if goes { "Keep it" } else { "Remove too" },
                        Kind::Quiet,
                        true,
                        theme,
                        cx,
                        cx.listener(move |this, _, _, cx| {
                            if !this.removing.too.remove(&id) {
                                this.removing.too.insert(id);
                            }
                            cx.notify();
                        }),
                    ))
            })
            .collect();
        let content = div()
            .gap(px(16.))
            .child(parts::title(format!("Remove “{}”?", device.label), cx))
            // A thief can give it another name, but not another kind.
            .when(device.label != device.kind, |d| {
                d.child(parts::small(format!("It is: {}", device.kind), theme.mid, cx))
            })
            .child(parts::say(
                "It gets no new messages, and nobody accepts anything from it. When it connects again, loft erases itself there. What it already has can be read until then.",
                theme,
                cx,
            ))
            .when(!added.is_empty(), |d| {
                d.child(parts::small(
                    "These devices were added with it. Remove any that you do not know.",
                    theme.mid,
                    cx,
                ))
                .child(parts::card(theme).children(added))
            })
            .child(parts::small(
                "Type your 24 words. Only they can remove a device, so nobody with a stolen one can.",
                theme.mid,
                cx,
            ))
            .child(
                parts::field(&self.start.words, 10., theme)
                    .debug_selector(|| "words".into())
                    .min_h(px(120.))
                    .items_start(),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(div().flex_1().child(self.paste_words("Paste", theme, cx)))
                    .child(div().flex_1().min_w_0().child(parts::button(
                        if busy { "One moment" } else { "Remove it" },
                        Kind::Main,
                        ready,
                        theme,
                        cx,
                        cx.listener(|this, _, window, cx| this.remove_device(window, cx)),
                    ))),
            );
        self.page("Remove a device", wide, theme, cx, content)
    }
}
