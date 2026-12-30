use loft_store::{MemoryDisk, Result, Store};

use crate::contract::{Device, contract};

impl Device for MemoryDisk {
    async fn new() -> Self {
        MemoryDisk::new()
    }
    async fn open(&self) -> Result<Store> {
        MemoryDisk::open(self)
    }
    async fn use_wrong_key(&self) {
        MemoryDisk::use_wrong_key(self);
    }
    async fn lose_key(&self) {
        MemoryDisk::lose_key(self);
    }
    async fn damage(&self, key: &[u8]) {
        MemoryDisk::damage(self, key);
    }
    async fn swap_values(&self, a: &[u8], b: &[u8]) {
        MemoryDisk::swap_values(self, a, b);
    }
}

#[cfg(not(target_arch = "wasm32"))]
contract!(MemoryDisk, tokio::test);
#[cfg(target_arch = "wasm32")]
contract!(MemoryDisk, wasm_bindgen_test::wasm_bindgen_test);
