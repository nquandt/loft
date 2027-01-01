//! What the other person shows in a call: a small card over the app that one can drag. A click
//! makes it fill the window. In a browser the page does this itself (`web/video.js`).

use std::sync::Arc;

use gpui::{
    App, Bounds, Context, Entity, FocusHandle, Global, KeyDownEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, Pixels, Point, RenderImage, Role, Size, Window, div, img, point,
    prelude::*, px, rgb, size,
};
use loft_client::Route;

use super::call;
use crate::{Call, CallPhase, Host, app::WIDE, parts, theme::Theme};

/// Space between the card and the edge of the window.
const EDGE: f32 = 12.;
/// A hand is never quite still when it clicks.
const STILL: f32 = 4.;

pub(crate) struct Watching {
    picture: Option<Arc<RenderImage>>,
    large: bool,
    /// The card stays at one side. This is where it is from the top.
    right: bool,
    top: f32,
    drag: Option<Drag>,
    focus: FocusHandle,
}

struct Drag {
    from: Point<Pixels>,
    card: Point<Pixels>,
    now: Point<Pixels>,
    moved: bool,
}

struct Shown(Entity<Watching>);

impl Global for Shown {}

/// The newest picture of the other person. The one before is forgotten.
pub fn set_call_picture(picture: Option<Arc<RenderImage>>, cx: &mut App) {
    let Some(view) = cx.try_global::<Shown>().map(|it| it.0.clone()) else { return };
    let old = view.update(cx, |this, cx| {
        cx.notify();
        std::mem::replace(&mut this.picture, picture)
    });
    if let Some(old) = old {
        cx.drop_image(old, None);
    }
}

impl Watching {
    pub fn new(cx: &mut App) -> Entity<Self> {
        let view = cx.new(|cx| Self {
            picture: None,
            large: false,
            right: true,
            top: 136.,
            drag: None,
            focus: cx.focus_handle(),
        });
        cx.set_global(Shown(view.clone()));
        view
    }

    pub fn resize(&mut self, large: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.large = large;
        self.drag = None;
        if large {
            window.focus(&self.focus, cx);
        }
        cx.notify();
    }

    /// Every shape gets about the same surface.
    fn card(&self, picture: Size<f32>, area: Bounds<Pixels>) -> Bounds<Pixels> {
        let (width, height) = (f32::from(area.size.width), f32::from(area.size.height));
        let shape = picture.width / picture.height;
        let wide = (250. * shape.sqrt()).min(340.).min(width * 0.62);
        let high = wide / shape;
        let left = if self.right { width - wide - EDGE } else { EDGE };
        let top = self.top.min(height - high - EDGE - 60.).max(EDGE + 48.);
        let place = match &self.drag {
            Some(drag) if drag.moved => drag.card + (drag.now - drag.from),
            _ => area.origin + point(px(left), px(top)),
        };
        Bounds::new(place, size(px(wide), px(high)))
    }

    fn drop_card(&mut self, area: Bounds<Pixels>, card: Bounds<Pixels>) {
        self.right = card.center().x > area.center().x;
        self.top = f32::from(card.top() - area.top());
        self.drag = None;
    }
}

/// There is a card or a large picture, with the numbers of the connection on it.
pub(crate) fn is_watching(cx: &App) -> bool {
    let picture = cx.try_global::<Shown>().is_some_and(|it| it.0.read(cx).picture.is_some());
    picture && shows(cx.global::<Host>().call.as_ref()).is_some()
}

fn shows(call: Option<&Call>) -> Option<Call> {
    call.filter(|it| it.they_show && it.phase == CallPhase::Talking).cloned()
}

impl Render for Watching {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let nothing = div().absolute();
        let Some(call) = shows(cx.global::<Host>().call.as_ref()) else {
            (self.large, self.drag) = (false, None);
            return nothing.into_any_element();
        };
        let Some(image) = self.picture.clone() else { return nothing.into_any_element() };
        let dots = image.size(0);
        let dots = size(i32::from(dots.width) as f32, i32::from(dots.height) as f32);
        // Pictures look best on black, also in the light theme.
        let theme = Theme::dark();
        let picture = img(image).absolute().size_full().object_fit(ObjectFit::Contain);
        let paused = (call.route == Some(Route::Relay)).then(|| {
            div()
                .absolute()
                .size_full()
                .flex()
                .flex_col()
                .justify_center()
                .px(px(16.))
                .text_center()
                .bg(gpui::black().opacity(0.6))
                .child(parts::small("Paused until there is a direct connection", theme.ink, cx))
        });
        let area = window.fully_visible_bounds();
        if self.large {
            let small = parts::icon_button("x", "Make the video small", theme, cx)
                .on_click(cx.listener(|this, _, window, cx| this.resize(false, window, cx)));
            return div()
                .id("video")
                .debug_selector(|| "large video".into())
                .role(Role::Dialog)
                .aria_label("Video")
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.resize(false, window, cx);
                    }
                }))
                .absolute()
                .size_full()
                .occlude()
                .bg(rgb(0x000000))
                .text_color(theme.ink)
                .child(picture)
                .children(paused)
                .children(call::numbers(area.size.width >= px(WIDE), theme, cx))
                .child(
                    div()
                        .absolute()
                        .top(area.top() + px(4.))
                        .left(px(8.))
                        .rounded_full()
                        .bg(theme.up)
                        .child(small),
                )
                .child(
                    div()
                        .absolute()
                        .bottom(px(20.))
                        .w_full()
                        .flex()
                        .justify_center()
                        .gap(px(12.))
                        .children(call.buttons(48., false, theme)),
                )
                .into_any_element();
        }
        let card = self.card(dots, area);
        let small = div()
            .id("video")
            .debug_selector(|| "small video".into())
            .role(Role::Button)
            .aria_label("Make the video large")
            .absolute()
            .left(card.left())
            .top(card.top())
            .w(card.size.width)
            .h(card.size.height)
            .rounded(px(14.))
            .overflow_hidden()
            .bg(rgb(0x000000))
            .border_1()
            .border_color(theme.line)
            .shadow_lg()
            .cursor_pointer()
            .occlude()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    // The message box keeps the keyboard.
                    window.prevent_default();
                    cx.stop_propagation();
                    let from = event.position;
                    this.drag = Some(Drag { from, card: card.origin, now: from, moved: false });
                    cx.notify();
                }),
            )
            .child(picture.rounded(px(14.)))
            .children(paused)
            .children(call.short_numbers(theme).map(|(color, text)| {
                div()
                    .absolute()
                    .left(px(8.))
                    .bottom(px(8.))
                    .px(px(8.))
                    .rounded(px(9.))
                    .bg(theme.up)
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(color)
                    .child(text)
            }));
        // The mouse can be faster than the card, so the whole window listens meanwhile.
        let over = self.drag.is_some().then(|| {
            div()
                .absolute()
                .size_full()
                .occlude()
                .cursor_pointer()
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    let Some(drag) = &mut this.drag else { return };
                    drag.now = event.position;
                    let way = drag.now - drag.from;
                    drag.moved |= f32::from(way.x).hypot(way.y.into()) > STILL;
                    cx.notify();
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(move |this, _, window, cx| {
                        if this.drag.as_ref().is_some_and(|drag| drag.moved) {
                            let card = this.card(dots, area);
                            this.drop_card(area, card);
                            cx.notify();
                        } else {
                            this.resize(true, window, cx);
                        }
                    }),
                )
        });
        div().absolute().size_full().child(small).children(over).into_any_element()
    }
}
