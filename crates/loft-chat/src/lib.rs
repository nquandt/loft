//! A conversation: what people wrote, put together from opened entries. No I/O.

use std::collections::{BTreeMap, HashMap, HashSet};

use loft_data::{PersonId, Position, RecordHash};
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
    Deleted,
    /// Its key has not arrived.
    Locked,
    /// Written by a newer version of loft.
    Unknown,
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
                    message.content = Content::Deleted;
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
            Content::Deleted
        } else {
            content
        };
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
