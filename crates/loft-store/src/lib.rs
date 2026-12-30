//! A durable key-value store with one API: SQLite on native, IndexedDB on the web.
//!
//! - [`Store::commit`] is atomic, and durable when it returns.
//! - Commits take effect in the order in which they were first polled.
//! - A dropped future does not undo a commit: it may or may not happen.
//! - Values are encrypted and bound to their key. **Keys are stored in clear.** Somebody who
//!   can write to the disk can still remove rows or bring back older values.

mod batch;
mod error;
#[cfg(any(test, feature = "testing"))]
mod memory;
#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(target_arch = "wasm32")]
mod web;

pub use batch::Batch;
pub use error::Error;
#[cfg(any(test, feature = "testing"))]
pub use memory::MemoryDisk;
#[cfg(not(target_arch = "wasm32"))]
pub use native::KeySource;
#[cfg(target_arch = "wasm32")]
pub use web::request_persistence;

#[cfg(not(target_arch = "wasm32"))]
use native::Disk;
#[cfg(target_arch = "wasm32")]
use web::Disk;

pub type Result<T> = std::result::Result<T, Error>;

/// Keys and values, in key order.
pub type Rows = Vec<(Vec<u8>, Vec<u8>)>;

pub struct Store {
    backend: Backend,
    created: bool,
}

enum Backend {
    Disk(Disk),
    #[cfg(any(test, feature = "testing"))]
    Memory(MemoryDisk),
}

impl Store {
    /// Opens or creates the file at `path`. One process at a time: [`Error::InUse`] otherwise,
    /// because two writers of one device would fork its log.
    ///
    /// Works on any executor. The disk and the key store are used on a thread of the store.
    #[cfg(not(target_arch = "wasm32"))]
    pub async fn open(path: impl Into<std::path::PathBuf>, key: KeySource) -> Result<Self> {
        let (disk, created) = Disk::open(path.into(), key).await?;
        Ok(Self { backend: Backend::Disk(disk), created })
    }

    /// Opens or creates the IndexedDB database `name`. Works in a window and in a worker, and
    /// both may have it open at the same time.
    #[cfg(target_arch = "wasm32")]
    pub async fn open(name: &str) -> Result<Self> {
        let (disk, created) = Disk::open(name).await?;
        Ok(Self { backend: Backend::Disk(disk), created })
    }

    /// True if this call to `open` started a new, empty store. If the app has run here before,
    /// its data was removed, for example by a browser that needed space.
    pub fn created(&self) -> bool {
        self.created
    }

    /// Every entry whose key starts with `prefix`, in key order. An empty prefix loads all.
    pub async fn load(&self, prefix: &[u8]) -> Result<Rows> {
        match &self.backend {
            Backend::Disk(disk) => disk.load(prefix).await,
            #[cfg(any(test, feature = "testing"))]
            Backend::Memory(disk) => disk.load(prefix),
        }
    }

    /// The keys that start with `prefix`, in key order, without reading their values.
    pub async fn keys(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>> {
        match &self.backend {
            Backend::Disk(disk) => disk.keys(prefix).await,
            #[cfg(any(test, feature = "testing"))]
            Backend::Memory(disk) => disk.keys(prefix),
        }
    }

    pub async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        match &self.backend {
            Backend::Disk(disk) => disk.get(key).await,
            #[cfg(any(test, feature = "testing"))]
            Backend::Memory(disk) => disk.get(key),
        }
    }

    /// Applies all of `batch` or nothing. When it returns `Ok`, the batch is on the disk.
    pub async fn commit(&self, batch: Batch) -> Result<()> {
        if batch.is_empty() {
            return Ok(());
        }
        match &self.backend {
            Backend::Disk(disk) => disk.commit(batch).await,
            #[cfg(any(test, feature = "testing"))]
            Backend::Memory(disk) => disk.commit(batch),
        }
    }
}

/// The first key after every key that starts with `prefix`; `None` if there is no such key.
fn prefix_end(prefix: &[u8]) -> Option<Vec<u8>> {
    let last = prefix.iter().rposition(|byte| *byte != 0xFF)?;
    let mut end = prefix[..=last].to_vec();
    end[last] += 1;
    Some(end)
}

#[cfg(test)]
mod tests {
    use super::prefix_end;

    #[test]
    fn prefix_end_skips_trailing_ff() {
        assert_eq!(prefix_end(b"a"), Some(b"b".to_vec()));
        assert_eq!(prefix_end(&[1, 0xFF, 0xFF]), Some(vec![2]));
        assert_eq!(prefix_end(&[0xFF, 0xFF]), None);
        assert_eq!(prefix_end(&[]), None);
    }
}
