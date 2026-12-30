use std::fmt;
use std::path::PathBuf;

use zeroize::Zeroizing;

use crate::{Error, Result};

const LENGTH: usize = 32;

/// Where the key of a store lives. Each store needs its own.
#[derive(Debug, Clone)]
pub enum KeySource {
    /// macOS Keychain or Windows Credential Manager. There is no fallback on other systems.
    System { service: String, account: String },
    /// A file that only its owner can access, for a program that runs without a session.
    /// Whoever can read all files of this user can then read the store. Unix only.
    File(PathBuf),
}

pub(super) struct Key(Zeroizing<[u8; LENGTH]>);

impl Key {
    pub(super) fn bytes(&self) -> &[u8; LENGTH] {
        &self.0
    }

    fn random() -> Result<Self> {
        let mut key = Zeroizing::new([0; LENGTH]);
        getrandom::fill(&mut *key).map_err(|e| Error::Io(e.to_string()))?;
        Ok(Self(key))
    }

    fn from_slice(bytes: &[u8]) -> Result<Self> {
        let key = bytes.try_into().map_err(|_| Error::WrongKey)?;
        Ok(Self(Zeroizing::new(key)))
    }
}

impl fmt::Debug for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Key(..)")
    }
}

impl KeySource {
    /// `None` only if the key store works and has no such key.
    pub(super) fn read(&self) -> Result<Option<Key>> {
        match self {
            Self::System { service, account } => system::read(service, account),
            Self::File(path) => file::read(path),
        }
    }

    /// Call only after `read` gave `None`: it would replace a key.
    pub(super) fn create(&self) -> Result<Key> {
        let key = Key::random()?;
        match self {
            Self::System { service, account } => system::write(service, account, &key)?,
            Self::File(path) => file::write(path, &key)?,
        }
        // A key store that forgets would lose everything at the next start.
        match self.read()? {
            Some(stored) if stored.bytes() == key.bytes() => Ok(key),
            _ => Err(Error::KeyStore("it did not keep the new key".into())),
        }
    }
}

#[cfg(any(target_os = "macos", windows))]
mod system {
    use keyring::{Entry, Error as Failure};
    use zeroize::Zeroizing;

    use super::{Error, Key, Result};

    // The text of these errors never holds the secret; their `Debug` form can.
    fn failed(error: Failure) -> Error {
        Error::KeyStore(error.to_string())
    }

    pub(super) fn read(service: &str, account: &str) -> Result<Option<Key>> {
        match Entry::new(service, account).and_then(|entry| entry.get_secret()) {
            Ok(secret) => Key::from_slice(&Zeroizing::new(secret)).map(Some),
            Err(Failure::NoEntry) => Ok(None),
            Err(error) => Err(failed(error)),
        }
    }

    pub(super) fn write(service: &str, account: &str, key: &Key) -> Result<()> {
        Entry::new(service, account).and_then(|e| e.set_secret(key.bytes())).map_err(failed)
    }
}

#[cfg(not(any(target_os = "macos", windows)))]
mod system {
    use super::{Error, Key, Result};

    pub(super) fn read(_: &str, _: &str) -> Result<Option<Key>> {
        Err(Error::KeyStore("this system has no supported key store".into()))
    }

    pub(super) fn write(_: &str, _: &str, _: &Key) -> Result<()> {
        read("", "").map(|_| ())
    }
}

#[cfg(unix)]
mod file {
    use std::fs::{self, File, OpenOptions};
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    use zeroize::Zeroizing;

    use super::{Error, Key, LENGTH, Result};

    fn failed(error: std::io::Error) -> Error {
        Error::KeyStore(error.to_string())
    }

    pub(super) fn read(path: &Path) -> Result<Option<Key>> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(failed(error)),
        };
        if file.metadata().map_err(failed)?.permissions().mode() & 0o077 != 0 {
            return Err(Error::KeyFileExposed);
        }
        let mut bytes = Zeroizing::new(Vec::with_capacity(LENGTH + 1));
        file.take(LENGTH as u64 + 1).read_to_end(&mut bytes).map_err(failed)?;
        Key::from_slice(&bytes).map(Some)
    }

    /// Writes beside the path and renames, so that a crash cannot leave half a key.
    pub(super) fn write(path: &Path, key: &Key) -> Result<()> {
        let folder = match path.parent() {
            Some(folder) if !folder.as_os_str().is_empty() => folder,
            _ => Path::new("."),
        };
        let mut draft = path.as_os_str().to_owned();
        draft.push(".new");
        let steps = || {
            match fs::remove_file(&draft) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
                _ => {}
            }
            let mut file =
                OpenOptions::new().write(true).create_new(true).mode(0o600).open(&draft)?;
            file.write_all(key.bytes())?;
            file.sync_all()?;
            fs::rename(&draft, path)?;
            File::open(folder)?.sync_all()
        };
        steps().map_err(failed)
    }
}

#[cfg(not(unix))]
mod file {
    use std::path::Path;

    use super::{Error, Key, Result};

    // The standard library cannot check who may read a file here.
    pub(super) fn read(_: &Path) -> Result<Option<Key>> {
        Err(Error::KeyStore("a key file works on Unix only".into()))
    }

    pub(super) fn write(_: &Path, _: &Key) -> Result<()> {
        read(Path::new("")).map(|_| ())
    }
}
