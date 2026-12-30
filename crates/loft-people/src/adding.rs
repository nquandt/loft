//! How a device joins its person: one of the two devices shows a code, the other one scans it, and
//! both show three words. The device that is in already then lets the new one in.
//!
//! The two talk over a connection that proves the device and the connection key of each side. The
//! code holds the connection key of the device that shows it, so the scanning side knows whom it
//! reached. The other direction needs the words: whoever saw the code could have been faster.
//!
//! The scanning side commits to a random value before it sees the other one, as in an invite. So
//! nobody can search for values that give the same words, and there is one attempt for each code.

use std::fmt;

use loft_data::{DeviceId, ListedDevice, PersonId, SignedDeviceList};
use serde::{Deserialize, Serialize};

use crate::{Mailbox, words::three_words};

pub const CODE_LIFE_MS: u64 = 10 * 60 * 1000;

/// Which of the two devices shows a code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Shows {
    New,
    /// The one that is in already.
    Old,
}

/// The code. It says nothing about the person.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddLink {
    pub shows: Shows,
    /// The connection key of the device that shows it.
    pub at: [u8; 32],
    pub secret: [u8; 32],
}

/// A device as its connection proves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct End {
    pub device: DeviceId,
    pub connection: [u8; 32],
}

/// What the two say to each other. Add new kinds only at the end.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AddMessage {
    /// First, from the side that scanned. The new device describes itself, whichever side it is.
    Ask {
        proof: [u8; 32],
        commitment: [u8; 32],
        new: Option<ListedDevice>,
    },
    Answer {
        random: [u8; 32],
        new: Option<ListedDevice>,
    },
    Reveal {
        random: [u8; 32],
    },
    /// The new device is in.
    Welcome(Box<Welcome>),
    /// The new device came back and does not know whether it is in.
    Again,
    Refused(Refusal),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Refusal {
    /// The code is too old, or the app was closed since.
    Gone,
    Used,
    /// The person said no.
    Declined,
}

/// All that a new device needs. The words and what comes from them are not in it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub person: PersonId,
    pub list: SignedDeviceList,
    pub list_box: Mailbox,
    pub attics: Vec<[u8; 32]>,
    /// The attics that belong to the person.
    pub own_attics: Vec<[u8; 32]>,
    /// Where other devices are.
    pub peers: Vec<(DeviceId, [u8; 32])>,
}

impl AddMessage {
    pub fn to_bytes(&self) -> Option<Vec<u8>> {
        postcard::to_allocvec(self).ok()
    }

    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        postcard::from_bytes(bytes).ok()
    }
}

/// Both sides can show the words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Met {
    pub other: End,
    pub new: ListedDevice,
    pub words: [String; 3],
}

struct Ends {
    shows: End,
    scans: End,
}

impl AddLink {
    /// Shows that the scanning side knows the code, without telling it.
    fn proof(&self, ends: &Ends) -> [u8; 32] {
        let ids = [ends.shows, ends.scans].map(|end| [end.device.0, end.connection].concat());
        let all = [self.secret.as_slice(), &ids.concat()].concat();
        blake3::derive_key("loft/1 add device proof", &all)
    }

    fn meet(
        &self,
        ends: &Ends,
        new: ListedDevice,
        randoms: [[u8; 32]; 2],
        other: End,
    ) -> Option<Met> {
        let all = postcard::to_allocvec(&(self, ends.shows, ends.scans, &new, randoms)).ok()?;
        let words = three_words(&blake3::derive_key("loft/1 add device words", &all))?;
        Some(Met { other, new, words })
    }

    /// Exactly the new side describes itself, and only itself.
    fn new_device(
        &self,
        mine: &Option<ListedDevice>,
        theirs: &Option<ListedDevice>,
        from: End,
    ) -> Option<ListedDevice> {
        match (mine, theirs) {
            (Some(new), None) => Some(new.clone()),
            (None, Some(new)) if new.device == from.device => Some(new.clone()),
            _ => None,
        }
    }
}

fn commit(random: &[u8; 32]) -> [u8; 32] {
    blake3::derive_key("loft/1 add device commitment", random)
}

/// The side that shows the code.
pub struct Shown {
    pub link: AddLink,
    pub made_at_ms: u64,
    me: End,
    new: Option<ListedDevice>,
    random: [u8; 32],
    asked: Option<Asked>,
}

struct Asked {
    from: End,
    commitment: [u8; 32],
    new: ListedDevice,
}

impl Shown {
    /// `new` describes this device if it is the new one. `random` holds two values from the
    /// system's random source: the secret of the code, and one for the words.
    pub fn new(me: End, new: Option<ListedDevice>, random: [[u8; 32]; 2], now_ms: u64) -> Self {
        let shows = if new.is_some() { Shows::New } else { Shows::Old };
        let [secret, random] = random;
        let link = AddLink { shows, at: me.connection, secret };
        Self { link, made_at_ms: now_ms, me, new, random, asked: None }
    }

    pub fn is_used(&self) -> bool {
        self.asked.is_some()
    }

    /// Does this proof belong to this code?
    pub fn knows(&self, from: End, proof: [u8; 32]) -> bool {
        // The proof is a hash, so the time that the comparison takes helps nobody.
        proof == self.link.proof(&Ends { shows: self.me, scans: from })
    }

    /// The answer to `Ask`. `None` if it does not prove that it knows this code.
    pub fn asked(
        &mut self,
        from: End,
        proof: [u8; 32],
        commitment: [u8; 32],
        new: &Option<ListedDevice>,
    ) -> Option<Result<AddMessage, Refusal>> {
        if !self.knows(from, proof) {
            return None;
        }
        match &self.asked {
            // The connection was lost and came back.
            Some(asked) if asked.from == from && asked.commitment == commitment => {}
            Some(_) => return Some(Err(Refusal::Used)),
            None => {
                let new = self.link.new_device(&self.new, new, from)?;
                self.asked = Some(Asked { from, commitment, new });
            }
        }
        Some(Ok(AddMessage::Answer { random: self.random, new: self.new.clone() }))
    }

    pub fn revealed(&self, from: End, random: [u8; 32]) -> Option<Met> {
        let asked = self.asked.as_ref().filter(|asked| asked.from == from)?;
        if commit(&random) != asked.commitment {
            return None;
        }
        let ends = Ends { shows: self.me, scans: from };
        self.link.meet(&ends, asked.new.clone(), [self.random, random], from)
    }
}

/// The side that scanned or opened the code.
pub struct Scanned {
    pub link: AddLink,
    me: End,
    new: Option<ListedDevice>,
    random: [u8; 32],
    answer: Option<(End, [u8; 32])>,
}

impl Scanned {
    /// `random` must come from the system's random source and be used once.
    pub fn new(link: AddLink, me: End, new: Option<ListedDevice>, random: [u8; 32]) -> Self {
        Self { link, me, new, random, answer: None }
    }

    /// To the device at `link.at`. Safe to repeat.
    pub fn ask(&self, to: End) -> AddMessage {
        AddMessage::Ask {
            proof: self.link.proof(&Ends { shows: to, scans: self.me }),
            commitment: commit(&self.random),
            new: self.new.clone(),
        }
    }

    pub fn answered(
        &mut self,
        from: End,
        random: [u8; 32],
        new: &Option<ListedDevice>,
    ) -> Option<(AddMessage, Met)> {
        // The code names the other side, and only its first answer counts.
        if from.connection != self.link.at
            || *self.answer.get_or_insert((from, random)) != (from, random)
        {
            return None;
        }
        let new = self.link.new_device(&self.new, new, from)?;
        let ends = Ends { shows: from, scans: self.me };
        let met = self.link.meet(&ends, new, [random, self.random], from)?;
        Some((AddMessage::Reveal { random: self.random }, met))
    }
}

impl fmt::Debug for AddLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "AddLink({:?})", self.shows)
    }
}

#[cfg(test)]
mod tests {
    use loft_data::SealKey;

    use super::*;

    fn end(n: u8) -> End {
        End { device: DeviceId([n; 32]), connection: [n + 100; 32] }
    }

    fn new(n: u8) -> Option<ListedDevice> {
        Some(ListedDevice {
            device: end(n).device,
            seal_key: SealKey([n; 32]),
            label: "Mac".into(),
        })
    }

    fn take(ask: AddMessage, shown: &mut Shown, from: End) -> Option<Result<AddMessage, Refusal>> {
        let AddMessage::Ask { proof, commitment, new } = ask else { panic!() };
        shown.asked(from, proof, commitment, &new)
    }

    fn give(answer: AddMessage, scanned: &mut Scanned, from: End) -> Option<(AddMessage, Met)> {
        let AddMessage::Answer { random, new } = answer else { panic!() };
        scanned.answered(from, random, &new)
    }

    #[test]
    fn both_show_the_same_words_whoever_shows_the_code() {
        for (shows, scans) in [(new(1), None), (None, new(2))] {
            let mut shown = Shown::new(end(1), shows, [[5; 32], [6; 32]], 0);
            let mut scanned = Scanned::new(shown.link.clone(), end(2), scans, [7; 32]);
            for _ in 0..2 {
                // The second round is a connection that came back.
                let answer = take(scanned.ask(end(1)), &mut shown, end(2)).unwrap().unwrap();
                let (reveal, theirs) = give(answer, &mut scanned, end(1)).unwrap();
                let AddMessage::Reveal { random } = reveal else { panic!() };
                let mine = shown.revealed(end(2), random).unwrap();
                assert_eq!((mine.words, mine.new), (theirs.words, theirs.new));
                assert_eq!((mine.other, theirs.other), (end(2), end(1)));
            }
        }
    }

    #[test]
    fn a_code_works_once_and_only_for_those_who_know_it() {
        let mut shown = Shown::new(end(1), None, [[5; 32], [6; 32]], 0);
        let link = shown.link.clone();
        let guess = AddLink { secret: [9; 32], ..link.clone() };
        assert_eq!(
            take(Scanned::new(guess, end(3), new(3), [8; 32]).ask(end(1)), &mut shown, end(3)),
            None
        );
        // Someone cannot pass on the proof of another device, or describe another device.
        let sam = Scanned::new(link.clone(), end(2), new(2), [7; 32]);
        assert_eq!(take(sam.ask(end(1)), &mut shown, end(3)), None);
        let liar = Scanned::new(link.clone(), end(3), new(2), [7; 32]);
        assert_eq!(take(liar.ask(end(1)), &mut shown, end(3)), None);
        let not_new = Scanned::new(link.clone(), end(3), None, [7; 32]);
        assert_eq!(take(not_new.ask(end(1)), &mut shown, end(3)), None);
        assert!(!shown.is_used(), "that did not use it up");

        assert!(matches!(take(sam.ask(end(1)), &mut shown, end(2)), Some(Ok(_))));
        let second = Scanned::new(link.clone(), end(3), new(3), [8; 32]);
        assert_eq!(take(second.ask(end(1)), &mut shown, end(3)), Some(Err(Refusal::Used)));
        // Nor may the same device try other values until the words suit it.
        let again = Scanned::new(link, end(2), new(2), [8; 32]);
        assert_eq!(take(again.ask(end(1)), &mut shown, end(2)), Some(Err(Refusal::Used)));
        assert_eq!(shown.revealed(end(2), [8; 32]), None);
        assert_eq!(shown.revealed(end(3), [7; 32]), None);
    }

    #[test]
    fn someone_who_was_faster_shows_other_words() {
        let mut shown = Shown::new(end(1), None, [[5; 32], [6; 32]], 0);
        let mut thief = Scanned::new(shown.link.clone(), end(3), new(3), [8; 32]);
        let answer = take(thief.ask(end(1)), &mut shown, end(3)).unwrap().unwrap();
        give(answer, &mut thief, end(1)).unwrap();
        let on_the_old_device = shown.revealed(end(3), [8; 32]).unwrap().words;
        // The true new device asks a fake one, which would need the same words.
        let mut mine = Scanned::new(shown.link.clone(), end(2), new(2), [7; 32]);
        let mut fake = Shown::new(end(1), None, [[5; 32], [9; 32]], 0);
        let answer = take(mine.ask(end(1)), &mut fake, end(2)).unwrap().unwrap();
        assert_ne!(give(answer.clone(), &mut mine, end(1)).unwrap().1.words, on_the_old_device);
        // It takes only the first answer, and only from the device in the code.
        let AddMessage::Answer { new, .. } = answer else { panic!() };
        assert_eq!(mine.answered(end(1), [1; 32], &new), None);
        assert_eq!(mine.answered(end(3), [9; 32], &new), None);
    }
}
