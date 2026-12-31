//! The Mac and Windows program.
//!   loft [link]            open loft, and an invite or attic link in it
//!   loft --data FOLDER     keep everything in that folder: for tests, or a second person
//!   loft --relay URL       use only this relay: for tests
//!   loft --version        only say the version
//!   loft --demo[=scene]    the interface with a client that only pretends
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::{path::PathBuf, rc::Rc, sync::Arc};

use gpui::{
    App, Bounds, KeyBinding, Menu, MenuItem, QuitMode, TitlebarOptions, WindowBounds,
    WindowOptions, actions, px, size,
};
use loft_client::{Handle, Snapshot, Stage, channel};
use loft_ui::{Assets, Host};

mod calls;
mod client;
mod files;
#[cfg(feature = "shots")]
mod shots;
mod talk;
mod update;

actions!(loft, [Quit]);

#[derive(Default)]
struct Arguments {
    link: Option<String>,
    data: Option<String>,
    relay: Option<String>,
    demo: Option<String>,
    shots: Option<String>,
}

impl Arguments {
    fn read(mut list: impl Iterator<Item = String>) -> Self {
        let mut found = Self::default();
        while let Some(argument) = list.next() {
            match argument.split_once('=').unwrap_or((&argument, "")) {
                ("--data", _) => found.data = list.next(),
                ("--relay", _) => found.relay = list.next(),
                ("--demo", "") => found.demo = Some("welcome".into()),
                ("--demo", scene) => found.demo = Some(scene.into()),
                ("--shots", folder) => found.shots = Some(folder.into()),
                _ if argument.contains('#') => found.link = Some(argument),
                _ => log::warn!("loft does not know {argument}"),
            }
        }
        found
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    // The updater asks a new version this before it takes the place of the old one.
    if std::env::args().nth(1).as_deref() == Some("--version") {
        return println!("loft {}", update::version());
    }
    let arguments = Arguments::read(std::env::args().skip(1));
    #[cfg(feature = "shots")]
    if let Some(folder) = arguments.shots {
        return shots::run(folder.as_ref());
    }
    gpui_platform::application()
        .with_assets(Assets)
        .with_quit_mode(QuitMode::LastWindowClosed)
        .run(move |cx: &mut App| {
            // Without windows nobody holds the client, so it stops, and then the program ends.
            cx.on_action(|_: &Quit, cx| {
                for window in cx.windows() {
                    window.update(cx, |_, window, _| window.remove_window()).ok();
                }
            });
            cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
            cx.set_menus(vec![Menu::new("loft").items([MenuItem::action("Quit loft", Quit)])]);
            let bounds = Bounds::centered(None, size(px(1040.), px(720.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(360.), px(440.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("loft".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };
            let Arguments { link, data, relay, demo, .. } = arguments;
            let (handle, client) = match &demo {
                #[cfg(feature = "demo")]
                Some(scene) => (loft_ui::testing::start(scene, cx), None),
                _ => real(data, relay),
            };
            let (running, folder) = client.unzip();
            let talking = folder.as_ref().and_then(|folder| talk::start(&handle, folder, cx));
            if let Some(mut running) = running {
                let talking = talking.clone();
                cx.on_app_quit(move |_| {
                    // First, so that the client can still carry the goodbye.
                    if let Some(talking) = &talking {
                        talking.end();
                    }
                    running.end();
                    async {}
                })
                .detach();
            }
            let updating = folder.and_then(|folder| update::start(&folder, cx));
            let files = Rc::new(files::Disk::default());
            let update = updating.clone().map(|updating| {
                Rc::new(move |action, cx: &mut App| updating.act(action, cx)) as Rc<_>
            });
            let calls = talking.clone();
            let host = Host {
                files: Some(files.clone()),
                update,
                call_choices: talking.as_ref().map(|it| it.choices()).unwrap_or_default(),
                calls: calls.map(|it| Rc::new(move |action, cx: &mut App| it.act(action, cx)) as _),
                ..host()
            };
            loft_ui::open(handle, host, options, cx, move |loft, window, cx| {
                files.connect(loft.clone(), window.window_handle());
                if let Some(talking) = talking {
                    talking.connect(window.window_handle());
                }
                if let Some(updating) = updating {
                    updating.connect(&loft, cx);
                }
                #[cfg(feature = "demo")]
                if let Some(scene) = &demo {
                    loft.update(cx, |loft, cx| loft_ui::testing::visit(loft, scene, window, cx));
                }
                if let Some(link) = link {
                    loft.update(cx, |loft, cx| loft.open_link(&link, window, cx));
                }
            });
        });
}

fn host() -> Host {
    let device_label = if cfg!(target_os = "macos") { "Mac" } else { "PC" };
    Host { device_label: device_label.into(), version: update::version(), ..Host::default() }
}

fn real(
    data: Option<String>,
    relay: Option<String>,
) -> (Handle, Option<(client::Running, PathBuf)>) {
    match client::start(data.map(Into::into), relay) {
        Ok((handle, running, folder)) => (handle, Some((running, folder))),
        Err(error) => {
            let (handle, worker) = channel();
            let stage = Stage::Failed(format!("loft cannot use its folder: {error}"));
            worker.snapshots.send_replace(Arc::new(Snapshot { stage, ..Snapshot::default() }));
            (handle, None)
        }
    }
}
