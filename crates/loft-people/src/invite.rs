//! How two people meet through a link and three words.
//!
//! The joiner commits to a random value before seeing the inviter's, so nobody who sits between
//! them can search for values that give both sides the same words.
//!
//! Both sides keep only their own values and read the whole mailbox each time. That makes every
//! step safe to repeat after a restart.

use bip39::Language;
use loft_data::{DeviceList, RoomId, SignedDeviceList};
use serde::{Deserialize, Serialize};

use crate::{InviteLink, Mailbox};

pub const INVITE_LIFE_MS: u64 = 7 * 24 * 60 * 60 * 1000;
const MAX_NAME: usize = 100;

/// What one person shows the other.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Card {
    pub name: String,
    pub devices: SignedDeviceList,
}

impl Card {
    fn open(&self) -> Option<DeviceList> {
        let sound = !self.name.trim().is_empty() && self.name.len() <= MAX_NAME;
        sound.then(|| self.devices.open()).flatten()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Message {
    Request { card: Card, commitment: [u8; 32] },
    Answer { card: Card, random: [u8; 32] },
    Reveal { random: [u8; 32] },
    Accepted { room: RoomId },
    Declined,
}

/// Where an invite stands, and what to put into the mailbox now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    /// Nothing new from the other side.
    Waiting {
        post: Option<Vec<u8>>,
    },
    /// Both sides can show the words.
    Compare {
        other: Card,
        words: [String; 3],
        post: Option<Vec<u8>>,
    },
    /// Joiner only: the inviter said yes. The room must have been created by `inviter`.
    Accepted {
        inviter: Card,
        room: RoomId,
    },
    Declined,
    /// The other side broke the rules. The link is no longer good.
    Broken,
}

/// The side that made the link.
#[derive(Clone, Serialize, Deserialize)]
pub struct Invited {
    pub link: InviteLink,
    pub made_at_ms: u64,
    card: Card,
    random: [u8; 32],
    /// The first request. A later one never replaces it, also if the attic hides this one.
    request: Option<(Card, [u8; 32])>,
}

/// The side that opened the link.
#[derive(Clone, Serialize, Deserialize)]
pub struct Asked {
    pub link: InviteLink,
    pub opened_at_ms: u64,
    card: Card,
    random: [u8; 32],
    answer: Option<(Card, [u8; 32])>,
}

fn read(mailbox: &Mailbox, blobs: &[Vec<u8>]) -> Vec<Message> {
    blobs.iter().filter_map(|b| postcard::from_bytes(&mailbox.open(b)?).ok()).collect()
}

/// Seals `message` unless it is in the mailbox already.
fn post(mailbox: &Mailbox, seen: &[Message], message: &Message) -> Option<Vec<u8>> {
    if seen.contains(message) {
        return None;
    }
    mailbox.seal(&postcard::to_allocvec(message).ok()?)
}

fn commit(random: &[u8; 32]) -> [u8; 32] {
    blake3::derive_key("loft/1 invite commitment", random)
}

fn words(
    link: &InviteLink,
    inviter: (&Card, &[u8; 32]),
    joiner: (&Card, &[u8; 32]),
) -> Option<[String; 3]> {
    let all = postcard::to_allocvec(&(link, inviter, joiner)).ok()?;
    let hash = blake3::derive_key("loft/1 invite words", &all);
    let list = Language::English.word_list();
    let word = |i: usize| {
        let number = u16::from_le_bytes([*hash.get(2 * i)?, *hash.get(2 * i + 1)?]);
        list.get(usize::from(number) % list.len()).map(|w| (*w).to_owned())
    };
    Some([word(0)?, word(1)?, word(2)?])
}

impl Invited {
    /// `random` must come from the system's random source and be used once.
    pub fn new(link: InviteLink, card: Card, random: [u8; 32], now_ms: u64) -> Self {
        Self { link, made_at_ms: now_ms, card, random, request: None }
    }

    /// Store `self` before posting what this returns.
    pub fn step(&mut self, blobs: &[Vec<u8>]) -> Progress {
        let mailbox = self.link.mailbox();
        let seen = read(&mailbox, blobs);
        if self.request.is_none() {
            self.request = seen.iter().find_map(|m| match m {
                Message::Request { card, commitment } => Some((card.clone(), *commitment)),
                _ => None,
            });
        }
        let Some((card, commitment)) = &self.request else {
            return Progress::Waiting { post: None };
        };
        match card.open() {
            Some(list) if list.person != self.link.from => {}
            _ => return Progress::Broken,
        }
        let answer = Message::Answer { card: self.card.clone(), random: self.random };
        let post = post(&mailbox, &seen, &answer);
        let revealed = seen.iter().find_map(|m| match m {
            Message::Reveal { random } if commit(random) == *commitment => Some(random),
            _ => None,
        });
        let Some(random) = revealed else { return Progress::Waiting { post } };
        match words(&self.link, (&self.card, &self.random), (card, random)) {
            Some(words) => Progress::Compare { other: card.clone(), words, post },
            None => Progress::Broken,
        }
    }

    /// The blob that tells the joiner the result. `room` is `None` if the words differ.
    pub fn finish(&self, room: Option<RoomId>) -> Option<Vec<u8>> {
        let message = room.map_or(Message::Declined, |room| Message::Accepted { room });
        self.link.mailbox().seal(&postcard::to_allocvec(&message).ok()?)
    }
}

impl Asked {
    /// `random` must come from the system's random source and be used once.
    pub fn new(link: InviteLink, card: Card, random: [u8; 32], now_ms: u64) -> Self {
        Self { link, opened_at_ms: now_ms, card, random, answer: None }
    }

    /// Store `self` before posting what this returns.
    pub fn step(&mut self, blobs: &[Vec<u8>]) -> Progress {
        let mailbox = self.link.mailbox();
        let seen = read(&mailbox, blobs);
        if seen.contains(&Message::Declined) {
            return Progress::Declined;
        }
        let request =
            Message::Request { card: self.card.clone(), commitment: commit(&self.random) };
        if self.answer.is_none() {
            self.answer = seen.iter().find_map(|m| match m {
                Message::Answer { card, random } => Some((card.clone(), *random)),
                _ => None,
            });
        }
        let Some((card, random)) = &self.answer else {
            return Progress::Waiting { post: post(&mailbox, &seen, &request) };
        };
        // The link names the inviter, so nobody else can answer.
        if card.open().is_none_or(|list| list.person != self.link.from) {
            return Progress::Broken;
        }
        if let Some(room) = seen.iter().find_map(|m| match m {
            Message::Accepted { room } => Some(*room),
            _ => None,
        }) {
            return Progress::Accepted { inviter: card.clone(), room };
        }
        let post = post(&mailbox, &seen, &Message::Reveal { random: self.random });
        match words(&self.link, (card, random), (&self.card, &self.random)) {
            Some(words) => Progress::Compare { other: card.clone(), words, post },
            None => Progress::Broken,
        }
    }
}

#[cfg(test)]
mod tests {
    use loft_data::{DeviceId, ListedDevice, SealKey};

    use super::*;
    use crate::{Words, first_list};

    fn card(n: u8, name: &str) -> Card {
        let device = ListedDevice {
            device: DeviceId([n; 32]),
            seal_key: SealKey([n; 32]),
            label: "phone".into(),
        };
        Card {
            name: name.into(),
            devices: first_list(&Words::new([n; 32]), SealKey([n; 32]), device).unwrap(),
        }
    }

    fn link() -> InviteLink {
        InviteLink {
            from: Words::new([1; 32]).approval_key().person(),
            at: [0; 32],
            attic: None,
            secret: [5; 32],
        }
    }

    fn pair() -> (Invited, Asked) {
        (
            Invited::new(link(), card(1, "Kim"), [11; 32], 0),
            Asked::new(link(), card(2, "Sam"), [22; 32], 0),
        )
    }

    fn put(progress: Progress, blobs: &mut Vec<Vec<u8>>) -> Option<[String; 3]> {
        let (post, words) = match progress {
            Progress::Waiting { post } => (post, None),
            Progress::Compare { post, words, .. } => (post, Some(words)),
            other => panic!("{other:?}"),
        };
        blobs.extend(post);
        words
    }

    #[test]
    fn both_see_the_same_words_and_then_the_room() {
        let (mut kim, mut sam) = pair();
        let mut box_ = Vec::new();
        assert_eq!(put(kim.step(&box_), &mut box_), None);
        assert_eq!(put(sam.step(&box_), &mut box_), None);
        assert_eq!(put(kim.step(&box_), &mut box_), None);
        let sams = put(sam.step(&box_), &mut box_).unwrap();
        let kims = put(kim.step(&box_), &mut box_).unwrap();
        assert_eq!(sams, kims);
        // Repeating a step posts nothing new.
        let before = box_.len();
        put(sam.step(&box_), &mut box_);
        put(kim.step(&box_), &mut box_);
        assert_eq!(before, box_.len());
        box_.extend(kim.finish(Some(RoomId([9; 32]))));
        assert_eq!(
            sam.step(&box_),
            Progress::Accepted { inviter: card(1, "Kim"), room: RoomId([9; 32]) }
        );
    }

    #[test]
    fn someone_in_the_middle_gives_different_words() {
        let (mut kim, mut sam) = pair();
        let mut thief_to_kim = Asked::new(link(), card(3, "Sam"), [33; 32], 0);
        let mut thief_to_sam = Invited::new(link(), card(1, "Kim"), [44; 32], 0);
        let (mut kims_box, mut sams_box) = (Vec::new(), Vec::new());
        let (mut a, mut b) = (None, None);
        for _ in 0..3 {
            put(thief_to_kim.step(&kims_box), &mut kims_box);
            a = put(kim.step(&kims_box), &mut kims_box);
            b = put(sam.step(&sams_box), &mut sams_box);
            put(thief_to_sam.step(&sams_box), &mut sams_box);
        }
        assert!(a.is_some() && b.is_some() && a != b);
    }

    #[test]
    fn an_answer_from_anyone_but_the_inviter_breaks_it() {
        let (_, mut sam) = pair();
        let mut thief = Invited::new(link(), card(3, "Kim"), [44; 32], 0);
        let mut box_ = Vec::new();
        put(sam.step(&box_), &mut box_);
        put(thief.step(&box_), &mut box_);
        assert_eq!(sam.step(&box_), Progress::Broken);
    }

    #[test]
    fn the_first_request_stays_and_a_false_reveal_is_ignored() {
        let (mut kim, mut sam) = pair();
        let mut box_ = Vec::new();
        put(sam.step(&box_), &mut box_);
        put(kim.step(&box_), &mut box_);
        put(Asked::new(link(), card(3, "Eve"), [33; 32], 0).step(&[]), &mut box_);
        let mailbox = link().mailbox();
        box_.extend(post(&mailbox, &[], &Message::Reveal { random: [33; 32] }));
        assert_eq!(kim.step(&box_), Progress::Waiting { post: None });
        put(sam.step(&box_), &mut box_);
        assert!(matches!(kim.step(&box_), Progress::Compare { other, .. } if other.name == "Sam"));
        assert_eq!(
            kim.finish(None).map(|b| {
                box_.push(b);
                sam.step(&box_)
            }),
            Some(Progress::Declined)
        );
    }

    #[test]
    fn nobody_can_invite_themselves() {
        let mut kim = pair().0;
        let mut me = Asked::new(link(), card(1, "Kim"), [22; 32], 0);
        let mut box_ = Vec::new();
        put(me.step(&box_), &mut box_);
        assert_eq!(kim.step(&box_), Progress::Broken);
    }
}
