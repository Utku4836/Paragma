//! Hosted repository objects are encrypted independently of GitHub ACLs.
//! The service can decrypt for an authorized client; GitHub repository readers
//! and project collaborators do not get keys or raw User objects.
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use chacha20poly1305::{
    XChaCha20Poly1305, XNonce,
    aead::{Aead, KeyInit, Payload},
};
use hkdf::Hkdf;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::path::Path;

const VERSION: &str = "paragma-private-object-v1";

pub struct Sealer {
    cipher: XChaCha20Poly1305,
    paths: Hkdf<Sha256>,
    context: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    version: String,
    nonce: String,
    ciphertext: String,
}

impl Sealer {
    pub fn open_key(path: &Path, owner: u64, repository: u64, user: bool) -> Result<Self> {
        let visible = super::auth::read_credential(path)?;
        let key = STANDARD.decode(visible).context("storage key is not correctly encoded")?;
        Self::from_key(&key, owner, repository, user)
    }
    pub(super) fn from_key(key: &[u8], owner: u64, repository: u64, user: bool) -> Result<Self> {
        ensure!(key.len() == 32 && owner > 0 && repository > 0, "invalid private storage key or scope");
        let context = format!("{VERSION}/{owner}/{repository}/{}", if user { "user" } else { "project" });
        let paths = Hkdf::<Sha256>::new(Some(context.as_bytes()), key);
        let mut key = [0; 32];
        paths
            .expand(b"authenticated encryption", &mut key)
            .map_err(|_| anyhow::anyhow!("could not derive object key"))?;
        let cipher = XChaCha20Poly1305::new((&key).into());
        Ok(Self { cipher, paths, context })
    }
    pub fn locator(&self, lane: &str, key: &str) -> Result<String> {
        let mut id = [0; 24];
        self.paths
            .expand(format!("opaque object ID/{lane}/{key}").as_bytes(), &mut id)
            .map_err(|_| anyhow::anyhow!("could not derive object locator"))?;
        Ok(id.iter().map(|b| format!("{b:02x}")).collect())
    }
    pub fn seal(&self, path: &str, bytes: &[u8]) -> Result<String> {
        let mut nonce = [0; 24];
        getrandom::fill(&mut nonce).map_err(|_| anyhow::anyhow!("could not obtain a fresh object nonce"))?;
        let aad = format!("{}:{path}", self.context);
        let ciphertext = self
            .cipher
            .encrypt(XNonce::from_slice(&nonce), Payload { msg: bytes, aad: aad.as_bytes() })
            .map_err(|_| anyhow::anyhow!("could not protect scoped object"))?;
        Ok(serde_json::to_string(&Envelope {
            version: VERSION.into(),
            nonce: STANDARD.encode(nonce),
            ciphertext: STANDARD.encode(ciphertext),
        })?)
    }
    pub fn unseal(&self, path: &str, bytes: &[u8]) -> Result<Vec<u8>> {
        let envelope: Envelope = serde_json::from_slice(bytes)?;
        ensure!(envelope.version == VERSION, "unknown private object format");
        let nonce = STANDARD.decode(envelope.nonce)?;
        ensure!(nonce.len() == 24, "invalid private object header");
        let ciphertext = STANDARD.decode(envelope.ciphertext)?;
        let aad = format!("{}:{path}", self.context);
        self.cipher
            .decrypt(XNonce::from_slice(&nonce), Payload { msg: &ciphertext, aad: aad.as_bytes() })
            .map_err(|_| anyhow::anyhow!("private object scope or integrity could not be verified"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn provider_objects_round_trip_only_under_the_same_scope_and_name() {
        let project = Sealer::from_key(&[3; 32], 3, 12, false).unwrap();
        let user = Sealer::from_key(&[3; 32], 3, 45, true).unwrap();
        let note = b"Synthetic preference: send status as plain text.";
        let first = user.seal("note/one", note).unwrap();
        let second = user.seal("note/one", note).unwrap();
        assert_ne!(first, second);
        assert!(!first.contains("Synthetic preference"));
        assert_eq!(user.unseal("note/one", first.as_bytes()).unwrap(), note);
        assert!(project.unseal("note/one", first.as_bytes()).is_err());
        assert!(user.unseal("note/two", first.as_bytes()).is_err());
        assert_ne!(user.locator("notes", "plans.md").unwrap(), project.locator("notes", "plans.md").unwrap());
    }
}
