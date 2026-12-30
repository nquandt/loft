use std::{cell::RefCell, rc::Rc};

use gpui::{Application, ApplicationHandle, WindowOptions};
use gpui_platform_web::{CanvasFontFallback, WebBackendPreference, WebPlatform, init_logging};
use loft_client::{Command, Handle, Stage};
use loft_ui::{Assets, Host, Notifications, set_notifications};

use crate::{calls, client, files, host};

thread_local! {
    /// The browser owns the event loop, so the app must live as long as the page.
    static APP: RefCell<Option<ApplicationHandle>> = const { RefCell::new(None) };
}

pub fn start() {
    init_logging();
    // The browser draws emoji and CJK text: those fonts are many megabytes.
    let platform = WebPlatform::new_with_backend_and_font_fallback(
        false,
        WebBackendPreference::Auto,
        CanvasFontFallback::EmojiAndCjk,
    );
    let app =
        Application::with_platform(Rc::new(platform)).with_assets(Assets).run_embedded(|cx| {
            let demo = host::text("demo");
            let handle = match demo.as_deref() {
                #[cfg(feature = "demo")]
                Some(scene) => loft_ui::testing::start(scene, cx),
                _ if host::flag("elsewhere") => client::elsewhere(),
                _ => client::start(host::text("relay")),
            };
            let push = handle.clone();
            let installed = host::flag("blurredTop");
            let about = Host {
                touch: host::flag("touch"),
                browser_paste: true,
                blurred_top: host::flag("blurredTop"),
                clipboard: host::flag("clipboard"),
                home_screen_first: host::flag("homeScreenFirst"),
                device_label: host::text("deviceLabel").unwrap_or_default(),
                version: host::text("version").unwrap_or_default(),
                sizes: installed.then(|| {
                    Rc::new(|| host::call("sizes", "").as_string().unwrap_or_default()) as Rc<_>
                }),
                notifications: notifications(&host::text("notifications").unwrap_or_default()),
                turn_on_notifications: Some(Rc::new(move |cx| turn_on(push.clone(), cx))),
                calls: host::flag("canCall").then(|| Rc::new(calls::act) as Rc<_>),
                scan: host::flag("canScan").then(|| {
                    Rc::new(|| {
                        host::call("scan", "");
                    }) as Rc<_>
                }),
                share: host::flag("canShare").then(|| {
                    Rc::new(|link: &str| {
                        host::call("share", link);
                    }) as Rc<_>
                }),
                files: Some(Rc::new(files::Browser)),
                ..Host::default()
            };
            loft_ui::open(
                handle.clone(),
                about,
                WindowOptions::default(),
                cx,
                move |loft, window, cx| {
                    #[cfg(feature = "demo")]
                    if let Some(scene) = &demo {
                        loft.update(cx, |loft, cx| {
                            loft_ui::testing::visit(loft, scene, window, cx)
                        });
                        let handle = handle.clone();
                        host::listen("state", move |_| {
                            host::call("setState", &format!("{:?}", handle.snapshot()));
                        });
                    }
                    // For browser tests on this computer.
                    if host::flag("tested") {
                        let handle = handle.clone();
                        host::listen("state", move |_| {
                            host::call("setState", &format!("{:?}", handle.snapshot()));
                        });
                    }
                    let (asked, app) = (loft.clone(), cx.to_async());
                    host::listen("askSafe", move |_| {
                        let safe = app.clone().update(|cx| asked.read(cx).may_restart(cx));
                        host::call("setSafe", if safe { "yes" } else { "no" });
                    });
                    let open = window.window_handle();
                    let (loft_back, app) = (loft.clone(), cx.to_async());
                    host::listen("back", move |_| {
                        let result = app.clone().update(|cx| {
                            open.update(cx, |_, window, cx| {
                                loft_back.update(cx, |loft, cx| loft.go_back(window, cx));
                            })
                        });
                        if let Err(error) = result {
                            log::error!("could not go back: {error:#}");
                        }
                    });
                    let (scanning, app) = (loft.clone(), cx.to_async());
                    host::listen("scanned", move |link| {
                        let result = app.clone().update(|cx| {
                            open.update(cx, |_, window, cx| {
                                scanning.update(cx, |loft, cx| loft.scanned(&link, window, cx));
                            })
                        });
                        if let Err(error) = result {
                            log::error!("could not use the code: {error:#}");
                        }
                    });
                    let chooser = loft.clone();
                    let app = cx.to_async();
                    host::listen("openLink", move |link| {
                        let result = app.clone().update(|cx| {
                            open.update(cx, |_, window, cx| {
                                loft.update(cx, |loft, cx| loft.open_link(&link, window, cx));
                            })
                        });
                        if let Err(error) = result {
                            log::error!("could not open the link: {error:#}");
                        }
                    });
                    let app = cx.to_async();
                    host::listen_value("fileChosen", move |file| {
                        let Some(file) = files::chosen(&file) else { return };
                        let result = app.clone().update(|cx| {
                            open.update(cx, |_, window, cx| {
                                chooser.update(cx, |loft, cx| loft.attach(vec![file], window, cx));
                            })
                        });
                        if let Err(error) = result {
                            log::error!("could not attach the file: {error:#}");
                        }
                    });
                    calls::connect(&handle, cx);
                    let wake = handle.clone();
                    host::listen("wake", move |_| wake.send(Command::Wake));
                    when_ready(handle, cx);
                    window.on_next_frame(|window, _| {
                        window.on_next_frame(|_, _| {
                            host::call("ready", "");
                        });
                    });
                },
            );
        });
    APP.set(Some(app));
}

fn notifications(state: &str) -> Notifications {
    match state {
        "off" => Notifications::Off,
        "on" => Notifications::On,
        "blocked" => Notifications::Blocked,
        _ => Notifications::None,
    }
}

fn turn_on(handle: Handle, cx: &mut gpui::App) {
    let subscribing = host::call("subscribe", "");
    set_notifications(Notifications::Asking, cx);
    host::wait(subscribing, cx, move |result, cx| {
        let state = match result {
            Err(why) => Notifications::Failed(why),
            Ok(result) => match host::push_command(&result) {
                Some(command) => {
                    handle.send(command);
                    Notifications::On
                }
                None => notifications(&result.as_string().unwrap_or_default()),
            },
        };
        set_notifications(state, cx);
    });
}

/// Things that make sense only for a device with a person on it.
fn when_ready(mut handle: Handle, cx: &gpui::App) {
    cx.spawn(async move |cx| {
        while handle.snapshot().stage != Stage::Ready {
            if handle.changed().await.is_none() {
                return;
            }
        }
        // Asks the browser to keep the storage, and renews a push subscription that got lost.
        let renewing = host::call("settle", "");
        cx.update(|cx| {
            host::wait(renewing, cx, move |result, _| {
                if let Some(command) = result.ok().as_ref().and_then(host::push_command) {
                    handle.send(command);
                }
            });
        });
    })
    .detach();
}
