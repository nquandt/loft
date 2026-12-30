use loft_chat::Payload;
use loft_data::{Body, SignedEntry};
use loft_files::safe_name;
use loft_seal::Sealed;

use crate::rows::{self, PushRoom};

/// What the phone shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub title: String,
    pub text: String,
}

/// Opens a push. `get` reads one row of the store. If this returns `None`, the caller must still
/// show something, because browsers take the permission away from pages that show nothing.
///
/// The payload is a `SignedEntry`, exactly as in the log.
pub async fn read_push<F: Future<Output = Option<Vec<u8>>>>(
    payload: &[u8],
    get: impl FnOnce(Vec<u8>) -> F,
) -> Option<Notice> {
    let entry = rows::decode::<SignedEntry>(payload)?.open()?;
    let header = entry.header();
    let row = get(rows::key(rows::PUSH_ROOM, &header.room.0)).await?;
    let room: PushRoom = rows::decode(&row)?;
    if !room.others.contains(&header.device) {
        return None;
    }
    let text = (header.body.kind == Body::SEALED).then(|| {
        let sealed: Sealed = rows::decode(&header.body.data)?;
        let (_, key) = room.keys.iter().find(|(id, _)| *id == sealed.key)?;
        match Payload::from_bytes(&key.open(header.room, header.device, &sealed)?)? {
            Payload::Text(text) => Some(text),
            Payload::File(file) if file.kind.starts_with("image/") => Some("Photo".into()),
            Payload::File(file) => Some(format!("File: {}", safe_name(&file.name))),
            _ => None,
        }
    });
    Some(Notice { title: room.name, text: text.flatten().unwrap_or_else(|| "New activity".into()) })
}
