//! Room keys sent through p2panda-encryption's pairwise channels: X3DH from a prekey, then HPKE
//! with keys that change on every packet. State per pair of devices, order matters.
use std::collections::HashMap;

use p2panda_encryption::Rng;
use p2panda_encryption::crypto::x25519::SecretKey;
use p2panda_encryption::key_bundle::{Lifetime, LongTermKeyBundle};
use p2panda_encryption::key_manager::{KeyManager, KeyManagerState};
use p2panda_encryption::traits::PreKeyManager;
use p2panda_encryption::two_party::{LongTermTwoParty, TwoPartyMessage, TwoPartyState};
use serde::{Deserialize, Serialize};

use super::Carrier;
use crate::rules::{DeviceId, Fail};

/// Ten years: a device nobody has written to yet cannot be reached once its prekey expires.
const LIFETIME: u64 = 60 * 60 * 24 * 3650;

type State = TwoPartyState<LongTermKeyBundle>;

#[derive(Serialize, Deserialize)]
pub struct Session {
    /// Newest first. The library cannot drop an unexpired prekey, so each gets its own manager.
    keys: Vec<KeyManagerState>,
    peers: HashMap<DeviceId, State>,
    #[serde(skip)]
    rng: Rng,
}

fn text(e: impl std::fmt::Display) -> Fail {
    e.to_string()
}
fn copy(s: &State) -> State {
    // The library's state has no Clone outside its own tests.
    postcard::from_bytes(&postcard::to_allocvec(s).expect("encodes")).expect("decodes")
}
impl Session {
    pub fn with_lifetime(seconds: u64) -> Self {
        let rng = Rng::default();
        let keys = vec![Self::manager(seconds, &rng)];
        Self { keys, peers: HashMap::new(), rng }
    }
    /// For the trial: hands out the prekey, waits, and lets it expire.
    pub fn short_lived_address() -> LongTermKeyBundle {
        let address = Self::with_lifetime(1).address();
        std::thread::sleep(std::time::Duration::from_millis(2100));
        address
    }
    fn manager(seconds: u64, rng: &Rng) -> KeyManagerState {
        let identity = SecretKey::from_rng(rng).expect("randomness");
        let keys = KeyManager::init(&identity).expect("valid key");
        KeyManager::rotate_prekey(keys, Lifetime::new(seconds), rng).expect("valid key")
    }
}

impl Carrier for Session {
    type Address = LongTermKeyBundle;
    type Packet = TwoPartyMessage;
    const CAN_SEND_TO_SELF: bool = false;

    fn new() -> Self {
        Self::with_lifetime(LIFETIME)
    }
    fn address(&self) -> LongTermKeyBundle {
        KeyManager::prekey_bundle(&self.keys[0]).expect("a prekey in date")
    }
    fn send(
        &mut self,
        to: DeviceId,
        address: &LongTermKeyBundle,
        info: &[u8; 32],
        plain: &[u8],
    ) -> Result<TwoPartyMessage, Fail> {
        let state = match self.peers.remove(&to) {
            Some(s) => s,
            None => LongTermTwoParty::init_to_send(address.clone()),
        };
        // The library binds no context, so it travels inside.
        let inner = zeroize::Zeroizing::new([&info[..], plain].concat());
        let (state, packet) =
            LongTermTwoParty::send(state, &self.keys[0], &inner, &self.rng).map_err(text)?;
        self.peers.insert(to, state);
        Ok(packet)
    }
    fn open(
        &mut self,
        from: DeviceId,
        info: &[u8; 32],
        packet: &TwoPartyMessage,
    ) -> Result<Vec<u8>, Fail> {
        let mut why = String::new();
        for keys in &self.keys {
            let state = match self.peers.get(&from) {
                Some(s) => copy(s),
                None => LongTermTwoParty::init_to_receive(),
            };
            match LongTermTwoParty::receive(state, keys.clone(), packet.clone()) {
                Ok((state, _, plain)) => {
                    let plain = zeroize::Zeroizing::new(plain);
                    let Some(rest) = plain.strip_prefix(&info[..]) else {
                        return Err("sealed for another entry".into());
                    };
                    let rest = rest.to_vec();
                    self.peers.insert(from, state);
                    return Ok(rest);
                }
                Err(e) => why = text(e),
            }
        }
        Err(why)
    }
    fn refresh(&mut self) {
        self.keys.insert(0, Self::manager(LIFETIME, &self.rng));
    }
    fn forget_old(&mut self) {
        self.keys.truncate(1);
    }
    fn restart(&mut self, peer: Option<&DeviceId>) {
        match peer {
            Some(d) => drop(self.peers.remove(d)),
            None => self.peers.clear(),
        }
    }
    fn long_lived_keys_only(&self) -> Self {
        Self { keys: self.keys.clone(), peers: HashMap::new(), rng: Rng::default() }
    }
}
