//! A conversation: what people wrote, put together from opened entries. No I/O.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use loft_data::{FileInfo, PersonId, Position, RecordHash};
use loft_rules::history_order;
use serde::{Deserialize, Serialize};

/// What is inside a sealed entry of a conversation. Add new kinds only at the end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Payload {
    Text(String),
    /// Deletes a message of the same person for everyone. Honest apps forget the text.
    Delete(RecordHash),
    /// The name that a person shows in this conversation.
    Name(String),
    /// One file. A text that goes with it is a message of its own.
    File(FileInfo),
}

pub const MAX_TEXT: usize = 32 * 1024;
const MAX_NAME: usize = 100;

impl Payload {
    pub fn to_bytes(&self) -> Option<Vec<u8>> {
        postcard::to_allocvec(self).ok()
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        postcard::from_bytes(bytes).ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Message {
    pub position: Position,
    pub author: PersonId,
    pub at_ms: u64,
    pub content: Content,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Content {
    Text(String),
    File(Arc<FileInfo>),
    Deleted,
    /// Its key has not arrived.
    Locked,
    /// Written by a newer version of loft.
    Unknown,
}

/// A file that a message brought or that went with it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileChange {
    Added { message: RecordHash, author: PersonId, at_ms: u64, file: Arc<FileInfo> },
    Removed { message: RecordHash, file: Arc<FileInfo> },
}

/// What the caller could make of a sealed entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Opened {
    Payload(Payload),
    Locked,
    Unknown,
}

#[derive(Debug, Default)]
pub struct Conversation {
    messages: BTreeMap<(u64, RecordHash), Message>,
    /// Finds the place of a message by its hash.
    clocks: HashMap<RecordHash, u64>,
    /// Who asked to delete what. A request can arrive before the message.
    deletions: HashSet<(PersonId, RecordHash)>,
    names: BTreeMap<PersonId, (Position, String)>,
    changes: Vec<FileChange>,
}

impl Conversation {
    /// Adds an entry, in any order. An entry that was `Locked` can be added again when it opens.
    pub fn add(&mut self, position: Position, author: PersonId, at_ms: u64, opened: Opened) {
        let content = match opened {
            Opened::Payload(Payload::Text(text)) => {
                if text.len() > MAX_TEXT {
                    Content::Unknown
                } else {
                    Content::Text(text)
                }
            }
            Opened::Payload(Payload::File(file)) => {
                if file.is_sound() {
                    Content::File(Arc::new(file))
                } else {
                    Content::Unknown
                }
            }
            Opened::Payload(Payload::Delete(target)) => {
                self.remove(position.hash);
                self.deletions.insert((author, target));
                let message = self
                    .clocks
                    .get(&target)
                    .and_then(|clock| self.messages.get_mut(&(*clock, target)));
                if let Some(message) = message
                    && message.author == author
                {
                    let old = std::mem::replace(&mut message.content, Content::Deleted);
                    if let Content::File(file) = old {
                        self.changes.push(FileChange::Removed { message: target, file });
                    }
                }
                return;
            }
            Opened::Payload(Payload::Name(name)) => {
                self.remove(position.hash);
                let newer = self
                    .names
                    .get(&author)
                    .is_none_or(|(old, _)| history_order(old, &position).is_lt());
                if newer && !name.trim().is_empty() && name.len() <= MAX_NAME {
                    self.names.insert(author, (position, name));
                }
                return;
            }
            Opened::Locked => Content::Locked,
            Opened::Unknown => Content::Unknown,
        };
        let content = if self.deletions.contains(&(author, position.hash)) {
            // Also a file that never showed may have left bytes behind.
            if let Content::File(file) = content {
                self.changes.push(FileChange::Removed { message: position.hash, file });
            }
            Content::Deleted
        } else {
            content
        };
        if let Content::File(file) = &content {
            let (message, file) = (position.hash, file.clone());
            self.changes.push(FileChange::Added { message, author, at_ms, file });
        }
        self.clocks.insert(position.hash, position.clock);
        self.messages
            .insert((position.clock, position.hash), Message { position, author, at_ms, content });
    }

    fn remove(&mut self, hash: RecordHash) {
        if let Some(clock) = self.clocks.remove(&hash) {
            self.messages.remove(&(clock, hash));
        }
    }

    /// Oldest first, in the same order on every device.
    pub fn messages(&self) -> impl DoubleEndedIterator<Item = &Message> {
        self.messages.values()
    }

    /// The files that came since the last call, and then those that went. Someone can send the
    /// file of another message again and delete that: whoever reads this in order knows the first
    /// message by then, and keeps its file.
    pub fn take_file_changes(&mut self) -> Vec<FileChange> {
        let mut changes = std::mem::take(&mut self.changes);
        changes.sort_by_key(|change| matches!(change, FileChange::Removed { .. }));
        changes
    }

    pub fn name(&self, person: PersonId) -> Option<&str> {
        self.names.get(&person).map(|(_, name)| name.as_str())
    }

    /// May `person` delete this message?
    pub fn can_delete(&self, person: PersonId, message: RecordHash) -> bool {
        self.clocks
            .get(&message)
            .and_then(|clock| self.messages.get(&(*clock, message)))
            .is_some_and(|m| m.author == person && m.content != Content::Deleted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIM: PersonId = PersonId([1; 32]);
    const SAM: PersonId = PersonId([2; 32]);

    fn at(clock: u64, hash: u8) -> Position {
        Position { clock, hash: RecordHash([hash; 32]) }
    }

    fn text(s: &str) -> Opened {
        Opened::Payload(Payload::Text(s.into()))
    }

    fn delete(hash: u8) -> Opened {
        Opened::Payload(Payload::Delete(RecordHash([hash; 32])))
    }

    fn shown(c: &Conversation) -> Vec<Content> {
        c.messages().map(|m| m.content.clone()).collect()
    }

    #[test]
    fn any_order_of_arrival_gives_the_same_conversation() {
        let all = [
            (at(0, 1), KIM, text("a")),
            (at(1, 9), SAM, text("c")),
            (at(1, 2), KIM, text("b")),
            (at(2, 4), KIM, delete(1)),
        ];
        let expected = [Content::Deleted, Content::Text("b".into()), Content::Text("c".into())];
        for turn in 0..all.len() {
            let mut c = Conversation::default();
            for i in 0..all.len() {
                let (position, author, opened) = all[(i + turn) % all.len()].clone();
                c.add(position, author, 0, opened);
            }
            assert_eq!(shown(&c), expected);
        }
    }

    #[test]
    fn nobody_deletes_what_another_person_wrote() {
        for first in [true, false] {
            let mut c = Conversation::default();
            if first {
                c.add(at(1, 2), SAM, 0, delete(1));
            }
            c.add(at(0, 1), KIM, 0, text("stays"));
            c.add(at(1, 2), SAM, 0, delete(1));
            assert_eq!(shown(&c), [Content::Text("stays".into())]);
            assert!(
                !c.can_delete(SAM, RecordHash([1; 32])) && c.can_delete(KIM, RecordHash([1; 32]))
            );
        }
    }

    #[test]
    fn a_deleted_file_is_reported_in_any_order() {
        let info = FileInfo {
            name: "a.txt".into(),
            kind: String::new(),
            size: 1,
            key: [3; 32],
            chunks: vec![[0; 32]].into(),
            picture: None,
        };
        let file = Arc::new(info.clone());
        let added = Opened::Payload(Payload::File(info.clone()));
        let removed = FileChange::Removed { message: RecordHash([1; 32]), file: file.clone() };
        let mut c = Conversation::default();
        c.add(at(0, 1), KIM, 7, added.clone());
        c.add(at(1, 2), SAM, 0, delete(1));
        assert_eq!(shown(&c), [Content::File(file.clone())], "only Kim may delete it");
        c.add(at(1, 3), KIM, 0, delete(1));
        let message = RecordHash([1; 32]);
        let first = FileChange::Added { message, author: KIM, at_ms: 7, file };
        assert_eq!(c.take_file_changes(), [first, removed.clone()]);
        assert_eq!(shown(&c), [Content::Deleted]);

        let mut c = Conversation::default();
        c.add(at(1, 3), KIM, 0, delete(1));
        c.add(at(0, 1), KIM, 7, added);
        assert_eq!((shown(&c), c.take_file_changes()), (vec![Content::Deleted], vec![removed]));

        // Kim deletes a copy of Sam's file before Sam's message is here.
        let mut other = Conversation::default();
        other.add(at(2, 3), KIM, 0, delete(1));
        other.add(at(1, 1), KIM, 7, Opened::Payload(Payload::File(info.clone())));
        other.add(at(0, 9), SAM, 7, Opened::Payload(Payload::File(info.clone())));
        let order: Vec<_> = other
            .take_file_changes()
            .iter()
            .map(|c| matches!(c, FileChange::Added { .. }))
            .collect();
        assert_eq!(order, [true, false]);

        let bad = FileInfo { size: u64::MAX, ..info };
        c.add(at(2, 5), KIM, 7, Opened::Payload(Payload::File(bad)));
        assert_eq!(shown(&c), [Content::Deleted, Content::Unknown]);
        assert_eq!(c.take_file_changes(), []);
    }

    #[test]
    fn a_locked_entry_becomes_what_it_really_is() {
        let mut c = Conversation::default();
        c.add(at(0, 1), KIM, 0, Opened::Locked);
        c.add(at(1, 2), KIM, 0, Opened::Locked);
        assert_eq!(shown(&c), [Content::Locked, Content::Locked]);
        c.add(at(0, 1), KIM, 0, text("now open"));
        c.add(at(1, 2), KIM, 0, Opened::Payload(Payload::Name("Kim".into())));
        assert_eq!(shown(&c), [Content::Text("now open".into())]);
        assert_eq!(c.name(KIM), Some("Kim"));
    }
}
