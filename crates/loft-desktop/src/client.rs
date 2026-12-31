//! Runs the real client on a thread of its own.

use std::{
    io,
    path::PathBuf,
    sync::mpsc::{self, Receiver},
    thread,
    time::Duration,
};

use loft_client::{Config, Handle, Part, channel};
use loft_net::Relays;
use loft_store::{KeySource, Store};
use tokio::sync::oneshot;

const SITE: Option<&str> = option_env!("LOFT_SITE");

/// The client's thread.
pub struct Running {
    ended: Receiver<()>,
    stop: Option<oneshot::Sender<()>>,
}

impl Running {
    /// The client ends by itself when the windows are gone. The system can also quit the program
    /// with its windows open: then it gets a moment for its last commands, and must stop.
    pub fn end(&mut self) {
        let ended = |ms| self.ended.recv_timeout(Duration::from_millis(ms)).is_ok();
        if ended(300) {
            return;
        }
        drop(self.stop.take());
        if !ended(1700) {
            log::warn!("the client did not stop in time");
        }
    }
}

/// Also returns the folder of this person. `data` keeps everything in that folder, also the key: for tests, and for a second copy.
pub fn start(
    data: Option<PathBuf>,
    relay: Option<String>,
) -> io::Result<(Handle, Running, PathBuf)> {
    let config = Config { site: SITE.unwrap_or("https://loft.femur.dev").into(), calls: false };
    let relays = relay.map_or(Relays::Public, |url| Relays::Custom(vec![url]));
    let own = data.is_some();
    let folder = data.map_or_else(app_data, Ok)?;
    // Linux has no key store that is always there, so its key is a file that only its owner can read.
    let key = if own || cfg!(not(any(target_os = "macos", windows))) {
        KeySource::File(folder.join("key"))
    } else {
        KeySource::System { service: "loft".into(), account: "store".into() }
    };
    std::fs::create_dir_all(&folder)?;
    let (log, files) = (folder.join("loft.db"), folder.join("files.db"));
    let runtime = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let (handle, worker) = channel();
    let (send_end, ended) = mpsc::channel();
    let (stop, stopped) = oneshot::channel::<()>();
    thread::Builder::new().name("client".into()).spawn(move || {
        let open = |part| {
            let file = match part {
                Part::Log => &log,
                Part::Files => &files,
            };
            Store::open(file.clone(), key.clone())
        };
        let result = runtime.block_on(async {
            tokio::select! {
                result = loft_client::run(open, config, relays, worker) => result,
                _ = stopped => Ok(()),
            }
        });
        if let Err(why) = result {
            log::error!("the client stopped: {why}");
        }
        // Closes the store.
        drop(runtime);
        send_end.send(()).ok();
    })?;
    Ok((handle, Running { ended, stop: Some(stop) }, folder))
}

/// Where programs of this system keep data of one person on one computer.
fn app_data() -> io::Result<PathBuf> {
    let (variable, below) = if cfg!(windows) {
        ("LOCALAPPDATA", "loft")
    } else if cfg!(target_os = "macos") {
        ("HOME", "Library/Application Support/loft")
    } else {
        ("HOME", ".local/share/loft")
    };
    let base = std::env::var_os(variable)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{variable} is not set")))?;
    Ok(PathBuf::from(base).join(below))
}
