//! OpenMLS used the only way that fits an append-only log: MLS agrees on a secret per epoch, and
//! a room key derived from it seals the log entries. Devices archive those room keys.
use openmls::prelude::*;
use openmls_basic_credential::SignatureKeyPair;
use openmls_rust_crypto::OpenMlsRustCrypto;
use serde::{Deserialize, Serialize};

pub const SUITE: Ciphersuite = Ciphersuite::MLS_128_DHKEMX25519_AES128GCM_SHA256_Ed25519;
pub type RoomKey = [u8; 32];

pub struct Device {
    pub provider: OpenMlsRustCrypto,
    pub signer: SignatureKeyPair,
    cred: CredentialWithKey,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    signer: Vec<u8>,
    name: Vec<u8>,
    storage: Vec<u8>,
}

fn config() -> MlsGroupCreateConfig {
    MlsGroupCreateConfig::builder().ciphersuite(SUITE).use_ratchet_tree_extension(true).build()
}

impl Device {
    pub fn new(name: &str) -> Self {
        let provider = OpenMlsRustCrypto::default();
        let signer = SignatureKeyPair::new(SUITE.signature_algorithm()).unwrap();
        signer.store(provider.storage()).unwrap();
        let cred = CredentialWithKey {
            credential: BasicCredential::new(name.into()).into(),
            signature_key: signer.public().into(),
        };
        Self { provider, signer, cred }
    }
    pub fn key_package(&self) -> KeyPackage {
        KeyPackage::builder()
            .build(SUITE, &self.provider, &self.signer, self.cred.clone())
            .unwrap()
            .key_package()
            .clone()
    }
    pub fn create(&self) -> MlsGroup {
        MlsGroup::new(&self.provider, &self.signer, &config(), self.cred.clone()).unwrap()
    }
    /// Adds devices and moves on to the new epoch at once. Returns (commit, welcome).
    pub fn add(&self, g: &mut MlsGroup, who: &[KeyPackage]) -> (MlsMessageOut, MlsMessageOut) {
        let (commit, welcome, _) = g.add_members(&self.provider, &self.signer, who).unwrap();
        g.merge_pending_commit(&self.provider).unwrap();
        (commit, welcome)
    }
    pub fn remove(&self, g: &mut MlsGroup, names: &[&str]) -> MlsMessageOut {
        let who: Vec<LeafNodeIndex> = g
            .members()
            .filter(|m| names.iter().any(|n| n.as_bytes() == m.credential.serialized_content()))
            .map(|m| m.index)
            .collect();
        let (commit, _, _) = g.remove_members(&self.provider, &self.signer, &who).unwrap();
        g.merge_pending_commit(&self.provider).unwrap();
        commit
    }
    pub fn join(&self, welcome: &MlsMessageOut) -> MlsGroup {
        let MlsMessageBodyIn::Welcome(w) = wire(welcome).extract() else { panic!("not a welcome") };
        StagedWelcome::new_from_welcome(&self.provider, config().join_config(), w, None)
            .unwrap()
            .into_group(&self.provider)
            .unwrap()
    }
    pub fn apply(&self, g: &mut MlsGroup, commit: &MlsMessageOut) -> Result<(), String> {
        let m = wire(commit).try_into_protocol_message().map_err(|e| format!("{e:?}"))?;
        let done = g.process_message(&self.provider, m).map_err(|e| format!("{e:?}"))?;
        let ProcessedMessageContent::StagedCommitMessage(c) = done.into_content() else {
            return Err("not a commit".into());
        };
        g.merge_staged_commit(&self.provider, *c).map_err(|e| format!("{e:?}"))
    }
    pub fn room_key(&self, g: &MlsGroup) -> RoomKey {
        g.export_secret(self.provider.crypto(), "room", b"", 32)
            .unwrap()
            .as_slice()
            .try_into()
            .unwrap()
    }
    pub fn snapshot(&self) -> Vec<u8> {
        let values = self.provider.storage().values.read().unwrap();
        serde_json::to_vec(&values.iter().collect::<Vec<_>>()).unwrap()
    }
    pub fn save(&self) -> Vec<u8> {
        let saved = Saved {
            signer: serde_json::to_vec(&self.signer).unwrap(),
            name: self.cred.credential.serialized_content().to_vec(),
            storage: self.snapshot(),
        };
        serde_json::to_vec(&saved).unwrap()
    }
    pub fn load(bytes: &[u8]) -> Self {
        let saved: Saved = serde_json::from_slice(bytes).unwrap();
        let signer: SignatureKeyPair = serde_json::from_slice(&saved.signer).unwrap();
        let provider = OpenMlsRustCrypto::default();
        restore(&provider, &saved.storage);
        let cred = CredentialWithKey {
            credential: BasicCredential::new(saved.name).into(),
            signature_key: signer.public().into(),
        };
        Self { provider, signer, cred }
    }
    /// Goes back to an earlier snapshot. OpenMLS has no undo, so whole-store copies are needed.
    pub fn rewind(&self, snapshot: &[u8], id: &GroupId) -> MlsGroup {
        restore(&self.provider, snapshot);
        MlsGroup::load(self.provider.storage(), id).unwrap().unwrap()
    }
}

fn restore(provider: &OpenMlsRustCrypto, snapshot: &[u8]) {
    let old: Vec<(Vec<u8>, Vec<u8>)> = serde_json::from_slice(snapshot).unwrap();
    *provider.storage().values.write().unwrap() = old.into_iter().collect();
}

pub fn wire(m: &MlsMessageOut) -> MlsMessageIn {
    use openmls::prelude::tls_codec::{Deserialize as _, Serialize as _};
    let bytes = m.tls_serialize_detached().unwrap();
    MlsMessageIn::tls_deserialize_exact(bytes).unwrap()
}
pub fn wire_size(m: &MlsMessageOut) -> usize {
    use openmls::prelude::tls_codec::Serialize as _;
    m.tls_serialize_detached().unwrap().len()
}

pub fn seal(key: &RoomKey, text: &[u8]) -> Vec<u8> {
    let nonce: [u8; 24] = crate::aead::random();
    [&nonce[..], &crate::aead::seal(key, &nonce, b"", text)].concat()
}
pub fn open(key: &RoomKey, sealed: &[u8]) -> Option<Vec<u8>> {
    let (nonce, text) = sealed.split_first_chunk::<24>()?;
    crate::aead::open(key, nonce, b"", text)
}
