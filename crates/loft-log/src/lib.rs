//! The logs of one room, merged. No I/O: the caller stores each accepted entry.
//!
//! An entry is accepted only after everything it refers to, so the order of acceptance is a
//! valid order for storing, sending and replaying.

use std::collections::{BTreeMap, HashMap, HashSet};

use loft_data::{Body, DeviceId, Entry, Header, RecordHash, RoomId, SecretKey, SignedEntry};
use serde::{Deserialize, Serialize};

/// How many entries of each device someone has.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Have(pub BTreeMap<DeviceId, u64>);

impl Have {
    pub fn includes(&self, device: DeviceId, seq: u64) -> bool {
        self.0.get(&device).is_some_and(|count| seq < *count)
    }

    /// Does `other` have something that is missing here?
    pub fn lacks(&self, other: &Have) -> bool {
        other.0.iter().any(|(device, count)| self.0.get(device).is_none_or(|mine| mine < count))
    }

    /// The other side sent this entry, so it has it.
    pub fn add_next(&mut self, device: DeviceId, seq: u64) {
        let count = self.0.entry(device).or_default();
        if *count == seq {
            *count = count.saturating_add(1);
        }
    }

    /// Adds what `other` has. Returns whether anything was new.
    pub fn merge(&mut self, other: &Have) -> bool {
        let mut changed = false;
        for (device, count) in &other.0 {
            let mine = self.0.entry(*device).or_default();
            changed |= count > mine;
            *mine = (*mine).max(*count);
        }
        changed
    }
}

#[derive(Debug)]
pub struct RoomLog {
    room: RoomId,
    /// In the order of acceptance.
    entries: Vec<Entry>,
    known: HashSet<RecordHash>,
    /// Number and last hash of the entries of each device.
    tips: BTreeMap<DeviceId, (u64, RecordHash)>,
    /// Accepted entries that no other accepted entry refers to.
    heads: HashSet<RecordHash>,
    highest_clock: Option<u64>,
    /// Entries whose causes are missing, by hash.
    waiting: HashMap<RecordHash, Entry>,
    waiting_bytes: usize,
    forked: HashSet<DeviceId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    WrongRoom,
    /// The device wrote two different entries for one place. Nothing more is accepted from it.
    Forked,
    /// The clock or the previous entry does not fit.
    Broken,
    NotAllowed,
    /// Too many entries wait for missing ones.
    Full,
}

const MAX_WAITING: usize = 5000;
const MAX_WAITING_BYTES: usize = 16 * 1024 * 1024;
/// A false clock could otherwise use up the numbers and block the room.
const MAX_CLOCK_STEP: u64 = 1 << 20;

impl RoomLog {
    pub fn new(room: RoomId) -> Self {
        Self {
            room,
            entries: Vec::new(),
            known: HashSet::new(),
            tips: BTreeMap::new(),
            heads: HashSet::new(),
            highest_clock: None,
            waiting: HashMap::new(),
            waiting_bytes: 0,
            forked: HashSet::new(),
        }
    }

    pub fn room(&self) -> RoomId {
        self.room
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn have(&self) -> Have {
        Have(self.tips.iter().map(|(device, (count, _))| (*device, *count)).collect())
    }

    /// What someone with `have` is missing, in an order that they can accept.
    pub fn missing<'a>(&'a self, have: &'a Have) -> impl Iterator<Item = &'a Entry> + 'a {
        self.entries.iter().filter(|e| !have.includes(e.header().device, e.header().seq))
    }

    /// For a device that wrote two histories: the entry here that its other history lacks.
    pub fn proof_of_fork(&self, device: DeviceId, seq: u64) -> Option<&Entry> {
        let (count, _) = self.tips.get(&device).filter(|_| self.is_forked(device))?;
        let seq = seq.min(count.checked_sub(1)?);
        self.entries.iter().find(|e| e.header().device == device && e.header().seq == seq)
    }

    /// The next entries for someone who confirmed `has` and to whom `sent` is on its way. Stops
    /// when `limit` bytes are unconfirmed, so that a long history does not wait in memory: each
    /// confirmation then brings the next part. Adds what it returns to `sent`.
    pub fn next_for(&self, has: &Have, sent: &mut Have, limit: usize) -> Vec<SignedEntry> {
        let mut unconfirmed = 0;
        let mut next = Vec::new();
        for entry in &self.entries {
            let (device, seq) = (entry.header().device, entry.header().seq);
            if has.includes(device, seq) {
                continue;
            }
            if !sent.includes(device, seq) {
                if unconfirmed >= limit {
                    break;
                }
                sent.0.insert(device, seq + 1);
                next.push(entry.signed().clone());
            }
            unconfirmed += entry.signed().size();
        }
        next
    }

    pub fn is_forked(&self, device: DeviceId) -> bool {
        self.forked.contains(&device)
    }

    /// Adds an entry, and any that waited for it. `allowed` is asked once for each entry, when
    /// all its causes are known, and must also record what the entry changes. Returns the
    /// entries accepted by this call; the caller stores them before it confirms them.
    pub fn insert(
        &mut self,
        entry: Entry,
        mut allowed: impl FnMut(&Entry) -> bool,
    ) -> Result<Vec<Entry>, Refused> {
        let header = entry.header();
        if header.room != self.room {
            return Err(Refused::WrongRoom);
        }
        if self.known.contains(&entry.hash()) || self.waiting.contains_key(&entry.hash()) {
            return Ok(Vec::new());
        }
        if self.forked.contains(&header.device) {
            return Err(Refused::Forked);
        }
        // Another entry for a place that is taken, or a next entry that follows another past.
        let other_past = self.tips.get(&header.device).is_some_and(|(count, last)| {
            header.seq < *count || (header.seq == *count && header.previous != Some(*last))
        });
        if other_past {
            self.forked.insert(header.device);
            return Err(Refused::Forked);
        }
        if !entry.causes().all(|cause| self.known.contains(&cause)) {
            if self.waiting.len() >= MAX_WAITING || self.waiting_bytes >= MAX_WAITING_BYTES {
                return Err(Refused::Full);
            }
            self.waiting_bytes += entry.signed().size();
            self.waiting.insert(entry.hash(), entry);
            return Ok(Vec::new());
        }
        self.accept(entry.clone(), &mut allowed)?;
        let mut accepted = vec![entry];
        loop {
            let ready = self
                .waiting
                .values()
                .find(|e| e.causes().all(|cause| self.known.contains(&cause)))
                .map(Entry::hash);
            let Some(entry) = ready.and_then(|hash| self.waiting.remove(&hash)) else { break };
            self.waiting_bytes = self.waiting_bytes.saturating_sub(entry.signed().size());
            if self.accept(entry.clone(), &mut allowed).is_ok() {
                accepted.push(entry);
            }
        }
        Ok(accepted)
    }

    fn accept(
        &mut self,
        entry: Entry,
        allowed: &mut impl FnMut(&Entry) -> bool,
    ) -> Result<(), Refused> {
        let header = entry.header();
        let (count, last) = match self.tips.get(&header.device) {
            Some((count, last)) => (*count, Some(*last)),
            None => (0, None),
        };
        if header.seq < count {
            self.forked.insert(header.device);
            return Err(Refused::Forked);
        }
        let highest = self.highest_clock.unwrap_or(0);
        if header.seq != count
            || header.previous != last
            || header.clock > highest.saturating_add(MAX_CLOCK_STEP)
        {
            return Err(Refused::Broken);
        }
        if !allowed(&entry) {
            return Err(Refused::NotAllowed);
        }
        for cause in entry.causes() {
            self.heads.remove(&cause);
        }
        self.heads.insert(entry.hash());
        self.known.insert(entry.hash());
        self.tips.insert(header.device, (count + 1, entry.hash()));
        self.highest_clock = Some(highest.max(header.clock));
        self.entries.push(entry);
        Ok(())
    }

    /// Signs the next entry of this device. It is not in the log until it is inserted.
    pub fn next(&self, key: &SecretKey, at_ms: u64, body: Body) -> Option<Entry> {
        let device = key.device();
        let (seq, previous) = match self.tips.get(&device) {
            Some((count, last)) => (*count, Some(*last)),
            None => (0, None),
        };
        let mut after: Vec<_> =
            self.heads.iter().copied().filter(|h| Some(*h) != previous).collect();
        after.sort();
        let clock = self.highest_clock.map_or(Some(0), |c| c.checked_add(1))?;
        Header { room: self.room, device, seq, previous, after, clock, at_ms, body }.sign(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOM: RoomId = RoomId([9; 32]);

    fn key(n: u8) -> SecretKey {
        SecretKey::from_seed([n; 32])
    }

    fn text(s: &str) -> Body {
        Body { kind: Body::SEALED, data: s.into() }
    }

    fn write(log: &mut RoomLog, n: u8, s: &str) -> Entry {
        let entry = log.next(&key(n), 0, text(s)).unwrap();
        assert_eq!(log.insert(entry.clone(), |_| true).unwrap().len(), 1);
        entry
    }

    fn hashes(log: &RoomLog) -> HashSet<RecordHash> {
        log.entries().iter().map(Entry::hash).collect()
    }

    #[test]
    fn two_devices_that_wrote_apart_end_with_the_same_log() {
        let (mut a, mut b) = (RoomLog::new(ROOM), RoomLog::new(ROOM));
        for i in 0..5 {
            write(&mut a, 1, &format!("a{i}"));
            write(&mut b, 2, &format!("b{i}"));
        }
        let to_b: Vec<_> = a.missing(&b.have()).cloned().collect();
        let to_a: Vec<_> = b.missing(&a.have()).cloned().collect();
        for e in to_b {
            b.insert(e, |_| true).unwrap();
        }
        for e in to_a {
            a.insert(e, |_| true).unwrap();
        }
        assert_eq!(hashes(&a), hashes(&b));
        assert_eq!(a.have(), b.have());
        assert_eq!(a.missing(&b.have()).count(), 0);
        let next = write(&mut a, 1, "after both");
        assert_eq!(next.header().after.len(), 1);
        assert_eq!(next.header().clock, 5);
    }

    #[test]
    fn reversed_and_repeated_entries_are_accepted_once_in_a_valid_order() {
        let mut a = RoomLog::new(ROOM);
        for i in 0..20 {
            write(&mut a, 1 + i % 3, "x");
        }
        let mut b = RoomLog::new(ROOM);
        let mut accepted = 0;
        for e in a.entries().iter().rev().chain(a.entries()) {
            accepted += b.insert(e.clone(), |_| true).unwrap().len();
        }
        assert_eq!((accepted, b.entries().len(), b.waiting.len()), (20, 20, 0));
        let mut seen = HashSet::new();
        for e in b.entries() {
            assert!(e.causes().all(|c| seen.contains(&c)));
            seen.insert(e.hash());
        }
    }

    #[test]
    fn a_device_that_writes_two_histories_is_stopped() {
        let (mut a, mut copy) = (RoomLog::new(ROOM), RoomLog::new(ROOM));
        write(&mut a, 1, "one");
        let other = write(&mut copy, 1, "another first entry");
        assert_eq!(a.insert(other, |_| true), Err(Refused::Forked));
        let next = a.next(&key(1), 0, text("two")).unwrap();
        assert_eq!(a.insert(next, |_| true), Err(Refused::Forked));
        assert_eq!(a.entries().len(), 1);
        write(&mut a, 2, "others go on");
    }

    #[test]
    fn refuses_foreign_rooms_forbidden_devices_and_false_clocks() {
        let mut a = RoomLog::new(ROOM);
        let foreign = RoomLog::new(RoomId([1; 32])).next(&key(1), 0, text("x")).unwrap();
        assert_eq!(a.insert(foreign, |_| true), Err(Refused::WrongRoom));
        let entry = a.next(&key(1), 0, text("x")).unwrap();
        assert_eq!(a.insert(entry.clone(), |_| false), Err(Refused::NotAllowed));
        assert_eq!(a.have(), Have::default());
        let late = Header { clock: u64::MAX, ..entry.header().clone() }.sign(&key(1)).unwrap();
        assert_eq!(a.insert(late, |_| true), Err(Refused::Broken));
    }
}
