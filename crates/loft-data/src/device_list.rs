use serde::{Deserialize, Serialize};

use crate::{DeviceId, PersonId, Purpose, SealKey, SecretKey, Sig, verify};

/// The devices of one person, signed by the person's approval key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceList {
    pub person: PersonId,
    /// Starts at 1. The highest number wins.
    pub number: u64,
    /// Derived from the recovery words. Room keys are sealed to it as well, so that a new device
    /// can read the history when no other device is on.
    pub recovery: SealKey,
    pub devices: Vec<ListedDevice>,
    /// Devices that may never return.
    pub removed: Vec<DeviceId>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListedDevice {
    pub device: DeviceId,
    pub seal_key: SealKey,
    pub label: String,
}

/// A device list as it is sent and stored.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedDeviceList {
    bytes: Vec<u8>,
    sig: Sig,
}

pub const MAX_DEVICES: usize = 20;
const MAX_LABEL: usize = 100;

impl DeviceList {
    /// `None` if `key` is not the approval key of `self.person`, or the list breaks a rule.
    pub fn sign(&self, key: &SecretKey) -> Option<SignedDeviceList> {
        if key.person() != self.person || !self.is_sound() {
            return None;
        }
        let bytes = postcard::to_allocvec(self).ok()?;
        let sig = key.sign(Purpose::DeviceList, &bytes);
        Some(SignedDeviceList { bytes, sig })
    }

    /// Does this list correctly follow `old`? A removed device stays removed.
    pub fn follows(&self, old: &DeviceList) -> bool {
        self.person == old.person
            && self.number > old.number
            && self.recovery == old.recovery
            && old.removed.iter().all(|gone| self.removed.contains(gone))
    }

    pub fn contains(&self, device: DeviceId) -> bool {
        self.devices.iter().any(|d| d.device == device)
    }

    fn is_sound(&self) -> bool {
        let mut ids: Vec<_> = self.devices.iter().map(|d| d.device).collect();
        ids.sort();
        ids.dedup();
        self.number > 0
            && ids.len() == self.devices.len()
            && ids.len() <= MAX_DEVICES
            && self.devices.iter().all(|d| d.label.len() <= MAX_LABEL)
            && !ids.iter().any(|id| self.removed.contains(id))
    }
}

impl SignedDeviceList {
    /// The list, if the person that it names signed it.
    pub fn open(&self) -> Option<DeviceList> {
        let list: DeviceList = postcard::from_bytes(&self.bytes).ok()?;
        let valid = verify(&list.person.0, Purpose::DeviceList, &self.bytes, &self.sig);
        (valid && list.is_sound()).then_some(list)
    }

    /// The signed bytes, for the three-word check.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn list(key: &SecretKey, number: u64, devices: &[u8], removed: &[u8]) -> DeviceList {
        let id = |n: &u8| DeviceId([*n; 32]);
        DeviceList {
            person: key.person(),
            number,
            recovery: SealKey([0; 32]),
            devices: devices
                .iter()
                .map(|n| ListedDevice {
                    device: id(n),
                    seal_key: SealKey([*n; 32]),
                    label: "phone".into(),
                })
                .collect(),
            removed: removed.iter().map(id).collect(),
        }
    }

    #[test]
    fn only_the_person_can_sign_their_list() {
        let (me, thief) = (SecretKey::from_seed([1; 32]), SecretKey::from_seed([2; 32]));
        let mine = list(&me, 1, &[1, 2], &[]);
        let signed = mine.sign(&me).unwrap();
        assert_eq!(signed.open(), Some(mine.clone()));
        assert_eq!(mine.sign(&thief), None);

        let forged = SignedDeviceList {
            sig: thief.sign(Purpose::DeviceList, &signed.bytes),
            ..signed.clone()
        };
        assert_eq!(forged.open(), None);
        let other_purpose =
            SignedDeviceList { sig: me.sign(Purpose::Entry, &signed.bytes), ..signed };
        assert_eq!(other_purpose.open(), None);
    }

    #[test]
    fn a_removed_device_never_returns() {
        let me = SecretKey::from_seed([1; 32]);
        let old = list(&me, 2, &[1], &[2]);
        assert!(list(&me, 3, &[1, 3], &[2]).follows(&old));
        assert!(!list(&me, 3, &[1, 2], &[]).follows(&old));
        assert!(!list(&me, 2, &[1], &[2]).follows(&old));
        assert_eq!(list(&me, 3, &[2], &[2]).sign(&me), None);
        assert_eq!(list(&me, 3, &[1, 1], &[]).sign(&me), None);
    }
}
