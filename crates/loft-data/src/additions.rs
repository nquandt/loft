//! Devices that other devices added. The words sign a list of devices, the root. Each device in it
//! may add more, with a certificate for each, and so may those. Only the words can remove a device
//! or change the recovery key.
//!
//! A certificate does not name a root, so it also counts under a later one, as long as its signer
//! is still listed. When the words remove a device, everything that hangs on that device alone goes
//! with it: whoever had it could have added devices of their own. The words can keep such a
//! device by naming it in the new root.

use serde::{Deserialize, Serialize};

use crate::{
    DeviceId, DeviceList, ListedDevice, MAX_DEVICES, PersonId, Purpose, SecretKey, Sig,
    SignedDeviceList, verify,
};

/// Stands where a root has its person, and is nobody's key. So no reader takes one for the other.
const MARK: [u8; 32] = *b"loft/1 a root and added devices\0";
/// More than any honest list has. A mailbox takes blobs of 16 KiB.
const MAX_BYTES: usize = 15 * 1024;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Addition {
    device: ListedDevice,
    by: DeviceId,
    sig: Sig,
}

/// What the signature in an `Addition` is over.
fn certificate(person: PersonId, device: &ListedDevice) -> Option<Vec<u8>> {
    postcard::to_allocvec(&(person, device)).ok()
}

/// A checked list, taken apart.
struct Parts {
    root: SignedDeviceList,
    /// In this order, each signer stands before what it added.
    additions: Vec<Addition>,
    list: DeviceList,
}

impl Parts {
    fn new(root: SignedDeviceList) -> Option<Self> {
        let list = root.open_root()?;
        Some(Self { root, additions: Vec::new(), list })
    }

    /// `false` if it does not belong here, or not yet: its signer may come later.
    fn add(&mut self, addition: &Addition) -> bool {
        let Addition { device, by, sig } = addition;
        let list = &mut self.list;
        let fits = list.contains(*by)
            && !list.contains(device.device)
            && !list.removed.contains(&device.device)
            && list.devices.len() < MAX_DEVICES
            && device.is_sound();
        let valid = fits
            && certificate(list.person, device)
                .is_some_and(|bytes| verify(&by.0, Purpose::AddDevice, &bytes, sig));
        if valid {
            list.devices.push(device.clone());
            self.additions.push(addition.clone());
        }
        valid
    }

    fn sign(self) -> Option<SignedDeviceList> {
        if self.additions.is_empty() {
            return Some(self.root);
        }
        // Its parts carry their own signatures.
        let bytes = postcard::to_allocvec(&(MARK, &self.root, &self.additions)).ok()?;
        (bytes.len() <= MAX_BYTES).then(|| SignedDeviceList::unsigned(bytes))
    }
}

impl SignedDeviceList {
    fn is_root(&self) -> bool {
        !self.bytes().starts_with(&MARK)
    }

    fn parts(&self) -> Option<Parts> {
        if self.is_root() {
            return Parts::new(self.clone());
        }
        if self.bytes().len() > MAX_BYTES {
            return None;
        }
        let (_, root, additions): ([u8; 32], SignedDeviceList, Vec<Addition>) =
            postcard::from_bytes(self.bytes()).ok()?;
        let mut parts = Parts::new(root)?;
        additions.iter().all(|addition| parts.add(addition)).then_some(parts)
    }

    /// The list with all devices, if everything in it is signed by someone who may.
    pub fn open(&self) -> Option<DeviceList> {
        self.parts().map(|parts| parts.list)
    }

    /// The part that the words signed.
    pub fn root(&self) -> Option<SignedDeviceList> {
        if self.is_root() { Some(self.clone()) } else { self.parts().map(|parts| parts.root) }
    }

    /// The smallest list with this device. Versions of loft before the additions can read only a
    /// root, so a device that stands there shows no more than that to others.
    pub fn for_device(&self, device: DeviceId) -> SignedDeviceList {
        self.root()
            .filter(|root| root.open_root().is_some_and(|list| list.contains(device)))
            .unwrap_or_else(|| self.clone())
    }

    /// Adds a device. `None` if `key` belongs to no listed device, the new one was removed before
    /// or is listed already, or there are too many.
    pub fn add(&self, device: ListedDevice, key: &SecretKey) -> Option<SignedDeviceList> {
        let mut parts = self.parts()?;
        let sig = key.sign(Purpose::AddDevice, &certificate(parts.list.person, &device)?);
        parts.add(&Addition { device, by: key.device(), sig }).then(|| parts.sign())?
    }

    /// The next root, without `gone`. They may never return. All others stand in the new root
    /// themselves, so none of them hangs on a removed device. `None` if `words` is not the key of
    /// this person.
    pub fn without(&self, gone: &[DeviceId], words: &SecretKey) -> Option<SignedDeviceList> {
        let mut list = self.open()?;
        list.number = list.number.checked_add(1)?;
        list.devices.retain(|d| !gone.contains(&d.device));
        list.removed.extend(gone);
        list.removed.sort();
        list.removed.dedup();
        list.sign(words)
    }

    /// Is `device`, which shows the list `shown`, no device of this person any more? The words can
    /// have signed two lists with one number, on two devices at the same moment. That alone removes
    /// nobody.
    pub fn shuts_out(&self, device: DeviceId, shown: &SignedDeviceList) -> bool {
        let (Some(all), Some(theirs)) = (self.join(shown).open(), shown.open()) else {
            return true;
        };
        !all.contains(device)
            && (all.person != theirs.person
                || all.number > theirs.number
                || all.removed.contains(&device))
    }

    /// The devices that would not be here without `device`: those that it added, and those that
    /// they added.
    pub fn added_through(&self, device: DeviceId) -> Vec<DeviceId> {
        let mut found = vec![device];
        for addition in self.parts().map(|parts| parts.additions).unwrap_or_default() {
            if found.contains(&addition.by) {
                found.push(addition.device.device);
            }
        }
        found.split_off(1)
    }

    /// What two lists of one person say together: the newer root, and all additions that count
    /// under it. It is this list itself if the other one says nothing new. So two devices that
    /// were added at the same moment, each by a list without the other, both stay.
    pub fn join(&self, other: &SignedDeviceList) -> SignedDeviceList {
        self.joined(other).unwrap_or_else(|| self.clone())
    }

    fn joined(&self, other: &SignedDeviceList) -> Option<SignedDeviceList> {
        let (mine, theirs) = (self.parts()?, other.parts()?);
        let (mine_root, their_root) = (mine.root.open_root()?, theirs.root.open_root()?);
        if mine_root.person != their_root.person || mine_root.recovery != their_root.recovery {
            return None;
        }
        let newer = their_root.follows(&mine_root);
        let mut parts = Parts::new(if newer { theirs.root } else { mine.root })?;
        let mut rest: Vec<_> = mine.additions.iter().chain(&theirs.additions).collect();
        loop {
            let before = rest.len();
            rest.retain(|addition| !parts.add(addition));
            if rest.len() == before {
                break;
            }
        }
        (newer || parts.list.devices.len() > mine.list.devices.len()).then(|| parts.sign())?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::SealKey;

    fn key(n: u8) -> SecretKey {
        SecretKey::from_seed([n; 32])
    }

    fn device(n: u8) -> ListedDevice {
        ListedDevice { device: key(n).device(), seal_key: SealKey([n; 32]), label: "desk".into() }
    }

    /// Person 100 signs.
    fn root(number: u64, devices: &[u8], removed: &[u8]) -> SignedDeviceList {
        DeviceList {
            person: key(100).person(),
            number,
            recovery: SealKey([0; 32]),
            devices: devices.iter().map(|n| device(*n)).collect(),
            removed: removed.iter().map(|n| key(*n).device()).collect(),
        }
        .sign(&key(100))
        .unwrap()
    }

    fn who(list: &SignedDeviceList) -> Vec<DeviceId> {
        let mut ids: Vec<_> = list.open().unwrap().devices.iter().map(|d| d.device).collect();
        ids.sort();
        ids
    }

    fn ids(numbers: &[u8]) -> Vec<DeviceId> {
        let mut ids: Vec<_> = numbers.iter().map(|n| key(*n).device()).collect();
        ids.sort();
        ids
    }

    /// Without the checks of `add`.
    fn forge(
        root: &SignedDeviceList,
        additions: &[(u8, &SecretKey, DeviceId)],
    ) -> SignedDeviceList {
        let additions = additions
            .iter()
            .map(|(new, signer, by)| {
                let bytes = certificate(key(100).person(), &device(*new)).unwrap();
                Addition {
                    device: device(*new),
                    by: *by,
                    sig: signer.sign(Purpose::AddDevice, &bytes),
                }
            })
            .collect();
        let list = root.open().unwrap();
        Parts { root: root.clone(), additions, list }.sign().unwrap()
    }

    #[test]
    fn a_listed_device_adds_one_and_that_one_adds_the_next() {
        let list = root(1, &[1], &[]).add(device(2), &key(1)).unwrap();
        let list = list.add(device(3), &key(2)).unwrap();
        assert_eq!(who(&list), ids(&[1, 2, 3]));
        assert_eq!(list.root(), Some(root(1, &[1], &[])));
        assert_eq!(list.for_device(key(1).device()), root(1, &[1], &[]));
        assert_eq!(list.for_device(key(3).device()), list);
        assert_eq!(list.add(device(5), &key(4)), None, "not from outside");
        assert_eq!(list.add(device(3), &key(1)), None, "not twice");
    }

    #[test]
    fn refuses_forged_certificates() {
        let one = root(1, &[1], &[]);
        let (me, eve) = (key(1), key(9));
        assert!(forge(&one, &[(2, &me, me.device())]).open().is_some());
        // Signed by someone else, in another name, by the new device itself, or in a false order.
        assert_eq!(forge(&one, &[(2, &eve, eve.device())]).open(), None);
        assert_eq!(forge(&one, &[(2, &eve, me.device())]).open(), None);
        assert_eq!(forge(&one, &[(9, &eve, eve.device())]).open(), None);
        let order = [(3, &key(2), key(2).device()), (2, &me, me.device())];
        assert_eq!(forge(&one, &order).open(), None);
        assert_eq!(forge(&one, &[(2, &me, me.device()), (2, &me, me.device())]).open(), None);

        // The signature covers the person, the whole device and the purpose.
        let good = one.add(device(2), &me).unwrap().parts().unwrap().additions.remove(0);
        let with = |addition: Addition, root: SignedDeviceList| {
            let list = root.open().unwrap();
            Parts { root, additions: vec![addition], list }.sign().unwrap().open()
        };
        assert!(with(good.clone(), one.clone()).is_some());
        let mut other = good.clone();
        other.device.seal_key = SealKey([7; 32]);
        assert_eq!(with(other, one.clone()), None);
        let mut other = good.clone();
        other.device.label = "phone".into();
        assert_eq!(with(other, one.clone()), None);
        let mut other = good.clone();
        let bytes = certificate(key(100).person(), &good.device).unwrap();
        other.sig = me.sign(Purpose::DeviceList, &bytes);
        assert_eq!(with(other, one), None);
        let elsewhere = DeviceList {
            person: key(101).person(),
            number: 1,
            recovery: SealKey([0; 32]),
            devices: vec![device(1)],
            removed: vec![],
        };
        assert_eq!(with(good, elsewhere.sign(&key(101)).unwrap()), None);
    }

    #[test]
    fn two_that_were_added_apart_both_stay() {
        let base = root(1, &[1, 2], &[]);
        let a = base.add(device(3), &key(1)).unwrap();
        let b = base.add(device(4), &key(2)).unwrap().add(device(5), &key(4)).unwrap();
        let (left, right) = (a.join(&b), b.join(&a));
        assert_eq!(who(&left), ids(&[1, 2, 3, 4, 5]));
        assert_eq!(who(&right), who(&left));
        // From here on nobody has anything to tell the other.
        assert_eq!((left.join(&right), right.join(&left)), (left.clone(), right.clone()));
        assert_eq!(left.join(&base), left);
        assert_eq!(base.join(&left), left);
    }

    #[test]
    fn the_words_take_a_device_away_with_all_that_it_added() {
        // 2 was stolen. It added 6, and 6 added 7. The person added 3 from device 1.
        let old = root(1, &[1, 2], &[]).add(device(3), &key(1)).unwrap();
        let stolen = old.add(device(6), &key(2)).unwrap().add(device(7), &key(6)).unwrap();
        let new = root(2, &[1], &[2]);
        for joined in [stolen.join(&new), new.join(&stolen)] {
            assert_eq!(who(&joined), ids(&[1, 3]));
            assert_eq!(joined.join(&stolen), joined, "replaying the old list does nothing");
        }
        // A certificate for the removed device itself does not help either.
        let back = forge(&new, &[(2, &key(1), key(1).device())]);
        assert_eq!(back.open(), None);
        assert_eq!(new.add(device(2), &key(1)), None);
        assert_eq!(new.add(device(8), &key(2)), None);
        // The words can keep what the stolen device added.
        let kept = root(2, &[1, 6], &[2]);
        assert_eq!(who(&kept.join(&stolen)), ids(&[1, 3, 6, 7]));
    }

    #[test]
    fn another_root_needs_the_same_person_and_recovery_key() {
        let mine = root(1, &[1], &[]).add(device(2), &key(1)).unwrap();
        for (signer, recovery) in [(101, 0), (100, 9)] {
            let other = DeviceList {
                person: key(signer).person(),
                number: 5,
                recovery: SealKey([recovery; 32]),
                devices: vec![device(3)],
                removed: vec![],
            };
            assert_eq!(mine.join(&other.sign(&key(signer)).unwrap()), mine);
        }
    }

    #[test]
    fn has_limits() {
        let mut list = root(1, &[1], &[]);
        for n in 2..=20 {
            list = list.add(device(n), &key(n - 1)).unwrap();
        }
        assert_eq!(list.open().unwrap().devices.len(), MAX_DEVICES);
        assert_eq!(list.add(device(21), &key(1)), None);
        let other = root(1, &[1], &[]).add(device(30), &key(1)).unwrap();
        assert_eq!(list.join(&other), list, "a full list stays as it is");

        let mut long = device(2);
        long.label = "x".repeat(101);
        assert_eq!(root(1, &[1], &[]).add(long, &key(1)), None);
        let huge = SignedDeviceList::unsigned([MARK.as_slice(), &[0; MAX_BYTES]].concat());
        assert_eq!(huge.open(), None);
    }

    /// Bytes from a version of loft that knew no additions.
    #[test]
    fn old_lists_still_open_and_old_versions_never_take_the_new_form() {
        #[derive(Serialize)]
        struct Old {
            bytes: Vec<u8>,
            sig: Sig,
        }
        let list = root(3, &[1, 2], &[4]).open().unwrap();
        let bytes = postcard::to_allocvec(&list).unwrap();
        let old = Old { sig: key(100).sign(Purpose::DeviceList, &bytes), bytes };
        let read: SignedDeviceList =
            postcard::from_bytes(&postcard::to_allocvec(&old).unwrap()).unwrap();
        assert_eq!(read, root(3, &[1, 2], &[4]));
        assert_eq!(read.open(), Some(list));

        let new = read.add(device(5), &key(1)).unwrap();
        let again: SignedDeviceList =
            postcard::from_bytes(&postcard::to_allocvec(&new).unwrap()).unwrap();
        assert_eq!(again.open(), new.open());
        // The old way to open one.
        assert_eq!(new.open_root(), None);
    }
}
