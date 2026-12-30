use std::path::Path;
use std::time::Duration;

use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use rusqlite::{Connection, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior, params};

use super::key::{Key, KeySource};
use crate::{Batch, Error, Result, Rows, prefix_end};

const VERSION: i64 = 1;
const NONCE: usize = 24;
const CHECK: &[u8] = b"loft-store/1 check";
const VALUE: &[u8] = b"loft-store/1 value\0";
/// Long enough for a store that was just dropped to close its file.
const WAIT: Duration = Duration::from_secs(2);

pub(super) struct Database {
    sqlite: Connection,
    cipher: Cipher,
}

impl Database {
    pub(super) fn open(path: &Path, source: &KeySource) -> Result<(Self, bool)> {
        prepare_file(path).map_err(|e| Error::Io(e.to_string()))?;
        let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let mut sqlite = Connection::open_with_flags(path, flags)?;
        sqlite.busy_timeout(WAIT)?;
        sqlite.pragma_update(None, "locking_mode", "EXCLUSIVE")?;
        let mode: String =
            sqlite.pragma_update_and_check(None, "journal_mode", "WAL", |row| row.get(0))?;
        if mode != "wal" {
            return Err(Error::Io(format!("journal mode is {mode}")));
        }
        sqlite.pragma_update(None, "synchronous", "FULL")?;
        // On macOS a plain fsync leaves the data in the cache of the drive.
        sqlite.pragma_update(None, "fullfsync", true)?;
        sqlite.pragma_update(None, "checkpoint_fullfsync", true)?;

        // One transaction, so that a crash cannot leave data without a key check.
        let tx = sqlite.transaction_with_behavior(TransactionBehavior::Immediate)?;
        match tx.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))? {
            0 => {
                tx.execute_batch(
                    "CREATE TABLE meta (name TEXT PRIMARY KEY, value BLOB NOT NULL) STRICT;
                     CREATE TABLE kv (key BLOB PRIMARY KEY NOT NULL, value BLOB NOT NULL) STRICT;",
                )?;
                tx.pragma_update(None, "user_version", VERSION)?;
            }
            VERSION => {}
            _ => return Err(Error::NewerVersion),
        }
        let check: Option<Vec<u8>> = tx
            .query_row("SELECT value FROM meta WHERE name = 'check'", [], |row| row.get(0))
            .optional()?;
        let created = check.is_none();
        let cipher = match (source.read()?, check) {
            (Some(key), Some(check)) => {
                let cipher = Cipher::new(&key);
                cipher.open(CHECK, &check).ok_or(Error::WrongKey)?;
                cipher
            }
            (None, Some(_)) => return Err(Error::KeyLost),
            (key, None) => {
                if tx.query_row("SELECT EXISTS (SELECT 1 FROM kv)", [], |row| row.get(0))? {
                    return Err(Error::Corrupt("the key check is missing".into()));
                }
                let key = match key {
                    Some(key) => key,
                    None => source.create()?,
                };
                let cipher = Cipher::new(&key);
                let check = cipher.seal(CHECK, b"")?;
                tx.execute("INSERT INTO meta VALUES ('check', ?1)", [check])?;
                cipher
            }
        };
        tx.commit()?;
        Ok((Self { sqlite, cipher }, created))
    }

    pub(super) fn load(&self, prefix: &[u8]) -> Result<Rows> {
        let end = prefix_end(prefix);
        let mut query = self.sqlite.prepare(
            "SELECT key, value FROM kv WHERE key >= ?1 AND (?2 IS NULL OR key < ?2) ORDER BY key",
        )?;
        let mut found = query.query(params![prefix, end])?;
        let mut rows = Vec::new();
        while let Some(row) = found.next()? {
            let key: Vec<u8> = row.get(0)?;
            let value = self.open_value(&key, row.get_ref(1)?.as_blob().unwrap_or_default())?;
            rows.push((key, value));
        }
        Ok(rows)
    }

    pub(super) fn keys(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>> {
        let mut query = self.sqlite.prepare(
            "SELECT key FROM kv WHERE key >= ?1 AND (?2 IS NULL OR key < ?2) ORDER BY key",
        )?;
        let keys = query.query_map(params![prefix, prefix_end(prefix)], |row| row.get(0))?;
        Ok(keys.collect::<std::result::Result<_, _>>()?)
    }

    pub(super) fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let sealed: Option<Vec<u8>> = self
            .sqlite
            .prepare("SELECT value FROM kv WHERE key = ?1")?
            .query_row([key], |row| row.get(0))
            .optional()?;
        sealed.map(|sealed| self.open_value(key, &sealed)).transpose()
    }

    pub(super) fn commit(&mut self, batch: Batch) -> Result<()> {
        let tx = self.sqlite.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut put = tx.prepare("INSERT OR REPLACE INTO kv VALUES (?1, ?2)")?;
            let mut delete = tx.prepare("DELETE FROM kv WHERE key = ?1")?;
            for (key, value) in batch.changes {
                match value {
                    Some(value) => {
                        put.execute(params![key, self.cipher.seal(&value_data(&key), &value)?])?
                    }
                    None => delete.execute([key])?,
                };
            }
        }
        Ok(tx.commit()?)
    }

    fn open_value(&self, key: &[u8], sealed: &[u8]) -> Result<Vec<u8>> {
        self.cipher
            .open(&value_data(key), sealed)
            .ok_or_else(|| Error::Damaged { key: key.to_vec() })
    }
}

fn value_data(key: &[u8]) -> Vec<u8> {
    [VALUE, key].concat()
}

struct Cipher(XChaCha20Poly1305);

impl Cipher {
    fn new(key: &Key) -> Self {
        Self(XChaCha20Poly1305::new(key.bytes().into()))
    }

    fn seal(&self, aad: &[u8], msg: &[u8]) -> Result<Vec<u8>> {
        let mut nonce = [0; NONCE];
        getrandom::fill(&mut nonce).map_err(|e| Error::Io(e.to_string()))?;
        let text = self
            .0
            .encrypt(XNonce::from_slice(&nonce), Payload { msg, aad })
            .map_err(|_| Error::Io("the value is too large".into()))?;
        Ok([&nonce[..], &text].concat())
    }

    fn open(&self, aad: &[u8], sealed: &[u8]) -> Option<Vec<u8>> {
        let (nonce, msg) = sealed.split_at_checked(NONCE)?;
        self.0.decrypt(XNonce::from_slice(nonce), Payload { msg, aad }).ok()
    }
}

/// Makes the file before SQLite does, so that it is never readable by others. SQLite gives its
/// journal the same permission. On Windows the profile folder protects the file.
fn prepare_file(path: &Path) -> std::io::Result<()> {
    if let Some(folder) = path.parent().filter(|folder| !folder.as_os_str().is_empty()) {
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(folder)?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let file = options.mode(0o600).open(path)?;
        if file.metadata()?.permissions().mode() & 0o077 != 0 {
            file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
        }
    }
    #[cfg(not(unix))]
    options.open(path)?;
    Ok(())
}

impl From<rusqlite::Error> for Error {
    fn from(error: rusqlite::Error) -> Self {
        match error.sqlite_error_code() {
            Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => Self::InUse,
            Some(ErrorCode::DiskFull) => Self::Full,
            Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt) => {
                Self::Corrupt(error.to_string())
            }
            _ => Self::Io(error.to_string()),
        }
    }
}
