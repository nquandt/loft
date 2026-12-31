//! New versions of the installed program. A build that is not a release never looks for any.

use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    thread,
    time::Duration,
};

use gpui::{App, AsyncApp, Entity, WeakEntity};
use loft_ui::{Loft, Update, UpdateAction, Updates, set_updates};
use loft_update::{Install, Ready, Release, Updater};
use tokio::sync::{mpsc, watch};

/// Set for a release, such as `0.1.0`.
const VERSION: Option<&str> = option_env!("LOFT_RELEASE");
/// Where releases are. Tests build a program with another place and key.
const PLACE: Option<&str> = option_env!("LOFT_RELEASE_PLACE");
const KEY: Option<&str> = option_env!("LOFT_RELEASE_KEY");
/// Its other half signs releases, see docs/releases.md.
const LOFT_KEY: &str = include_str!("../release-key.txt");

const FIRST_LOOK: Duration = Duration::from_secs(5);
const LOOK_AGAIN: Duration = Duration::from_secs(3 * 60 * 60);
const TRY_AGAIN: Duration = Duration::from_secs(20);

/// What a person reads as the version.
pub fn version() -> String {
    VERSION.or(option_env!("LOFT_VERSION")).unwrap_or("not released").into()
}

enum Order {
    Look,
    Get,
}

/// What the thread with the network says.
#[derive(Clone)]
enum News {
    Nothing,
    Is(Update),
    Ready(Arc<Ready>),
}

pub struct Updating {
    orders: mpsc::UnboundedSender<Order>,
    now: RefCell<Now>,
    install: Install,
    /// This file is there if loft updates by itself.
    choice: PathBuf,
    loft: RefCell<Option<WeakEntity<Loft>>>,
}

struct Now {
    updates: Updates,
    ready: Option<Arc<Ready>>,
    /// The person pressed the button.
    asked: bool,
}

/// `folder` holds what this person chose. `None` if this is not a release.
pub fn start(folder: &Path, cx: &mut App) -> Option<Rc<Updating>> {
    let key = data_encoding::HEXLOWER.decode(KEY.unwrap_or(LOFT_KEY).trim().as_bytes()).ok()?;
    let base = PLACE.unwrap_or("https://github.com/nquandt/loft/releases");
    let current = VERSION?.parse().ok()?;
    let updater = Updater::new(base, key.try_into().ok()?, current)
        .inspect_err(|error| log::error!("no updates: {error}"))
        .ok()?;
    let install = Install::of(&std::env::current_exe().ok()?);
    install.clean();
    let (orders, taken) = mpsc::unbounded_channel();
    let (say, mut news) = watch::channel(News::Nothing);
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().ok()?;
    let place = install.clone();
    thread::Builder::new()
        .name("updates".into())
        .spawn(move || runtime.block_on(work(updater, place, taken, say)))
        .ok()?;

    let choice = folder.join("update-by-itself");
    let updates = Updates { state: Update::Newest, by_itself: choice.exists() };
    let now = RefCell::new(Now { updates, ready: None, asked: false });
    let updating = Rc::new(Updating { orders, now, install, choice, loft: RefCell::default() });
    let this = updating.clone();
    cx.spawn(async move |cx| {
        while news.changed().await.is_ok() {
            let latest = news.borrow_and_update().clone();
            cx.update(|cx| this.hear(latest, cx));
        }
    })
    .detach();
    let this = updating.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        loop {
            cx.background_executor().timer(TRY_AGAIN).await;
            cx.update(|cx| this.quietly(cx));
        }
    })
    .detach();
    // A version that waits is there at the next start, however loft ends.
    let this = updating.clone();
    cx.on_app_quit(move |_| {
        this.put();
        async {}
    })
    .detach();
    Some(updating)
}

async fn work(
    updater: Updater,
    install: Install,
    mut orders: mpsc::UnboundedReceiver<Order>,
    say: watch::Sender<News>,
) {
    let tell = |update| say.send_replace(News::Is(update));
    let mut found: Option<Release> = None;
    let mut wait = FIRST_LOOK;
    loop {
        let (order, by_clock) = match tokio::time::timeout(wait, orders.recv()).await {
            Ok(Some(order)) => (order, false),
            Ok(None) => return,
            Err(_) => (Order::Look, true),
        };
        wait = LOOK_AGAIN;
        match (order, &found) {
            (Order::Get, Some(release)) => {
                tell(Update::Getting(0));
                let size =
                    release.archives.get(&loft_update::target()).map_or(1, |a| a.size.max(1));
                let progress = |bytes| {
                    tell(Update::Getting(bytes * 100 / size));
                };
                match updater.get(release, &install, progress).await {
                    Ok(ready) => {
                        say.send_replace(News::Ready(Arc::new(ready)));
                        // The rest is the interface's: another look would undo it.
                        while orders.recv().await.is_some() {}
                        return;
                    }
                    Err(error) => tell(Update::Failed(error.to_string())),
                };
            }
            _ => {
                if !by_clock {
                    tell(Update::Looking);
                }
                match updater.look().await {
                    Ok(release) => {
                        found = release;
                        tell(match &found {
                            Some(release) => Update::Found(release.version.to_string()),
                            None => Update::Newest,
                        });
                    }
                    // Nobody asked, so nobody needs to know that there is no network.
                    Err(error) if by_clock => log::info!("no look for updates: {error}"),
                    Err(error) => {
                        tell(Update::Failed(error.to_string()));
                    }
                }
            }
        }
    }
}

impl Updating {
    /// A restart asks this window if it would lose something.
    pub fn connect(&self, loft: &Entity<Loft>, cx: &mut App) {
        *self.loft.borrow_mut() = Some(loft.downgrade());
        self.show(cx);
    }

    pub fn act(&self, action: UpdateAction, cx: &mut App) {
        match action {
            UpdateAction::Look => {
                self.orders.send(Order::Look).ok();
            }
            UpdateAction::Install if self.now.borrow().ready.is_some() => self.restart(cx),
            UpdateAction::Install => {
                self.now.borrow_mut().asked = true;
                self.orders.send(Order::Get).ok();
            }
            UpdateAction::ByItself(on) => {
                let kept =
                    if on { fs::write(&self.choice, "") } else { fs::remove_file(&self.choice) };
                if let Err(error) = kept {
                    log::error!("could not keep the choice about updates: {error}");
                }
                self.now.borrow_mut().updates.by_itself = on;
                self.show(cx);
                self.quietly(cx);
            }
        }
    }

    fn hear(&self, news: News, cx: &mut App) {
        let mut restart = false;
        match news {
            News::Nothing => return,
            News::Is(update) => self.now.borrow_mut().updates.state = update,
            News::Ready(ready) => {
                let mut now = self.now.borrow_mut();
                now.updates.state = Update::Ready(ready.version.to_string());
                now.ready = Some(ready);
                restart = now.asked && self.loses_nothing(cx);
            }
        }
        self.show(cx);
        if restart {
            self.restart(cx);
        } else {
            self.quietly(cx);
        }
    }

    /// If the person wants that: gets a new version, and restarts when nobody looks.
    fn quietly(&self, cx: &mut App) {
        let (state, by_itself) = {
            let now = self.now.borrow();
            (now.updates.state.clone(), now.updates.by_itself)
        };
        if !by_itself {
            return;
        }
        match state {
            Update::Found(_) => {
                self.orders.send(Order::Get).ok();
            }
            Update::Ready(_) if cx.active_window().is_none() && self.loses_nothing(cx) => {
                self.restart(cx);
            }
            _ => {}
        }
    }

    fn loses_nothing(&self, cx: &App) -> bool {
        let loft = self.loft.borrow().as_ref().and_then(WeakEntity::upgrade);
        loft.is_none_or(|loft| loft.read(cx).may_restart(cx))
    }

    fn restart(&self, cx: &mut App) {
        if self.put() {
            cx.set_restart_path(self.install.root().to_path_buf());
            cx.restart();
        } else {
            self.show(cx);
        }
    }

    /// Exchanges the program, once.
    fn put(&self) -> bool {
        let Some(ready) = self.now.borrow_mut().ready.take() else { return false };
        match ready.install() {
            Ok(()) => true,
            Err(error) => {
                log::error!("could not put the new version in place: {error}");
                self.now.borrow_mut().updates.state = Update::Failed(error.to_string());
                false
            }
        }
    }

    fn show(&self, cx: &mut App) {
        set_updates(self.now.borrow().updates.clone(), cx);
    }
}
