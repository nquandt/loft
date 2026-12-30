use std::collections::BTreeMap;

use loft_data::{Body, DeviceList, FileId, Header, ListedDevice, RoomId, SealKey, SignedEntry};
use loft_log::Have;
use loft_net::*;

use crate::kit::*;

fn entry(size: usize) -> SignedEntry {
    let key = device_key(1);
    let header = Header {
        room: RoomId([3; 32]),
        device: key.device(),
        seq: 0,
        previous: None,
        after: vec![],
        clock: 0,
        at_ms: 1,
        body: Body { kind: Body::SEALED, data: vec![200; size] },
    };
    header.sign(&key).unwrap().signed().clone()
}

fn one_of_each() -> Vec<Message> {
    let person = device_key(9);
    let list = DeviceList {
        person: person.person(),
        number: 1,
        recovery: SealKey([1; 32]),
        devices: vec![ListedDevice {
            device: device_key(1).device(),
            seal_key: SealKey([2; 32]),
            label: "phone".into(),
        }],
        removed: vec![],
    };
    let have = Have(BTreeMap::from([(device_key(1).device(), 7)]));
    let file = FileId([6; 32]);
    let (room, address) = (RoomId([3; 32]), MailboxAddress([4; 32]));
    vec![
        Message::Introduce { devices: list.sign(&person).unwrap() },
        Message::Have { rooms: vec![(room, have.clone())] },
        Message::Entries { room, entries: vec![entry(10), entry(20)] },
        Message::Receipts { room, stored: have },
        Message::MailboxAppend { address, blob: vec![1, 2] },
        Message::MailboxAppended { address, stored: true },
        Message::MailboxRead { address, from: 2 },
        Message::MailboxBlobs { address, from: 2, blobs: vec![vec![1], vec![]] },
        Message::Claim { secret: ClaimSecret([5; 32]) },
        Message::Claimed { accepted: false },
        Message::PushSubscription(None),
        Message::PushSubscription(Some(PushSubscription {
            endpoint: "https://push.example/secret-path".into(),
            p256dh: vec![4; 65],
            auth: vec![6; 16],
            vapid_private: vec![7; 32],
        })),
        Message::SharePeers { peers: vec![peer(1), peer(2)] },
        Message::ShareAttics { attics: vec![peer(1).connection_key] },
        Message::Call { call: [8; 16], signal: CallSignal::Ring },
        Message::Call { call: [8; 16], signal: CallSignal::Offer("v=0".into()) },
        Message::Call { call: [8; 16], signal: CallSignal::Answer("v=0".into()) },
        Message::Call { call: [8; 16], signal: CallSignal::Candidate("{}".into()) },
        Message::Call { call: [8; 16], signal: CallSignal::Mic(false) },
        Message::Call { call: [8; 16], signal: CallSignal::Picture("screen".into()) },
        Message::Call { call: [8; 16], signal: CallSignal::Ping(70_000) },
        Message::Call { call: [8; 16], signal: CallSignal::Pong(70_000) },
        Message::Call { call: [8; 16], signal: CallSignal::End("declined".into()) },
        Message::FileOffer { room, files: vec![(file, 5), (file, u64::MAX)] },
        Message::FileHave { room, files: vec![file] },
        Message::FileWant { room, file, chunk: 3 },
        Message::FileChunk { file, chunk: 3, data: vec![1, 2] },
        Message::FileMissing { room, file, why: Missing::NotHere },
        Message::FileMissing { room, file, why: Missing::TooLargeForRelay },
        Message::FileForget { room, files: vec![file] },
    ]
}

/// Debug hides some fields, so this compares the fields that matter one by one.
fn same(a: &Message, b: &Message) -> bool {
    match (a, b) {
        (Message::Claim { secret: a }, Message::Claim { secret: b }) => a.0 == b.0,
        (Message::PushSubscription(a), Message::PushSubscription(b)) => a == b,
        (Message::MailboxAppend { address: a, .. }, Message::MailboxAppend { address: b, .. }) => {
            a == b && format!("{a:?}") == format!("{b:?}")
        }
        _ => format!("{a:?}") == format!("{b:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn every_message_arrives_in_order_both_ways() {
    let [(_a, _ea, mut a), (_b, _eb, mut b)] = pair(1, 2).await;
    for message in one_of_each() {
        a.send(&message).await.unwrap();
        b.send(&message).await.unwrap();
    }
    for message in one_of_each() {
        for conn in [&mut a, &mut b] {
            let received = within(5, "message", conn.receive()).await.unwrap();
            assert!(same(&received, &message), "{received:?} is not {message:?}");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn two_devices_meet_at_a_relay_with_only_a_key() {
    let (_server, relays) = relay().await;
    let (a, mut events_a) = start(1, relays.clone(), Limits::default()).await;
    let (_b, mut events_b) = start(2, relays, Limits::default()).await;
    // The other endpoint may still be on its way to the relay, so not only one attempt.
    a.keep_connected([Address::from(connection_key(2).public())]);
    let a = connected(&mut events_a).await;
    let mut b = connected(&mut events_b).await;
    a.send(&blob(900_000)).await.unwrap();
    assert_eq!(blob_len(&within(10, "blob", b.receive()).await.unwrap()), 900_000);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_over_the_limit_is_refused_and_the_connection_stays() {
    let [(_a, _ea, a), (_b, _eb, mut b)] = pair(1, 2).await;
    assert_eq!(a.send(&blob(1024 * 1024)).await, Err(SendError::TooLarge));
    a.send(&blob(1024 * 1024 - 40)).await.unwrap();
    assert_eq!(blob_len(&b.receive().await.unwrap()), 1024 * 1024 - 40);
}

#[test]
fn entries_are_split_into_messages_that_fit() {
    let sizes = [250_000, 250_000, 250_000, 10, 10, 260_000, 200_000];
    let batches: Vec<_> = Message::entries(RoomId([3; 32]), sizes.map(entry))
        .map(|message| match message {
            Message::Entries { entries, .. } => entries.len(),
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(batches, [2, 4, 1]);
    assert_eq!(Message::entries(RoomId([3; 32]), []).count(), 0);
}

#[test]
fn debug_shows_no_secrets() {
    let messages = format!("{:?}", one_of_each());
    // The claim secret, the mailbox address, the push URL and the two push secrets.
    for secret in ["5, 5, 5", "4, 4, 4", "secret-path", "6, 6, 6", "7, 7, 7"] {
        assert!(!messages.contains(secret), "{secret}");
    }
    assert_eq!(format!("{:?}", connection_key(1)), "ConnectionSecret(hidden)");
}
