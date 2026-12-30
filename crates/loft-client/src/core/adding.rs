//! Adding a device with a code: what `loft_people::adding` decides, joined with the network, the
//! store and the person's answers.
//!
//! The device that is in already says yes. The new device asks its person too, unless they scanned
//! or pasted the code of the other device there: else someone who saw the code of a new device
//! could take that device into their own account.

use loft_people::{AddMessage, CODE_LIFE_MS, End, Met, Refusal, Scanned, Shown, Shows, Welcome};
use serde::{Deserialize, Serialize};

use super::*;

/// Everything about adding a device that is under way.
#[derive(Default)]
pub(super) struct Adds {
    shown: Option<Shown>,
    /// Codes from before, so that a late device hears what happened to its code.
    spent: Vec<Shown>,
    scanned: Option<Scanned>,
    /// The person took the code from the other device by hand.
    sure: bool,
    /// What the other devices will call this one.
    label: String,
    /// On the device that is in: who wants to come in.
    letting: Option<Met>,
    /// On the new device: who will let it in.
    joining: Option<Joining>,
    /// Since when it stands as it does now.
    since: u64,
    state: AddState,
}

/// Kept so that a new device that was closed in the middle finds its way in.
#[derive(Serialize, Deserialize)]
struct Joining {
    by: End,
    words: [String; 3],
    /// The person said on this device that the words are the same.
    sure: bool,
}

/// The other device answers within this time, or something is wrong.
const ANSWER_MS: u64 = 40_000;
/// Between the two halves of a greeting.
const REVEAL_MS: u64 = 15_000;
const MAX_SPENT: usize = 5;

const ALREADY_IN: &str =
    "You already use loft on this device. Scan this code with the device that you want to add.";
const BOTH_NEW: &str =
    "This is the code of a new device too. Scan it with a device where you already use loft.";
const ITSELF: &str = "This is the code of this device. Use it on the other one.";
const NOT_A_CODE: &str = "This is not a code for adding a device.";
const UNREACHABLE: &str =
    "loft could not reach your other device. Keep loft open there, then try again.";
const NO_ANSWER: &str = "Your other device does not answer. Open loft there again, so that it gets the newest version. Then try again.";
const GONE: &str = "This code is too old. Show a new one on the other device.";
const USED: &str = "This code was already used. If you did not do that yourself, say no on the other device. Then show a new code there.";
const DECLINED: &str = "Your other device said no. Nothing was added.";
const SAID_NO: &str = "You said no, so nothing was added.";
const WAITED: &str = "Nobody said yes for 10 minutes, so nothing was added.";
const TOO_MANY: &str = "You have too many devices, or this one was removed before.";

impl Adds {
    pub fn load(map: &BTreeMap<Vec<u8>, Vec<u8>>) -> Self {
        let joining: Option<Joining> = map.get(rows::JOINING).and_then(|v| rows::decode(v));
        let state = joining.as_ref().map(Joining::state).unwrap_or_default();
        Self { joining, state, ..Self::default() }
    }

    pub fn state(&self) -> AddState {
        self.state.clone()
    }

    /// Whom to stay connected to.
    pub fn wanted(&self) -> impl Iterator<Item = ConnectionKey> {
        let keys = [
            self.scanned.as_ref().map(|s| s.link.at),
            self.joining.as_ref().map(|j| j.by.connection),
            self.letting.as_ref().map(|met| met.other.connection),
        ];
        keys.into_iter().flatten().map(ConnectionKey)
    }

    fn retire(&mut self) {
        if let Some(shown) = self.shown.take() {
            self.spent.push(shown);
            if self.spent.len() > MAX_SPENT {
                self.spent.remove(0);
            }
        }
    }
}

impl Joining {
    fn state(&self) -> AddState {
        AddState::Compare { words: self.words.clone(), new_device: None, sure: self.sure }
    }
}

impl Core {
    fn end(&self) -> End {
        End { device: self.device.device(), connection: self.keys.connection().public().0 }
    }

    /// How this device describes itself, if it is the new one.
    fn as_new(&self) -> Option<ListedDevice> {
        self.me.is_none().then(|| self.listed_device(self.adds.label.clone()))
    }

    fn turn(&mut self, state: AddState) {
        self.adds.since = self.now;
        self.adds.state = state;
    }

    fn tell_add(&mut self, to: DeviceId, message: &AddMessage) {
        if let Some(bytes) = message.to_bytes() {
            self.send(to, Wire::AddDevice(bytes));
        }
    }

    pub(super) fn show_add_code(&mut self, label: String) {
        if self.adds.letting.is_some() || self.adds.joining.is_some() {
            return;
        }
        self.adds.scanned = None;
        self.adds.label = label;
        self.new_code();
    }

    fn new_code(&mut self) {
        self.adds.retire();
        let shown = Shown::new(self.end(), self.as_new(), [random(), random()], self.now);
        let url = Link::Add(shown.link.clone()).to_url(&self.config.site);
        self.adds.shown = Some(shown);
        self.turn(AddState::Code(url));
    }

    /// `sure`: the person scanned or pasted it here, so they know where it comes from.
    pub(super) fn use_add_link(&mut self, text: &str, label: String, sure: bool) {
        if self.adds.letting.is_some() || self.adds.joining.is_some() {
            return;
        }
        let ended = |why: &str| AddState::Ended(why.into());
        let link = match Link::parse(text) {
            Some(Link::Add(link)) => link,
            _ => return self.turn(ended(NOT_A_CODE)),
        };
        if link.at == self.end().connection {
            return self.turn(ended(ITSELF));
        }
        match (link.shows, &self.me) {
            (Shows::Old, Some(_)) => return self.turn(ended(ALREADY_IN)),
            (Shows::New, None) => return self.turn(ended(BOTH_NEW)),
            _ => {}
        }
        self.adds.retire();
        self.adds.label = label;
        self.adds.sure = sure;
        self.adds.scanned = Some(Scanned::new(link, self.end(), self.as_new(), random()));
        self.turn(AddState::Waiting);
        for (device, key) in self.peers.iter().map(|(d, p)| (*d, p.key)).collect::<Vec<_>>() {
            self.add_connected(device, key);
        }
    }

    pub(super) fn add_connected(&mut self, device: DeviceId, key: ConnectionKey) {
        let end = End { device, connection: key.0 };
        let ask = self.adds.scanned.as_ref().filter(|s| s.link.at == key.0).map(|s| s.ask(end));
        // After a restart only this is left.
        let again = self.adds.joining.as_ref().is_some_and(|joining| joining.by == end);
        if let Some(message) = ask.or(again.then_some(AddMessage::Again)) {
            self.tell_add(device, &message);
        }
    }

    pub(super) fn add_message(&mut self, from: DeviceId, bytes: &[u8]) {
        let Some(key) = self.peers.get(&from).map(|p| p.key.0) else { return };
        let end = End { device: from, connection: key };
        match AddMessage::from_bytes(bytes) {
            Some(AddMessage::Ask { proof, commitment, new }) => {
                let fresh = self.adds.shown.as_ref().is_some_and(|shown| !shown.is_used());
                let answer = self
                    .adds
                    .shown
                    .as_mut()
                    .and_then(|shown| shown.asked(end, proof, commitment, &new))
                    .or_else(|| {
                        let spent = self.adds.spent.iter().find(|shown| shown.knows(end, proof))?;
                        Some(Err(if spent.is_used() { Refusal::Used } else { Refusal::Gone }))
                    })
                    .unwrap_or(Err(Refusal::Gone));
                if fresh && answer.is_ok() {
                    self.adds.since = self.now;
                }
                self.tell_add(from, &answer.unwrap_or_else(AddMessage::Refused));
            }
            Some(AddMessage::Answer { random, new }) => {
                let met = self.adds.scanned.as_mut().and_then(|s| s.answered(end, random, &new));
                if let Some((reveal, met)) = met {
                    self.tell_add(from, &reveal);
                    self.met(met);
                }
            }
            Some(AddMessage::Reveal { random }) => {
                if let Some(met) = self.adds.shown.as_ref().and_then(|s| s.revealed(end, random)) {
                    self.adds.sure = false;
                    self.met(met);
                }
            }
            Some(AddMessage::Welcome(welcome)) => self.welcomed(end, *welcome),
            Some(AddMessage::Again) => self.answer_again(end),
            Some(AddMessage::Refused(why)) => self.refused(end, why),
            // From a newer loft.
            None => {}
        }
    }

    /// Both sides have the words.
    fn met(&mut self, met: Met) {
        if self.adds.letting.is_some() || self.adds.joining.is_some() {
            return;
        }
        if self.me.is_some() {
            let new_device = Some(short(&met.new.label, 24, 100));
            self.turn(AddState::Compare { words: met.words.clone(), new_device, sure: false });
            self.adds.letting = Some(met);
        } else {
            let joining = Joining { by: met.other, words: met.words, sure: self.adds.sure };
            self.put(rows::JOINING, &joining);
            self.turn(joining.state());
            self.adds.joining = Some(joining);
        }
    }

    pub(super) fn answer_adding(&mut self, yes: bool) {
        if let Some(met) = self.adds.letting.take() {
            let to = met.other.device;
            if !yes {
                self.tell_add(to, &AddMessage::Refused(Refusal::Declined));
                return self.end_adding(AddState::Ended(SAID_NO.into()));
            }
            self.let_in(met);
        } else if let Some(mut joining) = self.adds.joining.take() {
            let to = joining.by.device;
            if !yes {
                self.tell_add(to, &AddMessage::Refused(Refusal::Declined));
                return self.end_adding(AddState::Ended(SAID_NO.into()));
            }
            joining.sure = true;
            self.put(rows::JOINING, &joining);
            self.turn(joining.state());
            self.adds.joining = Some(joining);
            // The other side may have said yes before.
            self.tell_add(to, &AddMessage::Again);
        }
    }

    /// Forgets everything that is under way.
    fn end_adding(&mut self, state: AddState) {
        if self.adds.joining.take().is_some() || matches!(self.adds.state, AddState::Compare { .. })
        {
            self.out.deletes.push(rows::JOINING.into());
        }
        self.adds.letting = None;
        self.adds.scanned = None;
        self.adds.retire();
        self.turn(state);
    }

    /// The person left the page.
    pub(super) fn stop_add_code(&mut self) {
        let letting = self.adds.letting.as_ref().map(|met| met.other.device);
        let joining = self.adds.joining.as_ref().map(|joining| joining.by.device);
        if let Some(other) = letting.or(joining) {
            self.tell_add(other, &AddMessage::Refused(Refusal::Declined));
        }
        self.end_adding(AddState::None);
    }

    fn let_in(&mut self, met: Met) {
        let Some(me) = &mut self.me else { return };
        let (new, end) = (met.new.device, met.other);
        // It may be in from an earlier attempt that stopped halfway.
        let known = me.list.open().is_some_and(|list| list.contains(new));
        let list = if known { Some(me.list.clone()) } else { me.list.add(met.new, &self.device) };
        let Some(list) = list else {
            self.tell_add(end.device, &AddMessage::Refused(Refusal::Declined));
            return self.end_adding(AddState::Ended(TOO_MANY.into()));
        };
        me.list = list;
        self.save_me();
        self.welcome(end);
        self.end_adding(AddState::Added);
    }

    fn welcome(&mut self, new: End) {
        // From now on it is one of the person's devices, and `upkeep` gives it every room key.
        self.hints.insert(new.device, ConnectionKey(new.connection));
        self.out.puts.push((rows::HINTS.into(), rows::encode(&self.hints)));
        let Some(me) = &self.me else { return };
        let own = me.list.open().map(|list| list.devices).unwrap_or_default();
        let here = self.end();
        let others = self.hints.iter().map(|(device, key)| (*device, key.0));
        let welcome = Welcome {
            person: me.person,
            list: me.list.clone(),
            list_box: me.list_box.clone(),
            attics: self.attics.known.iter().map(|key| key.0).collect(),
            own_attics: self.own_attics.iter().map(|key| key.0).collect(),
            peers: [(here.device, here.connection)]
                .into_iter()
                .chain(others.filter(|(device, _)| {
                    *device != new.device && own.iter().any(|d| d.device == *device)
                }))
                .collect(),
        };
        self.tell_add(new.device, &AddMessage::Welcome(Box::new(welcome)));
    }

    /// A new device that missed the welcome. It is in the list, and the connection proves that it
    /// is that device.
    fn answer_again(&mut self, new: End) {
        let listed = self.me.as_ref().and_then(|me| me.list.open());
        if listed.is_some_and(|list| list.contains(new.device)) {
            self.welcome(new);
            // The person was asked once more about a device that is in from an earlier attempt.
            if self.adds.letting.as_ref().is_some_and(|met| met.other == new) {
                self.end_adding(AddState::Added);
            }
        } else if self.adds.letting.as_ref().is_none_or(|met| met.other != new) {
            self.tell_add(new.device, &AddMessage::Refused(Refusal::Gone));
        }
    }

    fn welcomed(&mut self, from: End, welcome: Welcome) {
        let expected = self.adds.joining.as_ref().is_some_and(|j| j.by == from && j.sure);
        if !expected || self.me.is_some() {
            return;
        }
        let Some(list) = welcome.list.open() else { return };
        let mine = self.device.device();
        let right = list.person == welcome.person
            && list.contains(from.device)
            && list.devices.iter().any(|d| d.device == mine && d.seal_key == self.seal.public());
        if !right {
            return;
        }
        self.enter(Me {
            person: welcome.person,
            list: welcome.list,
            list_box: welcome.list_box,
            words: None,
            recovery: None,
        });
        let keys = |keys: Vec<[u8; 32]>| keys.into_iter().take(MAX_ATTICS).map(ConnectionKey);
        self.own_attics = keys(welcome.own_attics).collect();
        self.put(rows::OWN_ATTICS, &self.own_attics.clone());
        for (device, key) in welcome.peers.into_iter().take(loft_data::MAX_DEVICES) {
            if device != mine {
                self.hints.insert(device, ConnectionKey(key));
            }
        }
        self.out.puts.push((rows::HINTS.into(), rows::encode(&self.hints)));
        for attic in keys(welcome.attics) {
            self.learn_attic(attic);
        }
        self.end_adding(AddState::None);
        self.greet_all();
    }

    fn refused(&mut self, from: End, why: Refusal) {
        let adds = &self.adds;
        let theirs = adds.scanned.as_ref().is_some_and(|s| s.link.at == from.connection)
            || adds.joining.as_ref().is_some_and(|j| j.by == from)
            || adds.letting.as_ref().is_some_and(|met| met.other == from);
        if theirs {
            let text = match why {
                Refusal::Gone => GONE,
                Refusal::Used => USED,
                Refusal::Declined => DECLINED,
            };
            self.end_adding(AddState::Ended(text.into()));
        }
    }

    pub(super) fn tick_adding(&mut self) {
        let waited = self.now.saturating_sub(self.adds.since);
        match &self.adds.state {
            AddState::Code(_) => {
                let used = self.adds.shown.as_ref().is_some_and(Shown::is_used);
                let made = self.adds.shown.as_ref().map_or(0, |shown| shown.made_at_ms);
                if self.now.saturating_sub(made) > CODE_LIFE_MS || (used && waited > REVEAL_MS) {
                    self.new_code();
                }
            }
            AddState::Waiting if waited > ANSWER_MS => {
                let at = self.adds.scanned.as_ref().map(|s| s.link.at);
                let here = self.peers.values().any(|peer| Some(peer.key.0) == at);
                let why = if here { NO_ANSWER } else { UNREACHABLE };
                self.end_adding(AddState::Ended(why.into()));
            }
            AddState::Compare { .. } if waited > CODE_LIFE_MS => {
                if let Some(met) = self.adds.letting.take() {
                    self.tell_add(met.other.device, &AddMessage::Refused(Refusal::Gone));
                    self.end_adding(AddState::Ended(WAITED.into()));
                }
            }
            _ => {}
        }
    }
}
