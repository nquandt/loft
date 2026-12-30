//! What every store must do. Each backend supplies a `Device` and gets one test for each case.

use loft_store::{Batch, Error, Result, Store};

/// Storage that outlives the stores opened on it. The harmful methods are called only while no
/// store is open.
pub trait Device {
    async fn new() -> Self;
    async fn open(&self) -> Result<Store>;
    async fn use_wrong_key(&self);
    async fn lose_key(&self);
    async fn damage(&self, key: &[u8]);
    async fn swap_values(&self, a: &[u8], b: &[u8]);
}

macro_rules! contract {
    ($device:ty, $($attribute:tt)+) => {
        $crate::contract::contract!(@ $device, [$($attribute)+],
            starts_empty, keeps_order, finds_prefixes, applies_batches_in_order,
            keeps_everything_after_reopening, keeps_large_values, keeps_many_small_values,
            commits_in_the_order_of_calls, refuses_a_wrong_key, reports_a_lost_key,
            detects_a_changed_value, detects_swapped_values);
    };
    (@ $device:ty, $attribute:tt, $($case:ident),+) => {
        $($crate::contract::contract!(# $device, $attribute, $case);)+
    };
    (# $device:ty, [$($attribute:tt)+], $case:ident) => {
        #[$($attribute)+]
        async fn $case() {
            $crate::contract::$case(<$device as $crate::contract::Device>::new().await).await;
        }
    };
}
pub(crate) use contract;

async fn put(store: &Store, rows: &[(&[u8], &[u8])]) {
    let mut batch = Batch::new();
    for (key, value) in rows {
        batch.put(*key, *value);
    }
    store.commit(batch).await.unwrap();
}

async fn keys(store: &Store, prefix: &[u8]) -> Vec<Vec<u8>> {
    let keys: Vec<_> = store.load(prefix).await.unwrap().into_iter().map(|(key, _)| key).collect();
    assert_eq!(store.keys(prefix).await.unwrap(), keys);
    keys
}

pub async fn starts_empty(device: impl Device) {
    let store = device.open().await.unwrap();
    assert!(store.created());
    assert_eq!(store.load(b"").await.unwrap(), []);
    assert_eq!(store.get(b"a").await.unwrap(), None);
    store.commit(Batch::new()).await.unwrap();
    drop(store);
    assert!(!device.open().await.unwrap().created());
}

pub async fn keeps_order(device: impl Device) {
    let store = device.open().await.unwrap();
    // Order is by unsigned byte, and a shorter key comes first.
    let sorted: [&[u8]; 7] = [b"", b"\0", b"\0\0", b"a", b"ab", b"\x7F", b"\x80"];
    for key in sorted.iter().rev() {
        put(&store, &[(key, b"value of ".as_slice()), (key, key)]).await;
    }
    let rows = store.load(b"").await.unwrap();
    assert_eq!(rows, sorted.map(|key| (key.to_vec(), key.to_vec())));
    assert_eq!(store.get(b"").await.unwrap(), Some(Vec::new()));
}

pub async fn finds_prefixes(device: impl Device) {
    let store = device.open().await.unwrap();
    let all: [&[u8]; 8] =
        [b"a", b"a\xFE", b"a\xFF", b"a\xFF\x01", b"a\xFF\xFF", b"b", b"\xFF", b"\xFF\xFFz"];
    put(&store, &all.map(|key| (key, b"".as_slice()))).await;
    assert_eq!(keys(&store, b"").await, all);
    assert_eq!(keys(&store, b"a").await, all[..5]);
    assert_eq!(keys(&store, b"a\xFF").await, all[2..5]);
    assert_eq!(keys(&store, b"a\xFF\xFF").await, all[4..5]);
    assert_eq!(keys(&store, b"\xFF").await, all[6..]);
    assert_eq!(keys(&store, b"\xFF\xFF").await, all[7..]);
    assert_eq!(keys(&store, b"\xFF\xFF\xFF").await, all[8..]);
    assert_eq!(keys(&store, b"c").await, all[8..]);
}

pub async fn applies_batches_in_order(device: impl Device) {
    let store = device.open().await.unwrap();
    put(&store, &[(b"old", b"1"), (b"kept", b"1")]).await;
    let mut batch = Batch::new();
    batch.put(b"twice", b"1").put(b"twice", b"2").delete(b"old").delete(b"never there");
    batch.put(b"gone", b"1").delete(b"gone").delete(b"back").put(b"back", b"1");
    store.commit(batch).await.unwrap();
    let rows = [("back", "1"), ("kept", "1"), ("twice", "2")];
    let rows = rows.map(|(key, value)| (key.into(), value.into()));
    assert_eq!(store.load(b"").await.unwrap(), rows);
}

pub async fn keeps_everything_after_reopening(device: impl Device) {
    for round in 0..3_u8 {
        let store = device.open().await.unwrap();
        assert_eq!(store.load(b"").await.unwrap().len(), usize::from(round));
        put(&store, &[(&[round], &[round; 9])]).await;
    }
    let store = device.open().await.unwrap();
    assert_eq!(store.get(&[1]).await.unwrap(), Some(vec![1; 9]));
}

pub async fn keeps_large_values(device: impl Device) {
    let large: Vec<u8> = (0..1 << 20).map(|i: u32| (i % 251) as u8).collect();
    let store = device.open().await.unwrap();
    put(&store, &[(b"a", &large), (b"b", b"small"), (b"c", &large)]).await;
    drop(store);
    let store = device.open().await.unwrap();
    assert!(store.get(b"c").await.unwrap().as_ref() == Some(&large));
    let rows = store.load(b"").await.unwrap();
    assert!(rows.len() == 3 && rows[0].1 == large && rows[1].1 == b"small");
}

pub async fn keeps_many_small_values(device: impl Device) {
    let store = device.open().await.unwrap();
    let mut batch = Batch::new();
    for i in 0..10_000_u32 {
        batch.put(i.to_be_bytes(), i.to_le_bytes());
    }
    store.commit(batch).await.unwrap();
    drop(store);
    let rows = device.open().await.unwrap().load(b"").await.unwrap();
    assert_eq!(rows.len(), 10_000);
    for (i, (key, value)) in (0_u32..).zip(rows) {
        assert_eq!((key, value), (i.to_be_bytes().into(), i.to_le_bytes().into()));
    }
}

/// The first batch takes much longer to seal than the second.
pub async fn commits_in_the_order_of_calls(device: impl Device) {
    let store = device.open().await.unwrap();
    let mut slow = Batch::new();
    slow.put(b"large", vec![1; 1 << 20]).put(b"last", b"first call");
    let mut quick = Batch::new();
    quick.put(b"last", b"second call");
    let (slow, quick) = tokio::join!(biased; store.commit(slow), store.commit(quick));
    slow.unwrap();
    quick.unwrap();
    assert_eq!(store.get(b"last").await.unwrap(), Some(b"second call".into()));
}

pub async fn refuses_a_wrong_key(device: impl Device) {
    put(&device.open().await.unwrap(), &[(b"a", b"1")]).await;
    device.use_wrong_key().await;
    assert_eq!(device.open().await.err(), Some(Error::WrongKey));
}

pub async fn reports_a_lost_key(device: impl Device) {
    put(&device.open().await.unwrap(), &[(b"a", b"1")]).await;
    device.lose_key().await;
    assert_eq!(device.open().await.err(), Some(Error::KeyLost));
    // The failed attempt must not have made a new key.
    assert_eq!(device.open().await.err(), Some(Error::KeyLost));
}

pub async fn detects_a_changed_value(device: impl Device) {
    put(&device.open().await.unwrap(), &[(b"a", b"1"), (b"b", b"2")]).await;
    device.damage(b"b").await;
    let store = device.open().await.unwrap();
    let damaged = Error::Damaged { key: b"b".into() };
    assert_eq!(store.get(b"b").await, Err(damaged.clone()));
    assert_eq!(store.load(b"").await, Err(damaged));
    assert_eq!(store.get(b"a").await, Ok(Some(b"1".into())));
}

pub async fn detects_swapped_values(device: impl Device) {
    put(&device.open().await.unwrap(), &[(b"a", b"1"), (b"b", b"2")]).await;
    device.swap_values(b"a", b"b").await;
    let store = device.open().await.unwrap();
    assert_eq!(store.get(b"a").await, Err(Error::Damaged { key: b"a".into() }));
    assert_eq!(store.get(b"b").await, Err(Error::Damaged { key: b"b".into() }));
}
