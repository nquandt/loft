//! The rules both variants share: who is a member, which key is safe, who still needs a key.
//!
//! A `Carrier` only moves room keys to a device. Entries are assumed to be signed by their real
//! author, who may still be lying. Every decision is a function of the set of entries, so devices
//! that hold the same entries agree whatever order they arrived in.
use std::collections::{BTreeMap, BTreeSet};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::aead;
use crate::carrier::Carrier;

pub type Fail = String;
type Bytes32 = [u8; 32];
type Proof = [u8; 16];

macro_rules! id {
    ($name:ident) => {
        #[derive(Copy, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        pub struct $name(pub Bytes32);
        impl std::fmt::Debug for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                write!(f, "{:02x}{:02x}{:02x}", self.0[0], self.0[1], self.0[2])
            }
        }
    };
}
id!(DeviceId); // an Ed25519 public key
id!(OpId); // hash of an entry
id!(KeyId); // hash of a room key
id!(RoomId); // hash of how the room was founded

/// SHA-256 over length-prefixed parts, so no two part lists can collide.
fn hash(label: &str, parts: &[&[u8]]) -> Bytes32 {
    let mut h = Sha256::new();
    for p in std::iter::once(&label.as_bytes()).chain(parts) {
        h.update((p.len() as u64).to_be_bytes());
        h.update(p);
    }
    h.finalize().into()
}
fn bytes(v: &impl Serialize) -> Vec<u8> {
    postcard::to_allocvec(v).expect("plain data always encodes")
}

/// A room key. Wiped from memory when dropped, never printed.
#[derive(Clone, Serialize, Deserialize, zeroize::ZeroizeOnDrop)]
pub struct RoomKey(Bytes32);
impl RoomKey {
    fn random() -> Self {
        Self(aead::random())
    }
    /// The id commits to the key, so one id can never mean different keys to different people.
    fn id(&self, room: &RoomId) -> KeyId {
        KeyId(hash("room key", &[&room.0, &self.0]))
    }
    /// Shows that an entry's author knew the key, to anyone else who knows it.
    fn proof(&self, context: &Bytes32) -> Proof {
        let full = hash("proof", &[&self.0, context]);
        full[..16].try_into().expect("16 of 32 bytes")
    }
}

/// A device's public address for receiving keys, signed by the device itself. Without the
/// signature, whoever adds a device could swap in their own address.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Card<A> {
    pub device: DeviceId,
    pub version: u64,
    pub address: A,
    pub sig: Vec<u8>,
}
impl<A: Serialize> Card<A> {
    fn text(device: &DeviceId, version: u64, address: &A) -> Bytes32 {
        hash("card", &[&device.0, &version.to_be_bytes(), &bytes(address)])
    }
    pub fn new(key: &SigningKey, version: u64, address: A) -> Self {
        let device = DeviceId(key.verifying_key().to_bytes());
        let sig = key.sign(&Self::text(&device, version, &address)).to_vec();
        Self { device, version, address, sig }
    }
    pub fn verify(&self) -> bool {
        let text = Self::text(&self.device, self.version, &self.address);
        match (VerifyingKey::from_bytes(&self.device.0), Signature::from_slice(&self.sig)) {
            (Ok(key), Ok(sig)) => key.verify_strict(&text, &sig).is_ok(),
            _ => false,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Change<A> {
    Create {
        salt: Bytes32,
        cards: Vec<Card<A>>,
        admins: Vec<DeviceId>,
    },
    Add {
        cards: Vec<Card<A>>,
        admin: bool,
    },
    Remove(Vec<DeviceId>),
    /// New room key for the current members.
    Rotate,
    /// Passes on keys a member lacks.
    Forward,
    /// The author's own new address.
    NewCard(Card<A>),
    /// The author does not have these keys, whatever others claim.
    Missing,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Body<A, P> {
    Control {
        change: Change<A>,
        keys: Vec<KeyId>,
        /// One per key, or none in `Missing`.
        proofs: Vec<Proof>,
        packets: Vec<(DeviceId, P)>,
    },
    Sealed {
        key: KeyId,
        nonce: [u8; 24],
        text: Vec<u8>,
    },
}

/// One log entry. `deps` are the latest control entries its author had seen.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Entry<A, P> {
    pub room: RoomId,
    pub author: DeviceId,
    pub seq: u64,
    pub deps: Vec<OpId>,
    pub body: Body<A, P>,
}
pub type EntryOf<C> = Entry<<C as Carrier>::Address, <C as Carrier>::Packet>;
pub type CardOf<C> = Card<<C as Carrier>::Address>;

impl<A: Serialize + for<'a> Deserialize<'a>, P: Serialize + for<'a> Deserialize<'a>> Entry<A, P> {
    pub fn to_bytes(&self) -> Vec<u8> {
        bytes(self)
    }
    /// Refuses trailing bytes and any encoding that is not the one we would have written.
    pub fn from_bytes(raw: &[u8]) -> Result<Self, Fail> {
        let e: Self = postcard::from_bytes(raw).map_err(|e| e.to_string())?;
        if e.to_bytes() == raw { Ok(e) } else { Err("not canonical".into()) }
    }
    pub fn id(&self) -> OpId {
        OpId(hash("entry", &[&self.to_bytes()]))
    }
    /// Everything but the secrets. Bound into each packet and each message, so neither opens
    /// anywhere but in this exact entry.
    pub fn context(&self) -> Bytes32 {
        let head = bytes(&(self.room, self.author, self.seq, &self.deps));
        match &self.body {
            Body::Control { change, keys, .. } => {
                hash("control", &[&head, &bytes(change), &bytes(keys)])
            }
            Body::Sealed { key, .. } => hash("message", &[&head, &key.0]),
        }
    }
}
/// Public for the hostile tests: a bad member can seal whatever they like, correctly bound.
pub fn packet_info(context: &Bytes32, from: &DeviceId, to: &DeviceId) -> Bytes32 {
    hash("packet", &[context, &from.0, &to.0])
}
fn room_id<A: Serialize>(
    author: &DeviceId,
    salt: &Bytes32,
    cards: &[Card<A>],
    admins: &[DeviceId],
) -> RoomId {
    RoomId(hash("room", &[&author.0, salt, &bytes(&cards), &bytes(&admins)]))
}

const MAX_DEVICES: usize = 1024;
const MAX_KEYS: usize = 65_536;
const MAX_DEPS: usize = 256;

fn unique<T: Ord>(items: impl Iterator<Item = T>) -> bool {
    let mut seen = BTreeSet::new();
    let mut items = items;
    items.all(|i| seen.insert(i))
}

/// Seniority: how early the device was let in. Lower is more senior; the founder is lowest.
type Rank = (usize, OpId, usize);

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Node {
    past: BTreeSet<OpId>,
    author: DeviceId,
    /// The author's rank as the author saw it.
    rank: Rank,
    founding: bool,
    admits: Vec<(DeviceId, bool)>,
    expels: Vec<DeviceId>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Seat {
    rank: Option<Rank>,
    admin: bool,
}
type Seats = BTreeMap<DeviceId, Seat>;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct KeyInfo {
    /// Which entries said who was given this key. Decides who might know it, so an entry only
    /// leaves when we hold the key and can see that its author did not.
    claims: BTreeMap<OpId, Claim>,
    /// Who said they lack it. Never makes a key count as safer.
    lacking: BTreeMap<DeviceId, BTreeSet<OpId>>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Claim {
    who: Vec<DeviceId>,
    context: Bytes32,
    proof: Proof,
    depth: usize,
}
impl KeyInfo {
    fn given(&self) -> impl Iterator<Item = &DeviceId> {
        self.claims.values().flat_map(|c| &c.who)
    }
    fn depth(&self) -> usize {
        self.claims.values().map(|c| c.depth).min().unwrap_or(0)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(bound = "")]
pub struct Room<C: Carrier> {
    pub me: DeviceId,
    signing: SigningKey,
    pub carrier: C,
    room: Option<RoomId>,
    next_seq: u64,
    my_last: Option<OpId>,
    card_version: u64,
    secrets: BTreeMap<KeyId, RoomKey>,
    cards: BTreeMap<DeviceId, CardOf<C>>,
    nodes: BTreeMap<OpId, Node>,
    heads: BTreeSet<OpId>,
    seats: Seats,
    keys: BTreeMap<KeyId, KeyInfo>,
    /// Devices whose address did not work. Tried again when they publish a new one.
    unreachable: BTreeSet<DeviceId>,
    waiting: BTreeMap<OpId, EntryOf<C>>,
    locked: BTreeMap<OpId, EntryOf<C>>,
    pub opened: BTreeMap<OpId, Vec<u8>>,
    pub rejected: BTreeMap<OpId, Fail>,
    /// Packets for us that would not open: entry, author, reason.
    pub failures: Vec<(OpId, DeviceId, Fail)>,
}

impl<C: Carrier> Room<C> {
    pub fn new_device() -> (Self, CardOf<C>) {
        let signing = SigningKey::from_bytes(&aead::random());
        let carrier = C::new();
        let card = Card::new(&signing, 0, carrier.address());
        let room = Room {
            me: card.device,
            signing,
            carrier,
            room: None,
            next_seq: 0,
            card_version: 0,
            secrets: BTreeMap::new(),
            cards: BTreeMap::new(),
            nodes: BTreeMap::new(),
            heads: BTreeSet::new(),
            seats: BTreeMap::new(),
            keys: BTreeMap::new(),
            unreachable: BTreeSet::new(),
            my_last: None,
            waiting: BTreeMap::new(),
            locked: BTreeMap::new(),
            opened: BTreeMap::new(),
            rejected: BTreeMap::new(),
            failures: Vec::new(),
        };
        (room, card)
    }
    /// Says which room to follow. Comes from the invitation; entries of other rooms are refused.
    pub fn follow(&mut self, room: RoomId) {
        self.room = Some(room);
    }
    pub fn save(&self) -> Vec<u8> {
        bytes(self)
    }
    pub fn load(raw: &[u8]) -> Result<Self, Fail> {
        postcard::from_bytes(raw).map_err(|e| e.to_string())
    }

    // --- membership ---------------------------------------------------------------------

    /// Who is in, given a set of entries that contains everything its members depend on.
    ///
    /// * A removal beats an addition that had not seen it.
    /// * Whatever a removed device did without having seen its removal has no effect on
    ///   membership. That is what stops a backdated entry from getting anyone back in.
    /// * Only a more senior admin can remove a device (or it can leave), so removals never
    ///   cancel each other in a circle.
    fn seats_after(&self, set: &BTreeSet<OpId>) -> Seats {
        let mut ops: Vec<(OpId, &Node)> = set
            .iter()
            .map(|id| (*id, &self.nodes[id]))
            .filter(|(_, n)| !n.admits.is_empty() || !n.expels.is_empty())
            .collect();
        // Everything that can cancel an entry comes from someone more senior, or is the author's
        // own leaving; so going down the ranks settles each entry once.
        ops.sort_by_key(|(id, n)| {
            (!n.founding, n.rank, !n.expels.contains(&n.author), n.past.len(), *id)
        });
        let mut admits: BTreeMap<DeviceId, Vec<OpId>> = BTreeMap::new();
        let mut expels: BTreeMap<DeviceId, Vec<OpId>> = BTreeMap::new();
        for (id, n) in &ops {
            for (d, _) in &n.admits {
                admits.entry(*d).or_default().push(*id);
            }
            for d in &n.expels {
                expels.entry(*d).or_default().push(*id);
            }
        }
        let none = Vec::new();
        let admitting = |d: &DeviceId| admits.get(d).unwrap_or(&none).iter();
        let expelling = |d: &DeviceId| expels.get(d).unwrap_or(&none).iter();
        let holds = |x: &OpId, good: &BTreeSet<OpId>| {
            let n = &self.nodes[x];
            if n.founding {
                return true;
            }
            let leaving = n.expels.contains(&n.author);
            // Let in, in a way that still stands, before this entry…
            let seated = admitting(&n.author).any(|y| {
                n.past.contains(y)
                    && good.contains(y)
                    && self.nodes[y]
                        .admits
                        .iter()
                        .any(|(d, admin)| *d == n.author && (*admin || leaving))
                    && !expelling(&n.author).any(|r| {
                        good.contains(r) && n.past.contains(r) && !self.nodes[y].past.contains(r)
                    })
            });
            // …and not removed by anything this entry had not seen.
            seated
                && !expelling(&n.author).any(|r| {
                    r != x
                        && good.contains(r)
                        && !n.past.contains(r)
                        && !self.nodes[r].past.contains(x)
                        && !(leaving && self.nodes[r].author == n.author)
                })
        };
        let mut good = BTreeSet::new();
        for (id, _) in &ops {
            if holds(id, &good) {
                good.insert(*id);
            }
        }
        // Belt and braces: drop anything the pass let through that no longer stands.
        while let Some(bad) = good.iter().find(|id| !holds(id, &good)).copied() {
            good.remove(&bad);
        }
        let mut seats = Seats::new();
        for (id, n) in ops.iter().filter(|(id, _)| good.contains(id)) {
            for (i, (d, admin)) in n.admits.iter().enumerate() {
                let gone = expelling(d).any(|r| good.contains(r) && !n.past.contains(r));
                if !gone {
                    let seat = seats.entry(*d).or_default();
                    let rank = (n.past.len(), *id, i);
                    seat.rank = Some(seat.rank.map_or(rank, |r| r.min(rank)));
                    seat.admin |= admin;
                }
            }
        }
        seats
    }
    pub fn members(&self) -> BTreeSet<DeviceId> {
        self.seats.keys().copied().collect()
    }
    fn past_of(&self, deps: &[OpId]) -> BTreeSet<OpId> {
        let mut past: BTreeSet<OpId> = deps.iter().copied().collect();
        for d in deps {
            past.extend(self.nodes[d].past.iter().copied());
        }
        past
    }
    fn seats_at(&self, past: &BTreeSet<OpId>) -> Seats {
        if past.len() == self.nodes.len() { self.seats.clone() } else { self.seats_after(past) }
    }
    /// Members as the author of an entry with these deps saw them.
    pub fn members_at(&self, deps: &[OpId]) -> BTreeSet<DeviceId> {
        self.seats_at(&self.past_of(deps)).into_keys().collect()
    }
    /// Had an author with these deps seen that entry?
    pub fn had_seen(&self, deps: &[OpId], entry: &OpId) -> bool {
        self.past_of(deps).contains(entry)
    }
    pub fn may_remove(&self, who: &DeviceId) -> bool {
        Self::outranks(&self.seats, &self.me, who)
    }
    fn outranks(seats: &Seats, by: &DeviceId, who: &DeviceId) -> bool {
        match (seats.get(by), seats.get(who)) {
            (Some(b), Some(w)) => by == who || (b.admin && b.rank < w.rank),
            _ => false,
        }
    }
    /// Written by someone since removed, who had not seen (or claims not to have seen) it.
    pub fn is_late(&self, entry: &EntryOf<C>) -> bool {
        !self.seats.contains_key(&entry.author)
    }

    // --- keys ---------------------------------------------------------------------------

    fn has(&self, info: &KeyInfo, d: &DeviceId) -> bool {
        let none = BTreeSet::new();
        let lacking = info.lacking.get(d).unwrap_or(&none);
        info.claims.iter().any(|(x, claim)| {
            claim.who.contains(d) && !lacking.iter().any(|c| self.nodes[c].past.contains(x))
        })
    }
    /// Safe: nobody outside was ever given it. Useful: no member says they lack it.
    fn sealing_key(&self) -> Option<KeyId> {
        self.keys
            .iter()
            .filter(|(id, k)| {
                self.secrets.contains_key(id)
                    && k.given().all(|d| self.seats.contains_key(d))
                    && self.seats.keys().all(|d| self.unreachable.contains(d) || self.has(k, d))
            })
            .max_by_key(|(id, k)| (k.depth(), **id))
            .map(|(id, _)| *id)
    }
    pub fn needs_rotation(&self) -> bool {
        self.sealing_key().is_none()
    }
    pub fn key_ids(&self) -> BTreeSet<KeyId> {
        self.secrets.keys().copied().collect()
    }
    pub fn key_holders(&self, key: &KeyId) -> BTreeSet<DeviceId> {
        let Some(info) = self.keys.get(key) else { return BTreeSet::new() };
        info.given().filter(|d| self.has(info, d)).copied().collect()
    }
    pub fn try_open(&self, e: &EntryOf<C>) -> Option<Vec<u8>> {
        let Body::Sealed { key, nonce, text } = &e.body else { return None };
        aead::open(&self.secrets.get(key)?.0, nonce, &e.context(), text)
    }

    // --- local changes ------------------------------------------------------------------

    pub fn create(
        &mut self,
        mut others: Vec<CardOf<C>>,
        mut admins: Vec<DeviceId>,
    ) -> Result<EntryOf<C>, Fail> {
        if self.room.is_some() {
            return Err("already in a room".into());
        }
        others.insert(0, self.my_card());
        admins.insert(0, self.me);
        let salt = aead::random();
        self.room = Some(room_id(&self.me, &salt, &others, &admins));
        let to = others.iter().map(|c| c.device).collect();
        self.learn(&others);
        self.new_key(Change::Create { salt, cards: others, admins }, to)
    }
    /// Lets devices in and hands them every key we hold, so they can read history.
    pub fn add(&mut self, cards: Vec<CardOf<C>>, admin: bool) -> Result<EntryOf<C>, Fail> {
        self.learn(&cards);
        let to: Vec<DeviceId> = cards.iter().map(|c| c.device).collect();
        self.hand_over(Change::Add { cards, admin }, &to, self.key_ids())
    }
    /// Removes devices and gives everybody else a new key, in one entry.
    pub fn remove(&mut self, who: Vec<DeviceId>) -> Result<EntryOf<C>, Fail> {
        if !who.iter().all(|d| self.may_remove(d)) {
            return Err("not allowed".into());
        }
        let to = self.members().into_iter().filter(|d| !who.contains(d)).collect();
        self.new_key(Change::Remove(who), to)
    }
    pub fn rotate(&mut self) -> Result<EntryOf<C>, Fail> {
        self.new_key(Change::Rotate, self.members())
    }
    /// Publishes a fresh address. Call `carrier.forget_old()` once peers have had time to see it.
    pub fn refresh(&mut self) -> Result<EntryOf<C>, Fail> {
        self.carrier.refresh();
        self.card_version += 1;
        let card = self.my_card();
        self.learn(std::slice::from_ref(&card));
        self.commit(Change::NewCard(card), vec![], vec![])
    }
    /// Seals a message, first changing the key if none is safe. Returns 1 or 2 entries, in order.
    pub fn seal(&mut self, text: &[u8]) -> Result<Vec<EntryOf<C>>, Fail> {
        let mut out = Vec::new();
        if self.needs_rotation() {
            out.push(self.rotate()?);
        }
        let key = self.sealing_key().ok_or("no safe key")?;
        out.push(self.seal_with(key, text)?);
        Ok(out)
    }
    pub fn seal_with(&mut self, key: KeyId, text: &[u8]) -> Result<EntryOf<C>, Fail> {
        let secret = self.secrets.get(&key).ok_or("unknown key")?.clone();
        let nonce = aead::random();
        let mut e = self.entry(Body::Sealed { key, nonce, text: vec![] })?;
        let sealed = aead::seal(&secret.0, &nonce, &e.context(), text);
        if let Body::Sealed { text, .. } = &mut e.body {
            *text = sealed;
        }
        self.opened.insert(e.id(), text.to_vec());
        Ok(e)
    }
    /// What should be sent so that everybody can read everything: a notice of keys we were
    /// promised but lack, and keys we hold that a member lacks.
    pub fn repair(&mut self) -> Result<Vec<EntryOf<C>>, Fail> {
        let mut out = Vec::new();
        if !self.seats.contains_key(&self.me) {
            return Ok(out);
        }
        let wanted: BTreeSet<KeyId> = self
            .locked
            .values()
            .filter_map(|e| match &e.body {
                Body::Sealed { key, .. } => Some(*key),
                _ => None,
            })
            .filter(|k| !self.secrets.contains_key(k))
            .filter(|k| self.keys.get(k).is_some_and(|i| self.has(i, &self.me)))
            .collect();
        if !wanted.is_empty() {
            out.push(self.commit(Change::Missing, wanted.into_iter().collect(), vec![])?);
        }
        for d in self.members() {
            let lacks: BTreeSet<KeyId> = self
                .keys
                .iter()
                .filter(|(id, k)| self.secrets.contains_key(id) && !self.has(k, &d))
                .map(|(id, _)| *id)
                .collect();
            if d != self.me && !lacks.is_empty() && !self.unreachable.contains(&d) {
                // A bad address is remembered; the others still get theirs.
                out.extend(self.hand_over(Change::Forward, &[d], lacks));
            }
        }
        Ok(out)
    }

    fn my_card(&self) -> CardOf<C> {
        Card::new(&self.signing, self.card_version, self.carrier.address())
    }
    fn learn(&mut self, cards: &[CardOf<C>]) {
        for c in cards.iter().filter(|c| c.verify()) {
            // Highest version wins; the bytes break a tie, so everybody picks the same one.
            let order = |c: &CardOf<C>| (c.version, bytes(c));
            if self.cards.get(&c.device).is_none_or(|old| order(old) < order(c)) {
                self.unreachable.remove(&c.device);
                self.cards.insert(c.device, c.clone());
            }
        }
    }
    fn entry(&mut self, body: Body<C::Address, C::Packet>) -> Result<EntryOf<C>, Fail> {
        let e = Entry {
            room: self.room.ok_or("not in a room")?,
            author: self.me,
            seq: self.next_seq,
            deps: self.deps(),
            body,
        };
        self.next_seq += 1;
        Ok(e)
    }
    /// The latest entries we have seen. Someone can flood the log with loose ends; then the ones
    /// that matter come first, and our own last entry always does.
    fn deps(&self) -> Vec<OpId> {
        let mut heads: Vec<OpId> = self.heads.iter().copied().collect();
        if heads.len() > MAX_DEPS {
            heads.sort_by_key(|h| {
                let n = &self.nodes[h];
                let inert = n.admits.is_empty() && n.expels.is_empty();
                (!self.seats.contains_key(&n.author), inert, *h)
            });
            heads.truncate(MAX_DEPS - 1);
            heads.extend(self.my_last);
            heads.sort();
            heads.dedup();
        }
        heads
    }
    fn new_key(
        &mut self,
        change: Change<C::Address>,
        to: BTreeSet<DeviceId>,
    ) -> Result<EntryOf<C>, Fail> {
        let room = self.room.ok_or("not in a room")?;
        let key = RoomKey::random();
        let id = key.id(&room);
        let to: Vec<DeviceId> =
            to.into_iter().filter(|d| C::CAN_SEND_TO_SELF || *d != self.me).collect();
        self.secrets.insert(id, key);
        let done = self.commit(change, vec![id], to);
        if done.is_err() {
            self.secrets.remove(&id);
        }
        done
    }
    fn hand_over(
        &mut self,
        change: Change<C::Address>,
        to: &[DeviceId],
        keys: BTreeSet<KeyId>,
    ) -> Result<EntryOf<C>, Fail> {
        self.commit(change, keys.into_iter().collect(), to.to_vec())
    }
    /// Builds an entry, sends the keys along, checks it by the rules others will use, records it.
    fn commit(
        &mut self,
        change: Change<C::Address>,
        keys: Vec<KeyId>,
        to: Vec<DeviceId>,
    ) -> Result<EntryOf<C>, Fail> {
        let mut e = self.entry(Body::Control {
            change,
            keys: keys.clone(),
            proofs: vec![],
            packets: vec![],
        })?;
        self.check_shape(&e, false)?;
        self.admit(&e)?;
        let context = e.context();
        let made = keys.iter().filter_map(|k| Some(self.secrets.get(k)?.proof(&context))).collect();
        let mut plain = zeroize::Zeroizing::new(Vec::with_capacity(keys.len() * 32));
        if !to.is_empty() {
            for k in &keys {
                plain.extend_from_slice(&self.secrets.get(k).ok_or("we lack that key")?.0);
            }
        }
        let mut sent = Vec::new();
        let mut why = None;
        let wanted = to.len();
        for d in to {
            let card = self.cards.get(&d).ok_or_else(|| format!("no address for {d:?}"))?;
            let info = packet_info(&context, &self.me, &d);
            match self.carrier.send(d, &card.address, &info, &plain) {
                Ok(p) => sent.push((d, p)),
                // One bad address must not stop everybody else from getting the key.
                Err(e) => {
                    self.unreachable.insert(d);
                    why = Some(e);
                }
            }
        }
        if let Body::Control { change, packets, proofs, .. } = &mut e.body {
            let all_needed = matches!(change, Change::Add { .. } | Change::Forward);
            if let (true, Some(why)) = (all_needed && sent.len() < wanted, why) {
                return Err(why);
            }
            *packets = sent;
            if !matches!(change, Change::Missing) {
                *proofs = made;
            }
        }
        let node = self.admit(&e)?;
        self.record(e.id(), &e, node);
        Ok(e)
    }

    // --- incoming -----------------------------------------------------------------------

    /// Checks that need nothing but the entry itself.
    fn check_shape(&self, e: &EntryOf<C>, sent: bool) -> Result<(), Fail> {
        let ok = |good: bool, what: &str| if good { Ok(()) } else { Err(what.to_string()) };
        ok(self.room == Some(e.room), "another room")?;
        ok(e.seq < u64::MAX, "sequence number out of range")?;
        ok(e.deps.len() <= MAX_DEPS && e.deps.is_sorted_by(|a, b| a < b), "bad deps")?;
        let Body::Control { change, keys, proofs, packets } = &e.body else {
            return ok(!e.deps.is_empty(), "message before the room exists");
        };
        ok(packets.len() <= MAX_DEVICES && keys.len() <= MAX_KEYS, "too large")?;
        ok(unique(keys.iter()) && unique(packets.iter().map(|p| p.0)), "repeated item")?;
        let proofs_due = if matches!(change, Change::Missing) { 0 } else { keys.len() };
        ok(!sent || proofs.len() == proofs_due, "wrong number of proofs")?;
        let only = |who: &[DeviceId]| packets.iter().all(|(d, _)| who.contains(d));
        let devices = |cards: &[CardOf<C>]| cards.iter().map(|c| c.device).collect::<Vec<_>>();
        let good_cards = |cards: &[CardOf<C>]| {
            (1..=MAX_DEVICES).contains(&cards.len())
                && unique(cards.iter().map(|c| c.device))
                && cards.iter().all(|c| c.verify())
        };
        let founding = matches!(change, Change::Create { .. });
        ok(founding == e.deps.is_empty(), "only the first entry has no deps")?;
        match change {
            Change::Create { salt, cards, admins } => {
                ok(e.room == room_id(&e.author, salt, cards, admins), "not this room's founder")?;
                let who = devices(cards);
                ok(keys.len() == 1 && only(&who), "bad keys")?;
                ok(who.first() == Some(&e.author), "founder must come first")?;
                ok(unique(admins.iter()) && admins.iter().all(|a| who.contains(a)), "bad admins")?;
                ok(good_cards(cards), "bad card")
            }
            Change::Add { cards, .. } => {
                ok(only(&devices(cards)), "bad packets")?;
                ok(good_cards(cards), "bad card")
            }
            Change::Remove(who) => {
                ok(!who.is_empty() && who.len() <= MAX_DEVICES && unique(who.iter()), "bad list")?;
                ok(keys.len() == 1 && !packets.iter().any(|p| who.contains(&p.0)), "bad keys")
            }
            Change::Rotate => ok(keys.len() == 1, "bad keys"),
            Change::Forward => ok(!keys.is_empty() && (!sent || !packets.is_empty()), "bad keys"),
            Change::NewCard(card) => {
                ok(keys.is_empty() && packets.is_empty(), "bad keys")?;
                ok(card.device == e.author && card.verify(), "bad card")
            }
            Change::Missing => ok(!keys.is_empty() && packets.is_empty(), "bad keys"),
        }
    }
    /// Checks against what the author had seen: were they allowed to do this then?
    fn admit(&self, e: &EntryOf<C>) -> Result<Node, Fail> {
        let past = self.past_of(&e.deps);
        let mut node = Node {
            past,
            author: e.author,
            rank: (0, OpId([0; 32]), 0),
            founding: false,
            admits: vec![],
            expels: vec![],
        };
        let Body::Control { change, packets, .. } = &e.body else {
            return Err("not a change".into());
        };
        if let Change::Create { cards, admins, .. } = change {
            node.founding = true;
            node.admits = cards.iter().map(|c| (c.device, admins.contains(&c.device))).collect();
            return Ok(node);
        }
        let seats = self.seats_at(&node.past);
        let seat = seats.get(&e.author).ok_or("author was not a member")?;
        node.rank = seat.rank.expect("members have a rank");
        match change {
            Change::Add { cards, admin } => {
                if !seat.admin {
                    return Err("author was not an admin".into());
                }
                if cards.iter().any(|c| seats.contains_key(&c.device)) {
                    return Err("already a member".into());
                }
                node.admits = cards.iter().map(|c| (c.device, *admin)).collect();
            }
            Change::Remove(who) => {
                if !who.iter().all(|d| Self::outranks(&seats, &e.author, d)) {
                    return Err("author may not remove them".into());
                }
                node.expels = who.clone();
            }
            _ => {}
        }
        let known = |d: &DeviceId| seats.contains_key(d) || node.admits.iter().any(|(a, _)| a == d);
        if !packets.iter().all(|(d, _)| known(d)) {
            return Err("key sent to an outsider".into());
        }
        Ok(node)
    }
    fn record(&mut self, id: OpId, e: &EntryOf<C>, node: Node) {
        let Body::Control { change, keys, proofs, packets } = &e.body else { return };
        let context = e.context();
        for (i, k) in keys.iter().enumerate() {
            let info = self.keys.entry(*k).or_default();
            if matches!(change, Change::Missing) {
                info.lacking.entry(e.author).or_default().insert(id);
                continue;
            }
            let who = packets.iter().map(|p| p.0).chain([e.author]).collect();
            let claim = Claim { who, context, proof: proofs[i], depth: node.past.len() };
            if self.secrets.get(k).is_none_or(|s| s.proof(&context) == claim.proof) {
                info.claims.insert(id, claim);
            }
        }
        match change {
            Change::Create { cards, .. } | Change::Add { cards, .. } => self.learn(cards),
            Change::NewCard(card) => self.learn(std::slice::from_ref(card)),
            Change::Missing => {
                self.carrier.restart((e.author != self.me).then_some(&e.author));
            }
            _ => {}
        }
        let changes_members = !node.admits.is_empty() || !node.expels.is_empty();
        self.heads.retain(|h| !node.past.contains(h));
        self.heads.insert(id);
        self.nodes.insert(id, node);
        if changes_members {
            self.seats = self.seats_after(&self.nodes.keys().copied().collect());
        }
        if e.author == self.me {
            self.next_seq = self.next_seq.max(e.seq + 1);
            self.my_last = Some(id);
        }
    }

    /// Takes an entry in any order, any number of times. Returns newly opened messages.
    pub fn receive(&mut self, entry: EntryOf<C>) -> Vec<(OpId, Vec<u8>)> {
        let id = entry.id();
        let known = self.nodes.contains_key(&id)
            || self.waiting.contains_key(&id)
            || self.locked.contains_key(&id)
            || self.opened.contains_key(&id)
            || self.rejected.contains_key(&id);
        if known {
            return vec![];
        }
        if let Err(why) = self.check_shape(&entry, true) {
            self.rejected.insert(id, why);
            return vec![];
        }
        let ready = |s: &Self, e: &EntryOf<C>| e.deps.iter().all(|d| s.nodes.contains_key(d));
        // The usual case: a message whose past we know.
        if matches!(entry.body, Body::Sealed { .. }) && ready(self, &entry) {
            self.take_message(id, entry);
            return self.unlock(Some(id));
        }
        self.waiting.insert(id, entry);
        loop {
            let doomed =
                |s: &Self, e: &EntryOf<C>| e.deps.iter().any(|d| s.rejected.contains_key(d));
            let next = self.waiting.iter().find(|(_, e)| ready(self, e) || doomed(self, e));
            let Some(id) = next.map(|(id, _)| *id) else { break };
            let e = self.waiting.remove(&id).expect("just found");
            if doomed(self, &e) {
                self.rejected.insert(id, "follows a rejected entry".into());
            } else if matches!(e.body, Body::Sealed { .. }) {
                self.take_message(id, e);
            } else {
                match self.admit(&e) {
                    Ok(node) => {
                        self.take_keys(id, &e);
                        self.record(id, &e, node);
                    }
                    Err(why) => {
                        self.rejected.insert(id, why);
                    }
                }
            }
        }
        self.unlock(None)
    }
    fn take_message(&mut self, id: OpId, e: EntryOf<C>) {
        if self.seats_at(&self.past_of(&e.deps)).contains_key(&e.author) {
            if e.author == self.me {
                self.next_seq = self.next_seq.max(e.seq + 1);
            }
            self.locked.insert(id, e);
        } else {
            self.rejected.insert(id, "author was not a member".into());
        }
    }
    fn take_keys(&mut self, id: OpId, e: &EntryOf<C>) {
        let Body::Control { keys, packets, .. } = &e.body else { return };
        let Some((_, packet)) = packets.iter().find(|(d, _)| *d == self.me) else { return };
        let info = packet_info(&e.context(), &e.author, &self.me);
        let got = self.carrier.open(e.author, &info, packet).and_then(|plain| {
            let plain = zeroize::Zeroizing::new(plain);
            if plain.len() != keys.len() * 32 {
                return Err("wrong number of keys".into());
            }
            let found: Vec<RoomKey> =
                plain.chunks_exact(32).map(|c| RoomKey(c.try_into().expect("32 bytes"))).collect();
            if found.iter().zip(keys).all(|(s, k)| s.id(&e.room) == *k) {
                Ok(found)
            } else {
                Err("key does not match its id".to_string())
            }
        });
        match got {
            Ok(found) => {
                for (k, secret) in keys.iter().zip(found) {
                    // Now we can tell true claims about this key from false ones.
                    if let Some(info) = self.keys.get_mut(k) {
                        info.claims.retain(|_, c| secret.proof(&c.context) == c.proof);
                    }
                    self.secrets.insert(*k, secret);
                }
            }
            Err(why) => self.failures.push((id, e.author, why)),
        }
    }
    fn unlock(&mut self, only: Option<OpId>) -> Vec<(OpId, Vec<u8>)> {
        let ids: Vec<OpId> = match only {
            Some(id) => vec![id],
            None => self.locked.keys().copied().collect(),
        };
        let mut out = Vec::new();
        for id in ids {
            let Some(e) = self.locked.get(&id) else { continue };
            if let Some(text) = self.try_open(e) {
                self.locked.remove(&id);
                self.opened.insert(id, text.clone());
                out.push((id, text));
            }
        }
        out
    }
    pub fn locked_count(&self) -> usize {
        self.locked.len()
    }
    pub fn pending_count(&self) -> usize {
        self.waiting.len()
    }
    pub fn room_id(&self) -> Option<RoomId> {
        self.room
    }
}

/// For the trial: the room keys an attacker gets from a recorded log and a stolen carrier.
pub fn keys_from_log<C: Carrier>(
    carrier: &mut C,
    me: DeviceId,
    log: &[EntryOf<C>],
) -> BTreeSet<KeyId> {
    let mut out = BTreeSet::new();
    for e in log {
        let Body::Control { keys, packets, .. } = &e.body else { continue };
        if let Some((_, p)) = packets.iter().find(|(d, _)| *d == me) {
            let info = packet_info(&e.context(), &e.author, &me);
            if carrier.open(e.author, &info, p).is_ok() {
                out.extend(keys.iter().copied());
            }
        }
    }
    out
}
