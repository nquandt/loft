use std::{
    ffi::OsString,
    fs, io,
    path::{Component, Path, PathBuf},
    process::{Command, Stdio},
    thread::sleep,
    time::{Duration, Instant},
};

use flate2::read::GzDecoder;
use semver::Version;
use tar::{Archive, EntryType};

use crate::{Error, Result};

/// Next to the program, so that a move stays on one disk and happens at once.
const WORK: &str = ".loft-update";

/// Where the running program is installed: a file, or the folder `loft.app` on a Mac.
#[derive(Debug, Clone)]
pub struct Install {
    root: PathBuf,
}

/// A checked new program that waits next to the old one.
#[derive(Debug)]
pub struct Ready {
    pub version: Version,
    root: PathBuf,
    new: PathBuf,
}

impl Install {
    /// `program` is the running file.
    pub fn of(program: &Path) -> Self {
        let bundle =
            program.ancestors().nth(3).filter(|p| p.extension().is_some_and(|e| e == "app"));
        Self { root: bundle.unwrap_or(program).to_path_buf() }
    }

    /// What to start after an update.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn work(&self) -> PathBuf {
        self.root.with_file_name(WORK)
    }

    /// Removes what an update left behind. Windows keeps a program that still ends.
    pub fn clean(&self) {
        fs::remove_dir_all(self.work()).ok();
    }

    pub(crate) fn prepare(&self, archive: &[u8], version: &Version) -> Result<Ready> {
        let refused = |error: io::Error| match error.kind() {
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
                Error::NotWritable
            }
            _ => error.into(),
        };
        self.clean();
        let folder = self.work().join("new");
        fs::create_dir_all(&folder).map_err(refused)?;
        let new = unpack(archive, &folder)?;
        // A bundle has a changeable name, but always the same insides.
        let program = if new.is_dir() { new.join("Contents/MacOS/loft") } else { new.clone() };
        starts(&program, version)?;
        Ok(Ready { version: version.clone(), root: self.root.clone(), new })
    }
}

impl Ready {
    /// Puts the new program in the place of the old one. The old one may still run.
    pub fn install(&self) -> Result<()> {
        let old = self.root.with_file_name(WORK).join("old");
        fs::rename(&self.root, &old)?;
        if let Err(error) = fs::rename(&self.new, &self.root) {
            fs::rename(&old, &self.root)?;
            return Err(error.into());
        }
        Ok(())
    }
}

/// Unpacks the one thing in the archive and returns its path.
fn unpack(archive: &[u8], folder: &Path) -> Result<PathBuf> {
    let mut top: Option<OsString> = None;
    let mut archive = Archive::new(GzDecoder::new(archive));
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        let plain = path.components().all(|part| matches!(part, Component::Normal(_)));
        let Some(first) = path.components().next().filter(|_| plain) else {
            return Err(Error::NotGenuine);
        };
        if top.get_or_insert_with(|| first.as_os_str().into()) != first.as_os_str()
            || !matches!(entry.header().entry_type(), EntryType::Regular | EntryType::Directory)
            || !entry.unpack_in(folder)?
        {
            return Err(Error::NotGenuine);
        }
    }
    top.map(|name| folder.join(name)).ok_or(Error::NotGenuine)
}

/// A program for another chip or a newer system must not replace one that works.
fn starts(program: &Path, version: &Version) -> Result<()> {
    let failed = |why: &str| Error::DoesNotStart(why.into());
    let start = Instant::now();
    let mut child = loop {
        let child = Command::new(program)
            .arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        match child {
            Ok(child) => break child,
            // On Linux a process that another thread starts holds our just written file open, until
            // it becomes its own program.
            Err(error)
                if error.kind() == io::ErrorKind::ExecutableFileBusy
                    && start.elapsed() < Duration::from_secs(5) =>
            {
                sleep(Duration::from_millis(20));
            }
            Err(error) => return Err(failed(&error.to_string())),
        }
    };
    while child.try_wait()?.is_none() {
        if start.elapsed() > Duration::from_secs(30) {
            child.kill().ok();
            child.wait().ok();
            return Err(failed("no answer"));
        }
        sleep(Duration::from_millis(30));
    }
    let said = String::from_utf8_lossy(&child.wait_with_output()?.stdout).trim().to_owned();
    if said == format!("loft {version}") { Ok(()) } else { Err(failed("it is another version")) }
}
