use std::collections::BTreeMap;

use loft_data::{
    Control, DeviceId, DeviceList, Entry, PersonId, RoomId, SealKey, SignedDeviceList,
};

/// Who belongs to a room, read from its entries. Feed it each entry in the order of the log.
///
/// A removed device keeps its place as an author: refusing its entries here would split the log,
/// because others may have written after them. It is shut out where devices meet (`admits`), and by
/// a new room key. So the result does not depend on the order in which unrelated entries arrive.
#[derive(Clone, Debug, Default)]
pub struct Members {
    people: BTreeMap<PersonId, Member>,
}

#[derive(Clone, Debug)]
struct Member {
    newest: DeviceList,
    signed: SignedDeviceList,
    /// Everyone who was ever listed.
    devices: BTreeMap<DeviceId, SealKey>,
    /// Those of the newest list, and of others with the same number.
    current: BTreeMap<DeviceId, SealKey>,
}

impl Members {
    /// Whether the entry is allowed. If it is, its change is applied.
    pub fn allow(&mut self, entry: &Entry) -> bool {
        let header = entry.header();
        let control = Control::from_body(&header.body);
        if self.people.is_empty() {
            let Some(Control::Create(create)) = control else { return false };
            let lists: Option<Vec<_>> =
                create.members.iter().map(|m| Some((m.open()?, m.clone()))).collect();
            let Some(lists) = lists else { return false };
            let right_id = match lists.as_slice() {
                [(me, _)] => header.room == RoomId::own(me.person),
                [(a, _), (b, _)] => a.person != b.person && Some(header.room) == create.room(),
                _ => false,
            };
            let by_member = lists.iter().any(|(list, _)| list.contains(header.device));
            if !right_id || !by_member || header.seq != 0 || !header.after.is_empty() {
                return false;
            }
            for (list, signed) in lists {
                self.people.insert(list.person, Member::new(list, signed));
            }
            return true;
        }
        match control {
            Some(Control::Create(_)) => false,
            Some(Control::Devices(signed) | Control::Added(signed)) => {
                let Some(list) = signed.open() else { return false };
                let author_ok =
                    list.contains(header.device) || self.person_of(header.device).is_some();
                author_ok && self.learn(list, &signed)
            }
            _ => self.person_of(header.device).is_some(),
        }
    }

    /// `false` if the person is not a member or the list does not fit.
    fn learn(&mut self, list: DeviceList, signed: &SignedDeviceList) -> bool {
        let Some(member) = self.people.get_mut(&list.person) else { return false };
        if list.recovery != member.newest.recovery {
            return false;
        }
        for new in &list.devices {
            // A later certificate must not put another key under a device that is here.
            member.devices.entry(new.device).or_insert(new.seal_key);
        }
        if list.adds_to(&member.newest) {
            let before = member.newest.number;
            member.signed = member.signed.join(signed);
            member.newest = member.signed.open().unwrap_or_else(|| list.clone());
            if member.newest.number > before {
                member.current.clear();
            }
        }
        let same = (list.number == member.newest.number).then_some(&list.devices);
        for new in member.newest.devices.iter().chain(same.into_iter().flatten()) {
            // The first key that came for a device stays its key.
            if let Some(key) = member.devices.get(&new.device) {
                member.current.insert(new.device, *key);
            }
        }
        true
    }

    /// Whether `device`, which shows the list `shown`, belongs to `person` as far as this room
    /// knows. A removed device can still show the list from before.
    pub fn admits(&self, person: PersonId, device: DeviceId, shown: &SignedDeviceList) -> bool {
        self.people.get(&person).is_some_and(|member| !member.signed.shuts_out(device, shown))
    }

    /// Was it a device of a member, and is it no more?
    pub fn is_gone(&self, device: DeviceId) -> bool {
        self.people.values().any(|m| m.devices.contains_key(&device)) && !self.is_current(device)
    }

    fn is_current(&self, device: DeviceId) -> bool {
        self.people.values().any(|m| m.current.contains_key(&device))
    }

    /// Keys of devices that are gone. A key that someone here still uses is not among them,
    /// whatever a removed device claimed.
    pub fn gone_keys(&self) -> Vec<SealKey> {
        let current = self.seal_keys();
        let all = self.people.values().flat_map(|m| m.devices.values().copied());
        all.filter(|key| !current.contains(key)).collect()
    }

    /// Who wrote it. Also for a device that is gone.
    pub fn person_of(&self, device: DeviceId) -> Option<PersonId> {
        self.people.iter().find(|(_, m)| m.devices.contains_key(&device)).map(|(id, _)| *id)
    }

    pub fn people(&self) -> impl Iterator<Item = PersonId> + '_ {
        self.people.keys().copied()
    }

    pub fn contains(&self, person: PersonId) -> bool {
        self.people.contains_key(&person)
    }

    /// All authors of this person, with those that are gone.
    pub fn authors(&self, person: PersonId) -> impl Iterator<Item = DeviceId> + '_ {
        self.people.get(&person).into_iter().flat_map(|m| m.devices.keys().copied())
    }

    pub fn devices(&self, person: PersonId) -> impl Iterator<Item = DeviceId> + '_ {
        self.people.get(&person).into_iter().flat_map(|m| m.current.keys().copied())
    }

    pub fn list(&self, person: PersonId) -> Option<(&DeviceList, &SignedDeviceList)> {
        self.people.get(&person).map(|m| (&m.newest, &m.signed))
    }

    /// The devices and the recovery key of one member.
    pub fn seal_keys_of(&self, person: PersonId) -> Vec<SealKey> {
        let member = self.people.get(&person);
        member.into_iter().flat_map(Member::seal_keys).collect()
    }

    /// Everyone to whom a new room key must be sealed.
    pub fn seal_keys(&self) -> Vec<SealKey> {
        let mut keys: Vec<_> = self.people.values().flat_map(Member::seal_keys).collect();
        keys.sort();
        keys.dedup();
        keys
    }
}

impl Member {
    fn new(list: DeviceList, signed: SignedDeviceList) -> Self {
        let devices: BTreeMap<_, _> = list.devices.iter().map(|d| (d.device, d.seal_key)).collect();
        Self { newest: list, signed, current: devices.clone(), devices }
    }

    fn seal_keys(&self) -> impl Iterator<Item = SealKey> + '_ {
        self.current.values().copied().chain([self.newest.recovery])
    }
}

#[cfg(test)]
mod tests {
    use loft_data::{Body, Create, Header, ListedDevice, SecretKey};

    use super::*;

    fn key(n: u8) -> SecretKey {
        SecretKey::from_seed([n; 32])
    }

    fn list(person: u8, number: u64, devices: &[u8]) -> SignedDeviceList {
        let devices = devices
            .iter()
            .map(|n| ListedDevice {
                device: key(*n).device(),
                seal_key: SealKey([*n; 32]),
                label: String::new(),
            })
            .collect();
        let list = DeviceList {
            person: key(person).person(),
            number,
            recovery: SealKey([person; 32]),
            devices,
            removed: vec![],
        };
        list.sign(&key(person)).unwrap()
    }

    fn entry(device: u8, room: RoomId, seq: u64, body: Body) -> Entry {
        let previous = (seq > 0).then_some(loft_data::RecordHash([0; 32]));
        Header {
            room,
            device: key(device).device(),
            seq,
            previous,
            after: vec![],
            clock: seq,
            at_ms: 0,
            body,
        }
        .sign(&key(device))
        .unwrap()
    }

    fn control(device: u8, room: RoomId, seq: u64, control: Control) -> Entry {
        entry(device, room, seq, control.to_body().unwrap())
    }

    fn text() -> Body {
        Body { kind: Body::SEALED, data: vec![] }
    }

    /// Person 101 with device 1, person 102 with device 2.
    fn talk() -> (RoomId, Members) {
        let create =
            Create { random: [0; 32], members: vec![list(101, 1, &[1]), list(102, 1, &[2])] };
        let room = create.room().unwrap();
        let mut members = Members::default();
        assert!(members.allow(&control(1, room, 0, Control::Create(create))));
        (room, members)
    }

    #[test]
    fn only_members_write_and_there_is_one_beginning() {
        let (room, mut members) = talk();
        assert!(members.allow(&entry(2, room, 0, text())));
        assert!(!members.allow(&entry(3, room, 0, text())));
        let again =
            Create { random: [0; 32], members: vec![list(101, 1, &[1]), list(102, 1, &[2])] };
        assert!(!members.allow(&control(1, room, 1, Control::Create(again))));
        assert_eq!(members.seal_keys().len(), 4);
    }

    #[test]
    fn a_new_device_must_bring_a_list_from_its_person_first() {
        let (room, mut members) = talk();
        assert!(!members.allow(&entry(3, room, 0, text())));
        assert!(!members.allow(&control(3, room, 0, Control::Devices(list(103, 2, &[3])))));
        assert!(members.allow(&control(3, room, 0, Control::Devices(list(102, 2, &[2, 3])))));
        assert!(members.allow(&entry(3, room, 1, text())));
        assert_eq!(members.person_of(key(3).device()), Some(key(102).person()));
    }

    fn listed(n: u8) -> ListedDevice {
        ListedDevice { device: key(n).device(), seal_key: SealKey([n; 32]), label: String::new() }
    }

    #[test]
    fn devices_may_add_devices() {
        let (room, mut members) = talk();
        let base = list(102, 1, &[2]);
        let three = base.add(listed(3), &key(2)).unwrap();
        let four = base.add(listed(4), &key(2)).unwrap();
        // The old device can say it, and the new one too.
        assert!(members.allow(&control(2, room, 0, Control::Added(three))));
        assert!(!members.allow(&entry(4, room, 0, text())));
        assert!(members.allow(&control(4, room, 0, Control::Added(four))));
        assert!(members.allow(&entry(3, room, 0, text())));
        let (newest, _) = members.list(key(102).person()).unwrap();
        assert_eq!(newest.devices.len(), 3);
        // Someone from outside cannot add themselves, or a device of a person who is not here.
        let foreign = list(103, 1, &[5]).add(listed(6), &key(5)).unwrap();
        assert!(!members.allow(&control(6, room, 0, Control::Added(foreign))));
        assert_eq!(base.add(listed(6), &key(6)), None);
    }

    #[test]
    fn a_room_id_belongs_to_its_members() {
        let create =
            Create { random: [0; 32], members: vec![list(101, 1, &[1]), list(102, 1, &[2])] };
        let mut forged = create.clone();
        forged.members[1] = list(103, 1, &[3]);
        let room = create.room().unwrap();
        assert!(!Members::default().allow(&control(1, room, 0, Control::Create(forged))));
        assert!(!Members::default().allow(&control(3, room, 0, Control::Create(create))));
        assert!(!Members::default().allow(&entry(1, room, 0, text())));

        let own = Create { random: [0; 32], members: vec![list(101, 1, &[1])] };
        let mine = RoomId::own(key(101).person());
        assert!(Members::default().allow(&control(1, mine, 0, Control::Create(own.clone()))));
        assert!(!Members::default().allow(&control(
            1,
            RoomId::own(key(102).person()),
            0,
            Control::Create(own)
        )));
    }
}
