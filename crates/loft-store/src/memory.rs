use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use crate::{Backend, Batch, Error, Result, Rows, Store};

/// A pretend disk. Stores opened on clones of it see the same data, so a test can close a
/// store and open it again. It can also be damaged the way a real disk can.
#[derive(Clone, Default)]
pub struct MemoryDisk(Arc<Mutex<State>>);

#[derive(Default)]
struct State {
    used: bool,
    key: Key,
    rows: BTreeMap<Vec<u8>, Row>,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Key {
    #[default]
    Right,
    Wrong,
    Lost,
}

struct Row {
    /// Stands for the associated data of a real store. `None` is a changed value.
    sealed_for: Option<Vec<u8>>,
    value: Vec<u8>,
}

impl MemoryDisk {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(&self) -> Result<Store> {
        let mut state = self.state();
        match state.key {
            Key::Right => {}
            Key::Wrong => return Err(Error::WrongKey),
            Key::Lost => return Err(Error::KeyLost),
        }
        let created = !std::mem::replace(&mut state.used, true);
        Ok(Store { backend: Backend::Memory(self.clone()), created })
    }

    pub fn use_wrong_key(&self) {
        self.state().key = Key::Wrong;
    }

    pub fn lose_key(&self) {
        self.state().key = Key::Lost;
    }

    /// Changes the stored bytes of a value.
    pub fn damage(&self, key: &[u8]) {
        self.state().rows.get_mut(key).expect("a stored key").sealed_for = None;
    }

    pub fn swap_values(&self, a: &[u8], b: &[u8]) {
        let rows = &mut self.state().rows;
        let first = rows.remove(a).expect("a stored key");
        let second = rows.insert(b.to_vec(), first).expect("a stored key");
        rows.insert(a.to_vec(), second);
    }

    pub(crate) fn load(&self, prefix: &[u8]) -> Result<Rows> {
        let state = self.state();
        let rows = state.rows.range(prefix.to_vec()..).take_while(|(k, _)| k.starts_with(prefix));
        rows.map(|(key, row)| Ok((key.clone(), row.open(key)?))).collect()
    }

    pub(crate) fn keys(&self, prefix: &[u8]) -> Result<Vec<Vec<u8>>> {
        let state = self.state();
        let keys = state.rows.range(prefix.to_vec()..).map(|(key, _)| key);
        Ok(keys.take_while(|key| key.starts_with(prefix)).cloned().collect())
    }

    pub(crate) fn get(&self, key: &[u8]) -> Result<Option<Vec<u8>>> {
        self.state().rows.get(key).map(|row| row.open(key)).transpose()
    }

    pub(crate) fn commit(&self, batch: Batch) -> Result<()> {
        let rows = &mut self.state().rows;
        for (key, value) in batch.changes {
            match value {
                Some(value) => {
                    rows.insert(key.clone(), Row { sealed_for: Some(key), value });
                }
                None => {
                    rows.remove(&key);
                }
            }
        }
        Ok(())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Row {
    fn open(&self, key: &[u8]) -> Result<Vec<u8>> {
        if self.sealed_for.as_deref() == Some(key) {
            Ok(self.value.clone())
        } else {
            Err(Error::Damaged { key: key.to_vec() })
        }
    }
}
