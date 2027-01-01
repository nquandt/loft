//! What a person sees of loft. All of it hangs on one `loft_client::Handle`.

mod app;
mod assets;
mod conversation;
mod file_views;
mod files;
mod parts;
mod pictures;
mod pins;
mod qr;
#[cfg(feature = "testing")]
pub mod testing;
mod text;
mod text_box;
mod theme;
mod viewer;
mod views;

use std::rc::Rc;

use gpui::{
    App, AppContext as _, Entity, Global, KeyBinding, Window, WindowAppearance, WindowOptions,
};
use loft_client::{ConversationId, Handle, Route};

pub use app::Loft;
pub use assets::Assets;
pub use files::{Chosen, Files, Held, Saved};
pub use views::watching::set_call_picture;

pub type TurnOn = Rc<dyn Fn(&mut App)>;
pub type Share = Rc<dyn Fn(&str)>;
pub type OnCall = Rc<dyn Fn(CallAction, &mut App)>;
pub type OnUpdate = Rc<dyn Fn(UpdateAction, &mut App)>;

/// What the program knows about the device and does for the interface.
#[derive(Clone)]
pub struct Host {
    /// The main pointer is a finger: larger things, and Enter makes a new line.
    pub touch: bool,
    /// Keyboard paste arrives as an input event (web), so no key is bound to it.
    pub browser_paste: bool,
    /// The system blurs a strip below its status bar (iPhone home-screen app).
    pub blurred_top: bool,
    /// Copying works. Browsers allow it only on secure pages.
    pub clipboard: bool,
    /// An iPhone's browser tab: the home-screen app will not see what is stored here.
    pub home_screen_first: bool,
    /// Dark or light, instead of the system's choice.
    pub look: Option<WindowAppearance>,
    /// What other devices call this one, such as "iPhone".
    pub device_label: String,
    /// Which build this is, for the settings.
    pub version: String,
    /// The heights of the screen and the page, to find layout faults on phones.
    pub sizes: Option<Rc<dyn Fn() -> String>>,
    pub notifications: Notifications,
    /// Asks for permission and subscribes. Runs inside the person's tap.
    pub turn_on_notifications: Option<TurnOn>,
    /// Makes voice calls, if the program can. Runs inside the person's tap.
    pub calls: Option<OnCall>,
    pub call: Option<Call>,
    pub call_choices: CallChoices,
    /// Opens the camera to scan a code, if there is one. What it sees goes to `Loft::scanned`. Runs
    /// inside the person's tap.
    pub scan: Option<Rc<dyn Fn()>>,
    /// Opens the system's share sheet with a link.
    pub share: Option<Share>,
    /// Picks, shows and saves files.
    pub files: Option<Rc<dyn Files>>,
    /// Looks for new versions, if the program does that itself.
    pub updates: Option<Updates>,
    pub update: Option<OnUpdate>,
}

impl Global for Host {}

impl Default for Host {
    fn default() -> Self {
        Self {
            touch: false,
            browser_paste: false,
            blurred_top: false,
            clipboard: true,
            home_screen_first: false,
            look: None,
            device_label: "This device".into(),
            version: "test".into(),
            sizes: None,
            notifications: Notifications::None,
            turn_on_notifications: None,
            calls: None,
            call: None,
            call_choices: CallChoices::default(),
            scan: None,
            share: None,
            files: None,
            updates: None,
            update: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Updates {
    pub state: Update,
    /// Without asking, when nobody uses loft.
    pub by_itself: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Update {
    Newest,
    Looking,
    /// There is this newer version.
    Found(String),
    /// How much of it is here, in percent.
    Getting(u64),
    /// This version waits for a restart, because a restart now would lose something.
    Ready(String),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UpdateAction {
    Look,
    /// Gets the new version and restarts, or only restarts.
    Install,
    ByItself(bool),
}

/// Tells the interface about a change of the updates.
pub fn set_updates(updates: Updates, cx: &mut App) {
    cx.global_mut::<Host>().updates = Some(updates);
}

/// Messages shown while loft is closed.
#[derive(Clone, Debug, PartialEq)]
pub enum Notifications {
    /// This device cannot do it.
    None,
    Off,
    Asking,
    On,
    /// The person or the system said no. Only the system's settings can change that.
    Blocked,
    Failed(String),
}

/// Tells the interface about a change that the program saw.
pub fn set_notifications(state: Notifications, cx: &mut App) {
    cx.global_mut::<Host>().notifications = state;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CallAction {
    Start(ConversationId),
    Answer,
    /// Also declines.
    HangUp,
    Mute(bool),
    /// Loud, or on the earpiece of a phone.
    Speaker(bool),
    Camera(bool),
    Screen(bool),
    /// Shows how good the connection is.
    Numbers(bool),
    /// A shared screen is sharp rather than smooth.
    Sharp(bool),
}

/// What the person chose for calls on this device. The program keeps it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CallChoices {
    pub numbers: bool,
    /// `None` where no screen can be shared.
    pub sharp: Option<bool>,
}

/// The one call of this device.
#[derive(Clone, Debug, PartialEq)]
pub struct Call {
    pub conversation: ConversationId,
    pub phase: CallPhase,
    /// How the sound travels, while there is some.
    pub route: Option<Route>,
    pub muted: bool,
    /// The system took the microphone, such as for a phone call.
    pub paused: bool,
    pub they_are_muted: bool,
    /// The other person shows a camera or a screen, and [`set_call_picture`] brings it. Never where
    /// the program draws it over the interface.
    pub they_show: bool,
    /// `None` where there is nothing to choose.
    pub speaker: Option<bool>,
    /// `None` while no picture can go out, such as without a direct path.
    pub camera: Option<bool>,
    pub screen: Option<bool>,
    pub seconds: u32,
    /// How good the connection is, if the person wants to see that and loft itself draws it.
    pub numbers: Option<CallNumbers>,
}

/// What is not known is missing.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct CallNumbers {
    /// There and back, in ms.
    pub trip: Option<f64>,
    /// In percent, of the sound that comes in.
    pub lost: Option<f64>,
    /// Of their voice, in ms, about.
    pub delay: Option<f64>,
    pub picture: Option<PictureNumbers>,
}

/// Of what the other person shows.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PictureNumbers {
    pub size: (u32, u32),
    /// A second.
    pub frames: f64,
    /// In bits a second.
    pub rate: f64,
    pub lost: Option<f64>,
    pub delay: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum CallPhase {
    Calling,
    /// They call.
    Ringing,
    Connecting,
    Talking,
    /// Why, in a word of the call protocol.
    Ended(String),
}

/// Tells the interface about a change of the call.
pub fn set_call(call: Option<Call>, cx: &mut App) {
    cx.global_mut::<Host>().call = call;
}

/// Tells the interface about a change of these choices.
pub fn set_call_choices(choices: CallChoices, cx: &mut App) {
    cx.global_mut::<Host>().call_choices = choices;
}

/// Loads fonts and keys, then opens the one window. `then` runs when the window is open.
pub fn open(
    handle: Handle,
    host: Host,
    options: WindowOptions,
    cx: &mut App,
    then: impl FnOnce(Entity<Loft>, &mut Window, &mut App) + 'static,
) {
    if let Err(error) = assets::load_fonts(cx) {
        log::error!("could not load the fonts: {error:#}");
    }
    bind_keys(&host, cx);
    cx.set_global(host);
    let opening = cx.open_window(options, |window, cx| cx.new(|cx| Loft::new(handle, window, cx)));
    cx.spawn(async move |cx| {
        let result = match opening.await {
            Ok(window) => window.update(cx, |_, window, cx| {
                let loft = cx.entity();
                window.defer(cx, move |window, cx| then(loft, window, cx));
            }),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            log::error!("could not open the window: {error:#}");
        }
    })
    .detach();
}

fn bind_keys(host: &Host, cx: &mut App) {
    use text_box::*;
    use views::search::{SearchAll, SearchHere};
    const BOX: Option<&str> = Some("TextBox");
    macro_rules! bind {
        ($($keys:literal => $action:ident)*) => {
            cx.bind_keys([$(KeyBinding::new($keys, $action, BOX)),*])
        };
    }
    bind! {
        "backspace" => Backspace "shift-backspace" => Backspace "delete" => Delete
        "left" => Left "right" => Right "up" => Up "down" => Down
        "home" => LineStart "end" => LineEnd
        "shift-left" => SelectLeft "shift-right" => SelectRight
        "shift-up" => SelectUp "shift-down" => SelectDown
        "shift-home" => SelectLineStart "shift-end" => SelectLineEnd
        "enter" => Enter "shift-enter" => Newline
        "tab" => NextField "shift-tab" => PreviousField
        // Mac
        "alt-left" => WordLeft "alt-right" => WordRight
        "alt-shift-left" => SelectWordLeft "alt-shift-right" => SelectWordRight
        "alt-backspace" => BackspaceWord "alt-delete" => DeleteWord
        "cmd-left" => LineStart "cmd-right" => LineEnd
        "cmd-shift-left" => SelectLineStart "cmd-shift-right" => SelectLineEnd
        "cmd-backspace" => BackspaceLine
        "cmd-a" => SelectAll "cmd-x" => Cut "cmd-z" => Undo "cmd-shift-z" => Redo
        // Windows and Linux
        "ctrl-left" => WordLeft "ctrl-right" => WordRight
        "ctrl-shift-left" => SelectWordLeft "ctrl-shift-right" => SelectWordRight
        "ctrl-backspace" => BackspaceWord "ctrl-delete" => DeleteWord
        "ctrl-a" => SelectAll "ctrl-x" => Cut "ctrl-z" => Undo "ctrl-y" => Redo
    }
    // Copy also takes text selected in the messages, so it is not bound to the box alone.
    cx.bind_keys([KeyBinding::new("cmd-c", Copy, None), KeyBinding::new("ctrl-c", Copy, None)]);
    // The page is one picture for a browser, so its own search finds nothing here.
    cx.bind_keys([
        KeyBinding::new("cmd-k", SearchAll, None),
        KeyBinding::new("ctrl-k", SearchAll, None),
        KeyBinding::new("cmd-f", SearchHere, None),
        KeyBinding::new("ctrl-f", SearchHere, None),
    ]);
    if !host.browser_paste {
        bind! { "cmd-v" => Paste "ctrl-v" => Paste }
    }
}
