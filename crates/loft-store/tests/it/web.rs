//! Runs in a window and in a service worker, see `tests/web/run.mjs`.

use std::cell::Cell;

use js_sys::{Array, Function, Promise, Reflect, Uint8Array};
use loft_store::{Batch, Error, Result, Store, request_persistence};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use wasm_bindgen_test::wasm_bindgen_test;

use crate::contract::{Device, contract};

struct Database(String);

impl Device for Database {
    async fn new() -> Self {
        thread_local!(static NEXT: Cell<u32> = const { Cell::new(0) });
        let name = format!("test-{}-{}", js_sys::Date::now(), NEXT.replace(NEXT.get() + 1));
        Self(name)
    }
    async fn open(&self) -> Result<Store> {
        Store::open(&self.0).await
    }
    async fn use_wrong_key(&self) {
        let key = "await crypto.subtle.generateKey({ name: 'AES-GCM', length: 256 }, false,
            ['encrypt', 'decrypt'])";
        self.change(&format!("const key = {key};"), "s('meta').put(key, 'key');").await;
    }
    async fn lose_key(&self) {
        self.change("", "s('meta').clear();").await;
    }
    async fn damage(&self, key: &[u8]) {
        let change = format!(
            "const k = new Uint8Array({key:?}), r = s('kv').get(k);
             r.onsuccess = () => {{ r.result[r.result.length - 1] ^= 1; s('kv').put(r.result, k); }};"
        );
        self.change("", &change).await;
    }
    async fn swap_values(&self, a: &[u8], b: &[u8]) {
        let change = format!(
            "const a = new Uint8Array({a:?}), b = new Uint8Array({b:?});
             const x = s('kv').get(a), y = s('kv').get(b);
             y.onsuccess = () => {{ s('kv').put(y.result, a); s('kv').put(x.result, b); }};"
        );
        self.change("", &change).await;
    }
}

contract!(Database, wasm_bindgen_test);

impl Database {
    /// Changes the database behind the back of the store.
    async fn change(&self, before: &str, change: &str) {
        let name = &self.0;
        run(&format!(
            "{before}
             const open = indexedDB.open('{name}');
             await new Promise((ok, no) => {{ open.onsuccess = ok; open.onerror = no; }});
             const t = open.result.transaction(['kv', 'meta'], 'readwrite');
             const s = (n) => t.objectStore(n);
             {change}
             await new Promise((ok, no) => {{ t.oncomplete = ok; t.onabort = no; }});
             open.result.close();"
        ))
        .await;
    }
}

async fn run(script: &str) -> JsValue {
    let start = Function::new_no_args(&format!("return (async () => {{ {script} }})()"));
    let promise: Promise = start.call0(&JsValue::NULL).unwrap().unchecked_into();
    JsFuture::from(promise).await.unwrap()
}

fn one(key: &str, value: &str) -> Batch {
    let mut batch = Batch::new();
    batch.put(key, value);
    batch
}

#[wasm_bindgen_test]
async fn many_first_openers_agree_on_one_key() {
    let database = Database::new().await;
    let (a, b, c) = tokio::join!(database.open(), database.open(), database.open());
    let stores = [a.unwrap(), b.unwrap(), c.unwrap()];
    assert_eq!(stores.iter().filter(|store| store.created()).count(), 1);
    for (store, key) in stores.iter().zip(["a", "b", "c"]) {
        store.commit(one(key, key)).await.unwrap();
    }
    for store in &stores {
        assert_eq!(store.load(b"").await.unwrap().len(), 3);
    }
}

#[wasm_bindgen_test]
async fn the_key_cannot_leave_the_browser_and_values_are_sealed() {
    let database = Database::new().await;
    database.open().await.unwrap().commit(one("room", "the secret text")).await.unwrap();
    let name = &database.0;
    let found: Array = run(&format!(
        "const open = indexedDB.open('{name}');
         await new Promise((ok) => {{ open.onsuccess = ok; }});
         const t = open.result.transaction(['kv', 'meta']);
         const key = t.objectStore('meta').get('key'), all = t.objectStore('kv').getAll();
         await new Promise((ok) => {{ t.oncomplete = ok; }});
         open.result.close();
         const out = await crypto.subtle.exportKey('raw', key.result).then(() => 'out', () => 'no');
         return [out, all.result[0]];"
    ))
    .await
    .unchecked_into();
    assert_eq!(found.get(0).as_string().as_deref(), Some("no"));
    let sealed = Uint8Array::new(&found.get(1)).to_vec();
    assert!(!sealed.windows(6).any(|part| part == b"secret"));
}

#[wasm_bindgen_test]
async fn commits_ask_for_strict_durability() {
    let database = Database::new().await;
    let store = database.open().await.unwrap();
    run("const p = IDBDatabase.prototype, begin = p.transaction;
         globalThis.seen = [];
         p.transaction = function (...a) {
             const t = begin.apply(this, a); seen.push(t.mode + ' ' + t.durability); return t;
         };
         globalThis.restore = () => { p.transaction = begin; };")
    .await;
    store.commit(one("a", "1")).await.unwrap();
    let seen = run("restore(); return seen.join()").await.as_string().unwrap();
    assert!(seen.contains("readwrite strict"), "{seen}");
}

#[wasm_bindgen_test]
async fn a_newer_version_or_a_removal_can_go_ahead() {
    let database = Database::new().await;
    let store = database.open().await.unwrap();
    store.commit(one("a", "1")).await.unwrap();
    let name = &database.0;
    // Fails if the open store blocks it.
    run(&format!(
        "const open = indexedDB.open('{name}', 2);
         await new Promise((ok, no) => {{ open.onsuccess = ok; open.onerror = open.onblocked = no; }});
         open.result.close();"
    ))
    .await;
    assert_eq!(store.get(b"a").await, Err(Error::Closed));
    assert_eq!(store.commit(one("a", "2")).await, Err(Error::Closed));
    assert_eq!(database.open().await.err(), Some(Error::NewerVersion));

    let database = Database::new().await;
    let store = database.open().await.unwrap();
    let name = &database.0;
    run(&format!(
        "const gone = indexedDB.deleteDatabase('{name}');
         await new Promise((ok, no) => {{ gone.onsuccess = ok; gone.onerror = gone.onblocked = no; }});"
    ))
    .await;
    assert_eq!(store.load(b"").await, Err(Error::Closed));
    assert!(database.open().await.unwrap().created());
}

/// An older version of the app that does not let go.
#[wasm_bindgen_test]
async fn a_blocked_open_is_reported_and_leaves_nothing_behind() {
    let database = Database::new().await;
    let name = &database.0;
    // Version 1 is the first, so the older holder is a removal that waits for a connection.
    run(&format!(
        "const open = indexedDB.open('{name}', 1);
         open.onupgradeneeded = () => {{ open.result.createObjectStore('kv'); open.result.createObjectStore('meta'); }};
         await new Promise((ok) => {{ open.onsuccess = ok; }});
         globalThis.holder = open.result;
         const begin = IDBFactory.prototype.open;
         IDBFactory.prototype.open = function (n) {{ return begin.call(this, n, 2); }};
         globalThis.restoreOpen = () => {{ IDBFactory.prototype.open = begin; }};"
    ))
    .await;
    let blocked = database.open().await.err();
    run("restoreOpen(); holder.close();").await;
    assert_eq!(blocked, Some(Error::Blocked));
    // The forgotten request opens now. It must close itself, or this removal would be blocked.
    run(&format!(
        "await new Promise((ok) => setTimeout(ok, 200));
         const gone = indexedDB.deleteDatabase('{name}');
         await new Promise((ok, no) => {{ gone.onsuccess = ok; gone.onerror = no; }});"
    ))
    .await;
    assert!(database.open().await.unwrap().created());
}

#[wasm_bindgen_test]
async fn a_full_quota_changes_nothing() {
    let database = Database::new().await;
    let store = database.open().await.unwrap();
    store.commit(one("a", "1")).await.unwrap();
    // The browser reports a full quota when the request or the transaction ends. This is the
    // second way; run.mjs also uses a real quota in Chromium.
    run("const p = IDBObjectStore.prototype, put = p.put;
         p.put = function () { throw new DOMException('no space', 'QuotaExceededError'); };
         globalThis.restorePut = () => { p.put = put; };")
    .await;
    let mut batch = Batch::new();
    batch.delete("a").put("b", "2");
    let full = store.commit(batch).await;
    run("restorePut();").await;
    assert_eq!(full, Err(Error::Full));
    assert_eq!(store.load(b"").await.unwrap().len(), 1);
    store.commit(one("b", "2")).await.unwrap();
}

#[wasm_bindgen_test]
async fn no_storage_is_a_clear_error() {
    run(
        "globalThis.realStorage = Object.getOwnPropertyDescriptor(globalThis, 'indexedDB');
         Object.defineProperty(globalThis, 'indexedDB', { value: undefined, configurable: true });",
    )
    .await;
    let missing = Store::open("none").await.err();
    run("if (realStorage) Object.defineProperty(globalThis, 'indexedDB', realStorage);
         else delete globalThis.indexedDB;")
    .await;
    assert!(matches!(missing, Some(Error::Unavailable(_))), "{missing:?}");
}

#[wasm_bindgen_test]
async fn persistence_has_an_answer() {
    // Headless browsers say no; only the shape can be tested here.
    request_persistence().await.unwrap();
    let _ = Reflect::get(&js_sys::global(), &"navigator".into());
}
