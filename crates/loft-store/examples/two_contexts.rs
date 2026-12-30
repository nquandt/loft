//! The page and the worker of `tests/web/run.mjs`: both use one store at the same time.

#[cfg(target_arch = "wasm32")]
mod exports {
    use loft_store::{Batch, Store};
    use wasm_bindgen::prelude::*;

    fn text(error: loft_store::Error) -> JsValue {
        format!("{error:?}").into()
    }

    /// Opens the store and commits `count` keys that start with `who`, one at a time.
    #[wasm_bindgen]
    pub async fn write(name: String, who: String, count: u32, size: u32) -> Result<bool, JsValue> {
        let store = Store::open(&name).await.map_err(text)?;
        for i in 0..count {
            let mut batch = Batch::new();
            batch.put(format!("{who} {i:04}"), vec![i as u8; size as usize]);
            store.commit(batch).await.map_err(text)?;
        }
        Ok(store.created())
    }

    /// Opens every value and gives the keys.
    #[wasm_bindgen]
    pub async fn read(name: String) -> Result<Vec<String>, JsValue> {
        let store = Store::open(&name).await.map_err(text)?;
        let rows = store.load(b"").await.map_err(text)?;
        Ok(rows.into_iter().map(|(key, _)| String::from_utf8_lossy(&key).into_owned()).collect())
    }
}

fn main() {}
