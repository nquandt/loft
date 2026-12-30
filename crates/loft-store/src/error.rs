use std::fmt;

/// Nothing was changed when an operation returns one of these, with one exception: after
/// [`Error::Closed`] and [`Error::Io`] a commit may have happened. Batches can be repeated.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Error {
    /// The system key store or the key file cannot be used now, for example because it is
    /// locked or the person said no. Nothing is lost; try again.
    KeyStore(String),
    /// Others can read or change the key file. Its permission must be 0600.
    KeyFileExposed,
    /// There is data, but its key is gone. The data cannot be read any more.
    KeyLost,
    /// There is data, but it was written with another key.
    WrongKey,
    /// The value of this key was changed, or moved here from another key.
    Damaged {
        key: Vec<u8>,
    },
    /// The database itself cannot be understood.
    Corrupt(String),
    /// Native: another process has the store open.
    InUse,
    /// Web: another tab still holds an older version of the database. Close it, then try again.
    Blocked,
    /// The data was written by a newer version of the app.
    NewerVersion,
    /// The connection ended: the browser dropped it, the site data was removed, or a newer
    /// version of the app needs the database. Open the store again.
    Closed,
    /// The disk or the browser's quota is full.
    Full,
    /// There is no storage here, for example in some private windows.
    Unavailable(String),
    Io(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::KeyStore(why) => write!(f, "the key store cannot be used: {why}"),
            Self::KeyFileExposed => f.write_str("other users can access the key file"),
            Self::KeyLost => f.write_str("the key of the stored data is lost"),
            Self::WrongKey => f.write_str("the stored data belongs to another key"),
            Self::Damaged { key } => write!(f, "the value of {} is damaged", key.escape_ascii()),
            Self::Corrupt(why) => write!(f, "the database is damaged: {why}"),
            Self::InUse => f.write_str("another process is using the store"),
            Self::Blocked => f.write_str("another tab holds an older version of the store"),
            Self::NewerVersion => f.write_str("the data was written by a newer version"),
            Self::Closed => f.write_str("the store was closed; open it again"),
            Self::Full => f.write_str("there is no space left"),
            Self::Unavailable(why) => write!(f, "storage is not available: {why}"),
            Self::Io(why) => write!(f, "storage failed: {why}"),
        }
    }
}

impl std::error::Error for Error {}
