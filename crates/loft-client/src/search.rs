//! Finds messages by their text or file name. All of it happens in memory, on this device.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    ops::Range,
    sync::Arc,
};

use unicode_normalization::char::{decompose_compatible, is_combining_mark};

use crate::api::{Content, Conversation, ConversationId, Message};

/// The messages of all conversations, prepared once so that each further letter of a query is
/// quick. It holds a second copy of all texts, so drop it when nobody searches.
#[derive(Default)]
pub struct Search {
    chats: HashMap<ConversationId, Chat>,
    /// Newest first: when, where, and the place in the conversation.
    order: Vec<(u64, Found)>,
}

struct Chat {
    messages: Arc<Vec<Message>>,
    /// For each message what `fold` makes of it, or nothing.
    folded: Vec<Box<str>>,
}

/// A message that fits a query.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Found {
    pub conversation: ConversationId,
    /// Its place in `Conversation::messages`.
    pub at: usize,
}

/// What can be searched. Deleted and locked messages have nothing.
fn words_of(message: &Message) -> &str {
    match &message.content {
        Content::Text(text) => text,
        Content::File(file) => &file.name,
        Content::Deleted | Content::Locked | Content::Unknown => "",
    }
}

impl Search {
    /// Takes over what is new or gone. Call it before `find` when there is another snapshot.
    pub fn update<'a>(&mut self, all: impl IntoIterator<Item = &'a Arc<Conversation>>) {
        let mut changed = false;
        let mut known = HashSet::new();
        for conversation in all {
            known.insert(conversation.id);
            let new = &conversation.messages;
            if self.chats.get(&conversation.id).is_some_and(|c| Arc::ptr_eq(&c.messages, new)) {
                continue;
            }
            changed = true;
            let old = self.chats.remove(&conversation.id);
            let (before, mut folded) = old.map(|o| (o.messages, o.folded)).unwrap_or_default();
            // Most of the time there is only one more message at the end.
            let same = |(a, b): &(&Message, &Message)| words_of(a) == words_of(b);
            folded.truncate(before.iter().zip(new.iter()).take_while(same).count());
            folded.extend(new[folded.len()..].iter().map(|m| fold(words_of(m)).into()));
            self.chats.insert(conversation.id, Chat { messages: new.clone(), folded });
        }
        let before = self.chats.len();
        self.chats.retain(|id, _| known.contains(id));
        if changed || self.chats.len() != before {
            self.order.clear();
            for (id, chat) in &self.chats {
                let found = |at| Found { conversation: *id, at };
                self.order
                    .extend(chat.messages.iter().enumerate().map(|(at, m)| (m.at_ms, found(at))));
            }
            self.order.sort_unstable_by_key(|(at_ms, f)| Reverse((*at_ms, f.at, f.conversation.0)));
        }
    }

    /// The messages that contain every word of the query, the newest first. `only` limits it to one
    /// conversation. An empty query finds nothing.
    pub fn find(&self, query: &str, only: Option<ConversationId>) -> Vec<Found> {
        let query = fold(query);
        let words: Vec<_> = query.split_whitespace().collect();
        if words.is_empty() {
            return Vec::new();
        }
        let fits = |found: &Found| {
            only.is_none_or(|only| only == found.conversation)
                && self
                    .chats
                    .get(&found.conversation)
                    .and_then(|chat| chat.folded.get(found.at))
                    .is_some_and(|text| words.iter().all(|word| text.contains(word)))
        };
        self.order.iter().map(|(_, found)| *found).filter(fits).collect()
    }

    pub fn message(&self, found: Found) -> Option<&Message> {
        self.chats.get(&found.conversation)?.messages.get(found.at)
    }
}

/// Where the words of a query stand in a text. The ranges can overlap.
pub fn matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let mut folded = String::new();
    // For each byte of `folded` the letter that it came from.
    let mut from = Vec::new();
    for (start, letter) in text.char_indices() {
        fold_letter(letter, &mut |c| {
            folded.push(c);
            from.resize(folded.len(), start..start + letter.len_utf8());
        });
    }
    let mut found = Vec::new();
    for word in fold(query).split_whitespace() {
        for (at, _) in folded.match_indices(word) {
            let end = from[at + word.len() - 1].end;
            // Signs above and below a letter belong to it.
            let signs = text[end..].chars().take_while(|c| is_combining_mark(*c));
            found.push(from[at].start..end + signs.map(char::len_utf8).sum::<usize>());
        }
    }
    found.sort_unstable_by_key(|range| (range.start, range.end));
    found
}

/// The same for everything that people would call the same word: "É", "é" and "e", "’" and "'",
/// "ß" and "ss".
fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    let mut out = String::with_capacity(text.len());
    text.chars().for_each(|c| fold_letter(c, &mut |c| out.push(c)));
    out
}

fn fold_letter(letter: char, out: &mut impl FnMut(char)) {
    if letter.is_ascii() {
        return out(letter.to_ascii_lowercase());
    }
    decompose_compatible(letter, |part| {
        for c in part.to_lowercase() {
            match c {
                // Accents, the points of Hebrew and Arabic, and signs that nobody sees. The signs of
                // other scripts change the word, so they stay.
                '\u{300}'..='\u{36f}'
                | '\u{591}'..='\u{5c7}'
                | '\u{610}'..='\u{61a}'
                | '\u{640}'
                | '\u{64b}'..='\u{65f}'
                | '\u{670}'
                | '\u{6d6}'..='\u{6dc}'
                | '\u{ad}'
                | '\u{200b}'..='\u{200f}'
                | '\u{fe0f}' => {}
                'ß' => ['s', 's'].into_iter().for_each(&mut *out),
                'æ' => ['a', 'e'].into_iter().for_each(&mut *out),
                'œ' => ['o', 'e'].into_iter().for_each(&mut *out),
                'ø' => out('o'),
                'ł' => out('l'),
                'đ' => out('d'),
                'ı' => out('i'),
                'ς' => out('σ'),
                'ى' | 'ی' => out('ي'),
                'ک' => out('ك'),
                '‘' | '’' | 'ʼ' => out('\''),
                '“' | '”' | '„' => out('"'),
                '‐'..='―' => out('-'),
                c => out(c),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::{File, FileState, MessageId};

    fn message(n: u32, at_ms: u64, content: Content) -> Message {
        let mut id = [0; 32];
        id[..4].copy_from_slice(&n.to_le_bytes());
        let (author, mine) = ("Kim".into(), false);
        Message { id: MessageId(id), author, mine, at_ms, content, delivery: None }
    }

    fn text(n: u32, at_ms: u64, text: &str) -> Message {
        message(n, at_ms, Content::Text(text.into()))
    }

    fn chat(id: u8, messages: Vec<Message>) -> Arc<Conversation> {
        Arc::new(Conversation {
            id: ConversationId([id; 32]),
            name: "Kim".into(),
            notes: false,
            unread: 0,
            here: false,
            route: None,
            messages: Arc::new(messages),
            pinned: Vec::new(),
            sending: Vec::new(),
        })
    }

    /// Conversation and place of all that is found.
    fn find(search: &Search, query: &str, only: Option<u8>) -> Vec<(u8, usize)> {
        let found = search.find(query, only.map(|id| ConversationId([id; 32])));
        found.iter().map(|f| (f.conversation.0[0], f.at)).collect()
    }

    fn has(content: &str, query: &str) -> bool {
        let mut search = Search::default();
        search.update(&[chat(1, vec![text(1, 1, content)])]);
        !search.find(query, None).is_empty()
    }

    #[test]
    fn finds_all_words_in_all_conversations_newest_first() {
        let file = File {
            name: "Cabin map.PDF".into(),
            kind: String::new(),
            size: 1,
            picture: None,
            state: FileState::Offered,
            out: None,
        };
        let all = [
            chat(1, vec![text(1, 10, "The cabin is cold"), text(2, 30, "Cold, that CABIN!")]),
            chat(2, vec![message(3, 20, Content::File(file.into())), text(4, 40, "nothing")]),
        ];
        let mut search = Search::default();
        search.update(&all);
        assert_eq!(find(&search, "cabin", None), [(1, 1), (2, 0), (1, 0)]);
        assert_eq!(find(&search, " cold  cab", None), [(1, 1), (1, 0)]);
        assert_eq!(find(&search, "cabin", Some(2)), [(2, 0)]);
        assert_eq!(find(&search, "pdf", None), [(2, 0)]);
        assert_eq!(find(&search, "warm cabin", None), []);
        assert_eq!(find(&search, "  ", None), []);
        let found = search.find("pdf", None)[0];
        assert_eq!(search.message(found).map(|m| m.at_ms), Some(20));
    }

    #[test]
    fn forms_of_one_word_are_equal() {
        for (content, query) in [
            ("Crème brûlée", "creme BRULEE"),
            ("creme", "crème"),
            // Written as two characters each.
            ("Cafe\u{301}", "café"),
            ("Große Straße", "STRASSE"),
            ("STRASSE", "straße"),
            ("don’t", "don't"),
            ("İstanbul ısı", "istanbul isi"),
            ("Smørrebrød æble", "smorrebrod aeble"),
            ("ΟΔΟΣ", "οδός"),
            ("Ёлка", "елка"),
            ("مَرْحَبًا", "مرحبا"),
            ("أين إبراهيم", "اين ابراهيم"),
            ("שָׁלוֹם", "שלום"),
            ("東京で写真", "写真"),
            ("ＡＢＣ カメラ", "abc ｶﾒﾗ"),
            ("ガギグ", "ガ"),
            ("서울에서 만나", "서울"),
            ("👍🏽 done", "👍"),
        ] {
            assert!(has(content, query), "{query} in {content}");
        }
        for (content, query) in [("かき", "がき"), ("कम", "कुम"), ("ไก", "ไก่")]
        {
            assert!(!has(content, query), "{query} not in {content}");
        }
    }

    #[test]
    fn what_is_deleted_or_locked_is_never_found() {
        let mut search = Search::default();
        let contents = [Content::Deleted, Content::Locked, Content::Unknown];
        let messages = contents.into_iter().map(|c| message(1, 1, c)).collect();
        search.update(&[chat(1, messages)]);
        for query in ["deleted", "locked", "newer version", "e", "message"] {
            assert_eq!(find(&search, query, None), []);
        }
    }

    #[test]
    fn an_update_takes_over_every_change() {
        let mut search = Search::default();
        let first = vec![text(1, 1, "one"), text(2, 2, "two"), text(3, 3, "three")];
        search.update(&[chat(1, first.clone()), chat(2, vec![text(9, 9, "one")])]);
        assert_eq!(find(&search, "one", None), [(2, 0), (1, 0)]);

        // One deleted, one put in between, one more, and the other conversation is gone.
        let mut second = first;
        second[1].content = Content::Deleted;
        second.insert(1, text(4, 2, "between"));
        second.push(text(5, 5, "two again"));
        let second = [chat(1, second)];
        search.update(&second);
        assert_eq!(find(&search, "two", None), [(1, 4)]);
        assert_eq!(find(&search, "between", None), [(1, 1)]);
        assert_eq!(find(&search, "three", None), [(1, 3)]);
        assert_eq!(find(&search, "one", None), [(1, 0)]);
        search.update(&second);
        assert_eq!(find(&search, "three", None), [(1, 3)]);
    }

    #[test]
    fn says_where_the_words_stand() {
        let at = |text: &'static str, query: &str| {
            matches(text, query).into_iter().map(|range| &text[range]).collect::<Vec<_>>()
        };
        assert_eq!(at("The CABLE on the table", "able the"), ["The", "ABLE", "the", "able"]);
        assert_eq!(at("Cafe\u{301} in Zürich", "cafe zuri"), ["Cafe\u{301}", "Züri"]);
        assert_eq!(at("Straße", "ss"), ["ß"]);
        assert_eq!(at("東京で写真", "写真"), ["写真"]);
        assert!(at("x", "").is_empty() && at("", "x").is_empty());
    }

    /// Not a test of right or wrong: `cargo test --release -p loft-client -- --ignored --nocapture`.
    #[test]
    #[ignore = "it measures"]
    fn speed_with_50_000_messages() {
        const WORDS: [&str; 16] = [
            "the", "Cable", "on", "Thursday", "crème", "brûlée", "bring", "rope", "мост", "写真",
            "tonight", "map", "and", "Straße", "don’t", "tower",
        ];
        let line = |n: usize| {
            let words = (0..5 + n % 25).map(|i| WORDS[(n * 7 + i * (n % 11 + 3)) % 16]);
            words.collect::<Vec<_>>().join(" ") + &format!(" {n}")
        };
        let messages: Vec<_> = (0..50_000).map(|n| text(n as u32, n as u64, &line(n))).collect();
        let bytes: usize = messages.iter().map(|m| words_of(m).len()).sum();
        let mut all: Vec<_> =
            messages.chunks(10_000).zip(1..).map(|(part, id)| chat(id, part.to_vec())).collect();
        let mut search = Search::default();
        let time = |what: &str, run: &mut dyn FnMut() -> usize| {
            let start = std::time::Instant::now();
            let found = run();
            println!("{what}: {:?}, {found} found", start.elapsed());
        };
        println!("{} KB of text", bytes / 1000);
        time("prepare", &mut || {
            search.update(&all);
            0
        });
        for query in ["e", "cable", "cable thursday 4999", "creme", "写真", "not there"] {
            time(query, &mut || search.find(query, None).len());
        }
        let mut more = all[4].messages.to_vec();
        more.push(text(1, 1_000_000, "one more"));
        all[4] = chat(5, more);
        time("one more message", &mut || {
            search.update(&all);
            search.find("one more", None).len()
        });
    }
}
