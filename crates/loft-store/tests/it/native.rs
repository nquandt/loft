use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use loft_store::{Batch, Error, KeySource, Result, Store};
use rusqlite::Connection;
use tempfile::TempDir;

use crate::contract::{Device, contract};

struct Folder(TempDir);

impl Folder {
    fn path(&self) -> PathBuf {
        self.0.path().join("data/store.db")
    }

    fn key(&self) -> PathBuf {
        self.0.path().join("key")
    }

    fn source(&self) -> KeySource {
        KeySource::File(self.key())
    }

    fn sqlite(&self) -> Connection {
        let sqlite = Connection::open(self.path()).unwrap();
        // The store may still be closing on its own thread.
        sqlite.busy_timeout(std::time::Duration::from_secs(2)).unwrap();
        sqlite
    }
}

impl Device for Folder {
    async fn new() -> Self {
        Self(tempfile::tempdir().unwrap())
    }
    async fn open(&self) -> Result<Store> {
        Store::open(self.path(), self.source()).await
    }
    async fn use_wrong_key(&self) {
        fs::write(self.key(), [7; 32]).unwrap();
    }
    async fn lose_key(&self) {
        fs::remove_file(self.key()).unwrap();
    }
    async fn damage(&self, key: &[u8]) {
        let sqlite = self.sqlite();
        let mut value: Vec<u8> = read(&sqlite, key);
        *value.last_mut().unwrap() ^= 1;
        write(&sqlite, key, &value);
    }
    async fn swap_values(&self, a: &[u8], b: &[u8]) {
        let sqlite = self.sqlite();
        let (first, second) = (read(&sqlite, a), read(&sqlite, b));
        write(&sqlite, a, &second);
        write(&sqlite, b, &first);
    }
}

fn read(sqlite: &Connection, key: &[u8]) -> Vec<u8> {
    sqlite.query_row("SELECT value FROM kv WHERE key = ?1", [key], |row| row.get(0)).unwrap()
}

fn write(sqlite: &Connection, key: &[u8], value: &[u8]) {
    let sql = "UPDATE kv SET value = ?2 WHERE key = ?1";
    assert_eq!(sqlite.execute(sql, (key, value)).unwrap(), 1);
}

contract!(Folder, tokio::test);

#[test]
fn futures_and_store_can_cross_threads() {
    fn both<T: Send + Sync>() {}
    fn send<T: Send>(_: &T) {}
    both::<Store>();
    send(&Store::open("x", KeySource::File("y".into())));
    fn uses(store: &Store) {
        send(&store.commit(Batch::new()));
        send(&store.load(b""));
    }
    let _ = uses;
}

#[tokio::test]
async fn a_second_opener_is_told_and_the_first_goes_on() {
    let folder = Folder::new().await;
    let store = folder.open().await.unwrap();
    assert_eq!(folder.open().await.err(), Some(Error::InUse));
    let mut batch = Batch::new();
    batch.put("a", "1");
    store.commit(batch).await.unwrap();
}

#[tokio::test]
async fn a_key_store_that_cannot_be_used_is_not_a_lost_key() {
    let folder = Folder::new().await;
    fs::create_dir(folder.key()).unwrap();
    fs::set_permissions(folder.key(), mode(0o700)).unwrap();
    assert!(matches!(folder.open().await.err(), Some(Error::KeyStore(_))));
    fs::remove_dir(folder.key()).unwrap();
    assert!(folder.open().await.unwrap().created());
}

#[tokio::test]
async fn other_files_and_newer_versions_are_refused_unchanged() {
    let folder = Folder::new().await;
    drop(folder.open().await.unwrap());
    let sqlite = folder.sqlite();
    sqlite.pragma_update(None, "user_version", 2).unwrap();
    drop(sqlite);
    assert_eq!(folder.open().await.err(), Some(Error::NewerVersion));

    let other = "not a database ".repeat(100);
    fs::write(folder.path(), &other).unwrap();
    assert!(matches!(folder.open().await.err(), Some(Error::Corrupt(_))));
    assert_eq!(fs::read_to_string(folder.path()).unwrap(), other);
}

#[tokio::test]
async fn nothing_is_stored_in_clear() {
    let folder = Folder::new().await;
    let store = folder.open().await.unwrap();
    let mut batch = Batch::new();
    batch.put("room", "the secret text");
    store.commit(batch).await.unwrap();
    for file in fs::read_dir(folder.path().parent().unwrap()).unwrap() {
        let bytes = fs::read(file.unwrap().path()).unwrap();
        assert!(!bytes.windows(15).any(|part| part == b"the secret text"));
    }
}

fn mode(mode: u32) -> fs::Permissions {
    std::os::unix::fs::PermissionsExt::from_mode(mode)
}

#[tokio::test]
async fn only_the_owner_can_read_the_files() {
    use std::os::unix::fs::PermissionsExt;
    let access = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let folder = Folder::new().await;
    let store = folder.open().await.unwrap();
    let mut batch = Batch::new();
    batch.put("a", "1");
    store.commit(batch).await.unwrap();
    let data = folder.path();
    assert_eq!(access(data.parent().unwrap()), 0o700);
    assert_eq!(access(&folder.key()), 0o600);
    let files: Vec<_> = fs::read_dir(data.parent().unwrap()).unwrap().collect();
    assert!(files.len() >= 2, "the journal is there too");
    for file in files {
        assert_eq!(access(&file.unwrap().path()), 0o600);
    }
    drop(store);

    // A copy or a restore may have opened the file to others.
    fs::set_permissions(&data, mode(0o644)).unwrap();
    drop(folder.open().await.unwrap());
    assert_eq!(access(&data), 0o600);

    fs::set_permissions(folder.key(), mode(0o640)).unwrap();
    assert_eq!(folder.open().await.err(), Some(Error::KeyFileExposed));
}

const WRITER: &str = "LOFT_STORE_TEST_WRITER";
const PARTS: u32 = 5;

/// Not a test of its own: `confirmed_commits_survive_a_kill` runs it as a process and kills it.
#[ignore = "started by another test"]
#[tokio::test]
async fn writer() {
    let Some(folder) = std::env::var_os(WRITER).map(PathBuf::from) else { return };
    let source = KeySource::File(folder.join("key"));
    let store = Store::open(folder.join("data/store.db"), source).await.unwrap();
    let first = store.load(b"").await.unwrap().len() as u32 / PARTS;
    for number in first..u32::MAX {
        let mut batch = Batch::new();
        for part in 0..PARTS {
            batch.put([number.to_be_bytes(), part.to_be_bytes()].concat(), vec![part as u8; 3000]);
        }
        store.commit(batch).await.unwrap();
        println!("\nconfirmed {number}");
    }
}

#[tokio::test]
async fn confirmed_commits_survive_a_kill() {
    let folder = Folder::new().await;
    let mut confirmed = 0;
    for round in 0..6 {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["native::writer", "--exact", "--ignored", "--nocapture"])
            .env(WRITER, folder.0.path())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut seen = 0;
        // After the kill, read what the child had confirmed before it died.
        for line in lines.map_while(|line| line.ok()) {
            if let Some(number) = line.strip_prefix("confirmed ") {
                confirmed = number.parse::<u32>().unwrap() + 1;
                seen += 1;
                if seen == 10 + round * 7 {
                    child.kill().unwrap();
                }
            }
        }
        assert!(!child.wait().unwrap().success());
        assert!(seen >= 10 + round * 7);

        let rows = folder.open().await.unwrap().load(b"").await.unwrap();
        let batches = rows.len() as u32 / PARTS;
        assert_eq!(rows.len() as u32 % PARTS, 0, "half a batch");
        assert!(batches >= confirmed, "{confirmed} confirmed, {batches} found");
        for (index, (key, value)) in (0_u32..).zip(rows) {
            let (number, part) = (index / PARTS, index % PARTS);
            assert_eq!(key, [number.to_be_bytes(), part.to_be_bytes()].concat());
            assert_eq!(value, vec![part as u8; 3000]);
        }
    }
}

/// Uses the real key store of this computer, which may ask the person. Run it by hand:
/// `cargo test -p loft-store -- --ignored system_key_store`
#[cfg(target_os = "macos")]
#[ignore = "uses the real key store"]
#[tokio::test]
async fn system_key_store_keeps_the_key() {
    let folder = Folder::new().await;
    let service = "loft-store-test".to_owned();
    let account = folder.0.path().display().to_string();
    let source = KeySource::System { service: service.clone(), account: account.clone() };
    let entry = keyring::Entry::new(&service, &account).unwrap();
    let results = async {
        let store = Store::open(folder.path(), source.clone()).await?;
        let mut batch = Batch::new();
        batch.put("a", "1");
        store.commit(batch).await?;
        drop(store);
        Store::open(folder.path(), source.clone()).await?.get(b"a").await
    }
    .await;
    let removed = entry.delete_credential();
    assert_eq!(results, Ok(Some(b"1".into())));
    removed.unwrap();
    assert_eq!(Store::open(folder.path(), source).await.err(), Some(Error::KeyLost));
}
