//! Decoded pictures for the messages near the screen. Phones have little memory, so only the
//! newest ones stay, and only one is decoded at a time.

use std::{collections::HashMap, sync::Arc};

use gpui::{App, EntityId, Global, RenderImage, Task};
use loft_client::{ConversationId, File, FileState, Handle, MessageId, SendingId};

use crate::{
    Host,
    files::{is_image, may_decode, read},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Key {
    Chosen(SendingId),
    Preview(MessageId),
    Sharp(MessageId),
}

type Load = Box<dyn FnOnce(&mut App) -> Task<Option<Arc<RenderImage>>>>;

#[derive(Default)]
struct Pictures {
    /// `None`: it cannot be decoded.
    found: HashMap<Key, (Option<Arc<RenderImage>>, u64)>,
    wanted: Vec<(Key, EntityId, Load)>,
    busy: Option<Key>,
    clock: u64,
}

impl Global for Pictures {}

const KEPT: usize = 28;
const WAITING: usize = 12;
/// Sharp on a phone at the size of a message. The full one is only in the viewer.
const SIDE: u32 = 640;
/// Larger ones show their preview until the person opens them.
const MAX_SHARP: u64 = 15 * 1024 * 1024;

fn jpeg(bytes: Arc<[u8]>) -> Load {
    Box::new(move |cx| {
        let Some(files) = cx.global::<Host>().files.clone().filter(|_| may_decode(&bytes)) else {
            return Task::ready(None);
        };
        let held = files.hold("", "image/jpeg");
        held.add(bytes.to_vec());
        held.picture(SIDE, cx)
    })
}

/// The picture of a file that waits in the message box.
pub fn chosen(
    id: SendingId,
    jpeg_bytes: &Arc<[u8]>,
    view: EntityId,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    get(Key::Chosen(id), view, cx, || jpeg(jpeg_bytes.clone()))
}

/// The best picture for a message that is there already. It starts to load a better one.
pub fn of_message(
    handle: &Handle,
    conversation: ConversationId,
    message: MessageId,
    file: &File,
    view: EntityId,
    cx: &mut App,
) -> Option<Arc<RenderImage>> {
    let preview = &file.picture.as_ref()?.preview;
    let low = get(Key::Preview(message), view, cx, || jpeg(preview.clone()));
    let whole = file.state == FileState::Here && is_image(file) && file.size <= MAX_SHARP;
    let sharp = whole.then(|| {
        get(Key::Sharp(message), view, cx, || {
            let (handle, kind, size) = (handle.clone(), file.kind.clone(), file.size);
            Box::new(move |cx| {
                let Some(files) = cx.global::<Host>().files.clone() else {
                    return Task::ready(None);
                };
                let held = files.hold("", &kind);
                cx.spawn(async move |cx| {
                    let head = read(handle, conversation, message, size, &held).await?;
                    if !may_decode(&head) {
                        return None;
                    }
                    cx.update(|cx| held.picture(SIDE, cx)).await
                })
            })
        })
    });
    sharp.flatten().or(low)
}

fn get(
    key: Key,
    view: EntityId,
    cx: &mut App,
    load: impl FnOnce() -> Load,
) -> Option<Arc<RenderImage>> {
    cx.global::<Host>().files.as_ref()?;
    let pictures = cx.default_global::<Pictures>();
    pictures.clock += 1;
    let now = pictures.clock;
    if let Some((found, used)) = pictures.found.get_mut(&key) {
        *used = now;
        return found.clone();
    }
    if pictures.busy != Some(key) && !pictures.wanted.iter().any(|(k, ..)| *k == key) {
        // The newest request is on the screen, the oldest one was scrolled past.
        if pictures.wanted.len() == WAITING {
            drop(pictures.wanted.remove(0));
        }
        pictures.wanted.push((key, view, load()));
        next(cx);
    }
    None
}

fn next(cx: &mut App) {
    let pictures = cx.default_global::<Pictures>();
    if pictures.busy.is_some() {
        return;
    }
    let Some((key, view, load)) = pictures.wanted.pop() else { return };
    pictures.busy = Some(key);
    // Not now: a frame is being drawn.
    cx.spawn(async move |cx| {
        let found = cx.update(load).await;
        cx.update(|cx| {
            let pictures = cx.default_global::<Pictures>();
            pictures.busy = None;
            let now = pictures.clock;
            pictures.found.insert(key, (found, now));
            let old = (pictures.found.len() > KEPT)
                .then(|| pictures.found.iter().min_by_key(|(_, (_, used))| *used))
                .flatten()
                .map(|(key, _)| *key);
            if let Some((Some(old), _)) = old.and_then(|key| pictures.found.remove(&key)) {
                cx.drop_image(old, None);
            }
            cx.notify(view);
            next(cx);
        });
    })
    .detach();
}
