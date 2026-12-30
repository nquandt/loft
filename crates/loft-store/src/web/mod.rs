//! IndexedDB. Each value is sealed by WebCrypto with a key that scripts can use but not read.
//! The key is made by the first `open` and lives in the same database.

mod event;

use std::cell::Cell;
use std::rc::Rc;

use event::Events;
use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use tokio::sync::{Mutex, mpsc, oneshot};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    AesGcmParams, AesKeyGenParams, Crypto, CryptoKey, DomException, Event, IdbDatabase, IdbFactory,
    IdbKeyRange, IdbObjectStore, IdbOpenDbRequest, IdbRequest, IdbTransaction,
    IdbVersionChangeEvent, StorageManager,
};

use crate::{Batch, Error, Result, Rows, prefix_end};

const VERSION: u32 = 1;
const VALUES: &str = "kv";
const META: &str = "meta";
const NONCE: usize = 12;
const CHECK: &[u8] = b"loft-store/1 check";
const VALUE: &[u8] = b"loft-store/1 value\0";
/// How many values WebCrypto works on at a time, so that memory stays bounded.
const GROUP: usize = 256;

pub(crate) struct Disk {
    connection: Connection,
    cipher: Cipher,
    /// Sealing takes a different time for each batch. This keeps commits in order.
    turn: Mutex<()>,
}

impl Disk {
    pub(crate) async fn open(name: &str) -> Result<(Self, bool)> {
        let crypto: Crypto = global("crypto")?;
        if crypto.subtle().is_undefined() {
            return Err(Error::Unavailable("WebCrypto needs a secure page".into()));
        }
        let connection = Connection::open(name).await?;
        let mut created = false;
        // A window and a worker can both be first. One of them adds the key; the other finds it.
        let key = loop {
            if let Some(key) = connection.read_key().await? {
                break key;
            }
            let key = new_key(&crypto).await?;
            if connection.add_key(&key).await? {
                created = true;
                break key;
            }
        };
        let cipher = Cipher { crypto, key: key.key };
        let check = cipher.open(CHECK, &key.check)?;
        if settled(&[check]).await?[0].is_none() {
            return Err(Error::WrongKey);
        }
        Ok((Self { connection, cipher, turn: Mutex::new(()) }, created))
    }

    pub(crate) async fn load(&self, prefix: &[u8]) -> Result<Rows> {
        let range = starts_with(prefix)?;
        let tx = self.connection.begin(&[VALUES], "readonly")?;
        let store = tx.store(VALUES)?;
        let keys = store.get_all_keys_with_key(&range).map_err(failed)?;
        let values = store.get_all_with_key(&range).map_err(failed)?;
        tx.done().await?;

        let keys: Array = result(&keys)?.unchecked_into();
        let values: Array = result(&values)?.unchecked_into();
        let mut rows = Vec::with_capacity(keys.length() as usize);
        let keys: Vec<Vec<u8>> = keys.iter().map(|key| Uint8Array::new(&key).to_vec()).collect();
        for (group, keys) in keys.chunks(GROUP).enumerate() {
            let mut work = Vec::with_capacity(keys.len());
            for (index, key) in keys.iter().enumerate() {
                let sealed = values.get((group * GROUP + index) as u32);
                work.push(self.cipher.open(&value_data(key), &sealed)?);
            }
            for (key, value) in keys.iter().zip(settled(&work).await?) {
                let value = value.ok_or_else(|| Error::Damaged { key: key.clone() })?;
                rows.push((key.clone(), value.to_vec()));
            }
        }
        Ok(rows)
    }

    pub(crate) async fn keys(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>> {
        let tx = self.connection.begin(&[VALUES], "readonly")?;
        let keys = tx.store(VALUES)?.get_all_keys_with_key(&starts_with(prefix)?.into());
        let keys = keys.map_err(failed)?;
        tx.done().await?;
        let keys: Array = result(&keys)?.unchecked_into();
        Ok(keys.iter().map(|key| Uint8Array::new(&key).to_vec()).collect())
    }

    pub(crate) async fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        let tx = self.connection.begin(&[VALUES], "readonly")?;
        let request = tx.store(VALUES)?.get(&bytes(key)).map_err(failed)?;
        tx.done().await?;
        let sealed = result(&request)?;
        if sealed.is_undefined() {
            return Ok(None);
        }
        let work = self.cipher.open(&value_data(key), &sealed)?;
        match settled(&[work]).await?.remove(0) {
            Some(value) => Ok(Some(value.to_vec())),
            None => Err(Error::Damaged { key: key.to_vec() }),
        }
    }

    pub(crate) async fn commit(&self, batch: Batch) -> Result<()> {
        let _turn = self.turn.lock().await;
        // Seal first: a transaction ends by itself while we wait for anything else.
        let mut changes = Vec::with_capacity(batch.changes.len());
        for group in batch.changes.chunks(GROUP) {
            let mut work = Vec::new();
            let mut nonces = Vec::new();
            for (key, value) in group {
                if let Some(value) = value {
                    let (nonce, promise) = self.cipher.seal(&value_data(key), value)?;
                    nonces.push(nonce);
                    work.push(promise);
                }
            }
            let mut sealed = nonces.iter().zip(settled(&work).await?);
            for (key, value) in group {
                let value = match value {
                    Some(_) => {
                        let (nonce, text) = sealed.next().ok_or(Error::Closed)?;
                        let text = text.ok_or_else(|| Error::Io("sealing failed".into()))?;
                        Some(joined(nonce, &text))
                    }
                    None => None,
                };
                changes.push((bytes(key), value));
            }
        }
        let tx = self.connection.begin(&[VALUES], "readwrite")?;
        let store = tx.store(VALUES)?;
        for (key, value) in &changes {
            let request = match value {
                Some(value) => store.put_with_key(value, key),
                None => store.delete(key),
            };
            if let Err(error) = request {
                tx.abort();
                return Err(failed(error));
            }
        }
        tx.done().await
    }
}

/// Asks the browser not to remove this site's data when space is short. `false` means that it
/// did not promise this. Only a window can ask; a worker learns the current state.
pub async fn request_persistence() -> Result<bool> {
    let navigator: JsValue = global("navigator")?;
    let storage = property(&navigator, "storage");
    if storage.is_undefined() {
        return Ok(false);
    }
    let can_ask = property(&storage, "persist").is_function();
    let storage: StorageManager = storage.unchecked_into();
    let answer = if can_ask { storage.persist() } else { storage.persisted() };
    let answer = JsFuture::from(answer.map_err(failed)?).await.map_err(failed)?;
    Ok(answer.is_truthy())
}

struct Connection {
    database: IdbDatabase,
    /// Set when the browser or a newer version of the app ended the connection.
    ended: Rc<Cell<bool>>,
    _events: Events,
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.database.close();
    }
}

struct StoredKey {
    key: CryptoKey,
    check: JsValue,
}

impl Connection {
    async fn open(name: &str) -> Result<Self> {
        let factory: IdbFactory = global("indexedDB")?;
        let request = factory.open_with_u32(name, VERSION).map_err(not_opened)?;
        let (reply, opened) = oneshot::channel();
        // An open request cannot be cancelled. This task owns it to the end, so that a
        // connection which nobody waits for any more is closed instead of blocking others.
        spawn_local(finish_open(request, reply));
        opened.await.map_err(|_| Error::Closed)?
    }

    fn new(database: IdbDatabase) -> Self {
        let ended = Rc::new(Cell::new(false));
        let (flag, connection) = (ended.clone(), database.clone());
        // `versionchange`: a newer version or a removal waits for us. `close`: we lost it.
        let events = Events::listen(&database, &["versionchange", "close"], move |_| {
            flag.set(true);
            connection.close();
        });
        Self { database, ended, _events: events }
    }

    fn begin(&self, stores: &[&str], mode: &str) -> Result<Transaction<'_>> {
        if self.ended.get() {
            return Err(Error::Closed);
        }
        let stores: Array = stores.iter().map(|name| JsValue::from_str(name)).collect();
        // web-sys has the options only behind an unstable flag. Without "strict", Chromium
        // reports success before the data is on the disk.
        let options = Object::new();
        Reflect::set(&options, &"durability".into(), &"strict".into()).map_err(failed)?;
        let begin: Function = property(&self.database, "transaction").unchecked_into();
        let transaction: IdbTransaction = begin
            .call3(&self.database, &stores, &mode.into(), &options)
            .map_err(failed)?
            .unchecked_into();
        let (send, end) = oneshot::channel();
        let mut send = Some(send);
        let events = Events::listen(&transaction, &["complete", "abort"], move |event| {
            if let Some(send) = send.take() {
                let _ = send.send(event.type_() == "complete");
            }
        });
        Ok(Transaction { transaction, end, connection: self, _events: events })
    }

    /// `None` if the database is new.
    async fn read_key(&self) -> Result<Option<StoredKey>> {
        let tx = self.begin(&[META, VALUES], "readonly")?;
        let meta = tx.store(META)?;
        let key = meta.get(&"key".into()).map_err(failed)?;
        let check = meta.get(&"check".into()).map_err(failed)?;
        let count = tx.store(VALUES)?.count().map_err(failed)?;
        tx.done().await?;
        let (key, check) = (result(&key)?, result(&check)?);
        match (key.is_undefined(), check.is_undefined()) {
            (false, false) => match key.dyn_into() {
                Ok(key) => Ok(Some(StoredKey { key, check })),
                Err(_) => Err(Error::KeyLost),
            },
            (true, true) if result(&count)?.as_f64() == Some(0.0) => Ok(None),
            (true, _) => Err(Error::KeyLost),
            (false, true) => Err(Error::Corrupt("the key check is missing".into())),
        }
    }

    /// False if another context added its key first.
    async fn add_key(&self, new: &StoredKey) -> Result<bool> {
        let tx = self.begin(&[META], "readwrite")?;
        let meta = tx.store(META)?;
        let key = meta.add_with_key(&new.key, &"key".into()).map_err(failed)?;
        meta.add_with_key(&new.check, &"check".into()).map_err(failed)?;
        match tx.done().await {
            Ok(()) => Ok(true),
            Err(error) => {
                let refused = key.error().ok().flatten();
                if refused.is_some_and(|e| e.name() == "ConstraintError") {
                    Ok(false)
                } else {
                    Err(error)
                }
            }
        }
    }
}

async fn finish_open(request: IdbOpenDbRequest, reply: oneshot::Sender<Result<Connection>>) {
    let mut reply = Some(reply);
    let mut answer = |result| drop(reply.take().map(|reply| reply.send(result)));
    let (send, mut events) = mpsc::unbounded_channel();
    let opening = request.clone();
    let names = ["upgradeneeded", "blocked", "success", "error"];
    let _events = Events::listen(&request, &names, move |event| {
        if event.type_() == "upgradeneeded" {
            create_stores(&opening, &event);
        } else {
            drop(send.send(event.type_()));
        }
    });
    while let Some(event) = events.recv().await {
        match event.as_str() {
            "blocked" => answer(Err(Error::Blocked)),
            "success" => {
                answer(result(&request).map(|db| Connection::new(db.unchecked_into())));
                return;
            }
            _ => {
                let error = request.error().ok().flatten();
                answer(Err(not_opened(error.map_or(JsValue::NULL, JsValue::from))));
                return;
            }
        }
    }
}

fn create_stores(request: &IdbOpenDbRequest, event: &Event) {
    let event: &IdbVersionChangeEvent = event.unchecked_ref();
    let database = request.result().map(|db| db.unchecked_into::<IdbDatabase>());
    let created = database.and_then(|db| {
        // Later versions add their steps here.
        if event.old_version() < 1.0 {
            db.create_object_store(VALUES)?;
            db.create_object_store(META)?;
        }
        Ok(())
    });
    // Without this, a half-made database would stay for good. `open` then reports the error.
    if created.is_err()
        && let Some(transaction) = request.transaction()
    {
        drop(transaction.abort());
    }
}

struct Transaction<'a> {
    transaction: IdbTransaction,
    end: oneshot::Receiver<bool>,
    connection: &'a Connection,
    _events: Events,
}

impl Transaction<'_> {
    fn store(&self, name: &str) -> Result<IdbObjectStore> {
        self.transaction.object_store(name).map_err(failed)
    }

    fn abort(self) {
        // It fails only if the transaction has ended already.
        drop(self.transaction.abort());
    }

    async fn done(self) -> Result<()> {
        if self.end.await.map_err(|_| Error::Closed)? {
            return Ok(());
        }
        match self.transaction.error() {
            _ if self.connection.ended.get() => Err(Error::Closed),
            Some(error) => Err(failed(error.into())),
            None => Err(Error::Closed),
        }
    }
}

struct Cipher {
    crypto: Crypto,
    key: CryptoKey,
}

impl Cipher {
    fn seal(&self, aad: &[u8], value: &[u8]) -> Result<([u8; NONCE], Promise)> {
        let mut nonce = [0; NONCE];
        self.crypto.get_random_values_with_u8_array(&mut nonce).map_err(failed)?;
        let how = parameters(&bytes(&nonce), aad);
        let subtle = self.crypto.subtle();
        let text = subtle.encrypt_with_object_and_u8_array(&how, &self.key, value);
        Ok((nonce, text.map_err(failed)?))
    }

    /// The promise fails with `OperationError` if the value or its key was changed.
    fn open(&self, aad: &[u8], sealed: &JsValue) -> Result<Promise> {
        let sealed = match sealed.dyn_ref::<Uint8Array>() {
            Some(sealed) if sealed.length() as usize >= NONCE => sealed,
            _ => {
                let error = DomException::new_with_message_and_name("too short", CHANGED);
                return Ok(Promise::reject(&error.map_err(failed)?.into()));
            }
        };
        let nonce = sealed.subarray(0, NONCE as u32);
        let text = sealed.subarray(NONCE as u32, sealed.length());
        let how = parameters(&nonce, aad);
        let subtle = self.crypto.subtle();
        subtle.decrypt_with_object_and_js_u8_array(&how, &self.key, &text).map_err(failed)
    }
}

const CHANGED: &str = "OperationError";

fn parameters(nonce: &Uint8Array, aad: &[u8]) -> AesGcmParams {
    let how = AesGcmParams::new_with_u8_array("AES-GCM", nonce);
    how.set_additional_data_u8_array(&bytes(aad));
    how
}

async fn new_key(crypto: &Crypto) -> Result<StoredKey> {
    let uses: Array = ["encrypt", "decrypt"].into_iter().map(JsValue::from).collect();
    let how = AesKeyGenParams::new("AES-GCM", 256);
    let key = crypto.subtle().generate_key_with_object(&how, false, &uses).map_err(failed)?;
    let key: CryptoKey = JsFuture::from(key).await.map_err(failed)?.unchecked_into();
    let cipher = Cipher { crypto: crypto.clone(), key: key.clone() };
    let (nonce, text) = cipher.seal(CHECK, b"")?;
    let text = settled(&[text]).await?.remove(0);
    let text = text.ok_or_else(|| Error::Io("sealing failed".into()))?;
    Ok(StoredKey { key, check: joined(&nonce, &text).into() })
}

/// Waits for all WebCrypto results. `None` is a value that did not open.
async fn settled(work: &[Promise]) -> Result<Vec<Option<Uint8Array>>> {
    let work: Array = work.iter().map(JsValue::from).collect();
    let results = JsFuture::from(Promise::all_settled(&work)).await.map_err(failed)?;
    let read = |entry: JsValue| {
        let value = property(&entry, "value");
        let reason = property(&entry, "reason");
        if !value.is_undefined() {
            Ok(Some(Uint8Array::new(&value)))
        } else if text(&reason, "name") == CHANGED {
            Ok(None)
        } else {
            Err(failed(reason))
        }
    };
    results.unchecked_into::<Array>().iter().map(read).collect()
}

fn starts_with(prefix: &[u8]) -> Result<IdbKeyRange> {
    let start = bytes(prefix);
    let range = match prefix_end(prefix) {
        Some(end) => {
            IdbKeyRange::bound_with_lower_open_and_upper_open(&start, &bytes(&end), false, true)
        }
        None => IdbKeyRange::lower_bound(&start),
    };
    range.map_err(failed)
}

fn value_data(key: &[u8]) -> Vec<u8> {
    [VALUE, key].concat()
}

fn joined(nonce: &[u8], text: &Uint8Array) -> Uint8Array {
    let all = Uint8Array::new_with_length(nonce.len() as u32 + text.length());
    all.set(&bytes(nonce), 0);
    all.set(text, nonce.len() as u32);
    all
}

fn bytes(slice: &[u8]) -> Uint8Array {
    Uint8Array::from(slice)
}

fn result(request: &IdbRequest) -> Result<JsValue> {
    request.result().map_err(failed)
}

/// The same name works in a window and in a worker, unlike the typed getters of web-sys.
fn global<T: JsCast>(name: &str) -> Result<T> {
    let value = Reflect::get(&js_sys::global(), &name.into()).map_err(not_opened)?;
    if value.is_undefined() || value.is_null() {
        return Err(Error::Unavailable(format!("this browser has no {name} here")));
    }
    Ok(value.unchecked_into())
}

fn property(object: &JsValue, name: &str) -> JsValue {
    Reflect::get(object, &name.into()).unwrap_or(JsValue::UNDEFINED)
}

fn text(error: &JsValue, name: &str) -> String {
    property(error, name).as_string().unwrap_or_default()
}

/// Errors while opening: here the browser refuses storage as a whole.
fn not_opened(error: JsValue) -> Error {
    match text(&error, "name").as_str() {
        "SecurityError" | "InvalidStateError" | "NotAllowedError" => {
            Error::Unavailable(text(&error, "message"))
        }
        _ => failed(error),
    }
}

fn failed(error: JsValue) -> Error {
    let (name, message) = (text(&error, "name"), text(&error, "message"));
    match name.as_str() {
        "QuotaExceededError" => Error::Full,
        // Chromium reports a full disk with a general name.
        _ if message.contains("full disk") => Error::Full,
        "VersionError" => Error::NewerVersion,
        "InvalidStateError" => Error::Closed,
        // WebKit on iOS stops its database process while the app is in the background.
        "UnknownError" if message.contains("onnection") && message.contains("lost") => {
            Error::Closed
        }
        // The key or the values cannot be stored or read back, as in some private windows.
        "DataCloneError" => Error::Unavailable(message),
        "NotFoundError" => Error::Corrupt(message),
        _ => Error::Io(format!("{name}: {message}")),
    }
}

#[cfg(test)]
mod tests {
    use wasm_bindgen_test::wasm_bindgen_test;

    use super::*;

    #[wasm_bindgen_test]
    fn browser_errors_have_a_clear_meaning() {
        let error = |name: &str, message: &str| -> JsValue {
            DomException::new_with_message_and_name(message, name).unwrap().into()
        };
        let lost = "Connection to Indexed Database server lost. Refresh the page to try again";
        assert_eq!(failed(error("QuotaExceededError", "")), Error::Full);
        assert_eq!(failed(error("UnknownError", lost)), Error::Closed);
        assert_eq!(failed(error("VersionError", "")), Error::NewerVersion);
        assert_eq!(not_opened(error("SecurityError", "no")), Error::Unavailable("no".into()));
        assert_eq!(not_opened(error("InvalidStateError", "")), Error::Unavailable("".into()));
    }
}
