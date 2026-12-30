use std::fmt;

use bip39::{Language, Mnemonic};
use loft_data::{DeviceList, ListedDevice, SealKey, SecretKey, SignedDeviceList};

use crate::Mailbox;

/// The 24 recovery words. Everything that belongs to the person comes from them.
#[derive(Clone, PartialEq, Eq)]
pub struct Words([u8; 32]);

impl Words {
    /// `random` must come from the system's random source.
    pub fn new(random: [u8; 32]) -> Self {
        Self(random)
    }

    pub fn entropy(&self) -> [u8; 32] {
        self.0
    }

    /// Accepts any case and spacing. `None` for a wrong word, count or checksum.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.split_whitespace().map(str::to_lowercase).collect::<Vec<_>>().join(" ");
        let words = Mnemonic::parse_in_normalized(Language::English, &text).ok()?;
        let (bytes, length) = words.to_entropy_array();
        bytes.get(..length)?.try_into().ok().map(Self)
    }

    pub fn list(&self) -> Vec<String> {
        // 32 bytes are always a valid length.
        Mnemonic::from_entropy_in(Language::English, &self.0)
            .map(|m| m.words().map(str::to_owned).collect())
            .unwrap_or_default()
    }

    /// Signs the device list. Do not store it.
    pub fn approval_key(&self) -> SecretKey {
        SecretKey::from_seed(blake3::derive_key("loft/1 approval key", &self.0))
    }

    /// The X25519 secret that opens every room key of this person. Do not store it.
    pub fn recovery_secret(&self) -> [u8; 32] {
        blake3::derive_key("loft/1 recovery key", &self.0)
    }

    /// Where the person's newest device list is kept for their next device.
    pub fn mailbox(&self) -> Mailbox {
        Mailbox::from_secret("loft/1 device list mailbox", &self.0)
    }
}

impl fmt::Debug for Words {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Words(hidden)")
    }
}

/// Three words for two people or two screens to compare.
pub(crate) fn three_words(hash: &[u8; 32]) -> Option<[String; 3]> {
    let list = Language::English.word_list();
    let word = |i: usize| {
        let number = u16::from_le_bytes([*hash.get(2 * i)?, *hash.get(2 * i + 1)?]);
        list.get(usize::from(number) % list.len()).map(|w| (*w).to_owned())
    };
    Some([word(0)?, word(1)?, word(2)?])
}

/// The list of a new person. `recovery` is the public key of `words.recovery_secret()`.
pub fn first_list(
    words: &Words,
    recovery: SealKey,
    device: ListedDevice,
) -> Option<SignedDeviceList> {
    let key = words.approval_key();
    DeviceList { person: key.person(), number: 1, recovery, devices: vec![device], removed: vec![] }
        .sign(&key)
}

/// The next list, with one more device. `None` if the words belong to someone else, the device
/// was removed before, or there are too many.
pub fn add_device(
    words: &Words,
    current: &DeviceList,
    device: ListedDevice,
) -> Option<SignedDeviceList> {
    let mut next = current.clone();
    next.number = next.number.checked_add(1)?;
    next.devices.retain(|d| d.device != device.device);
    next.devices.push(device);
    next.sign(&words.approval_key())
}

#[cfg(test)]
mod tests {
    use loft_data::DeviceId;

    use super::*;

    fn device(n: u8) -> ListedDevice {
        ListedDevice { device: DeviceId([n; 32]), seal_key: SealKey([n; 32]), label: "desk".into() }
    }

    #[test]
    fn words_come_back_from_messy_typing() {
        let words = Words::new([7; 32]);
        let list = words.list();
        assert_eq!(list.len(), 24);
        let typed = format!("  {} \n", list.join("  ").to_uppercase());
        assert_eq!(Words::parse(&typed), Some(words));
        assert_eq!(Words::parse(&list[..23].join(" ")), None);
        let mut swapped = list.clone();
        swapped[0] = "zoo".into();
        assert_eq!(Words::parse(&swapped.join(" ")), None);
    }

    #[test]
    fn a_short_phrase_is_not_enough() {
        assert_eq!(Words::parse(&format!("{} about", "abandon ".repeat(11))), None);
    }

    #[test]
    fn only_the_right_words_add_a_device() {
        let words = Words::new([7; 32]);
        let list = first_list(&words, SealKey([1; 32]), device(1)).unwrap().open().unwrap();
        let next = add_device(&words, &list, device(2)).unwrap().open().unwrap();
        assert!(next.follows(&list) && next.contains(DeviceId([2; 32])));
        assert_eq!(add_device(&Words::new([8; 32]), &list, device(2)), None);
    }
}
