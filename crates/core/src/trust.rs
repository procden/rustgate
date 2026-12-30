use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Pinned server identities (SSH host keys, TLS certificates), keyed by endpoint.
///
/// It lives inside the encrypted vault, so pins cannot be swapped by editing a file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct TrustStore(BTreeMap<String, String>);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Trusted,
    /// Never seen before: ask the user.
    Unknown,
    /// A different identity was pinned: possible interception.
    Changed { pinned: String },
}

impl TrustStore {
    pub fn key(scheme: &str, host: &str, port: u16) -> String {
        format!("{scheme}://{}:{port}", host.trim().to_lowercase())
    }
    pub fn check(&self, key: &str, fingerprint: &str) -> Verdict {
        match self.0.get(key) {
            None => Verdict::Unknown,
            Some(p) if p == fingerprint => Verdict::Trusted,
            Some(p) => Verdict::Changed { pinned: p.clone() },
        }
    }
    pub fn pin(&mut self, key: String, fingerprint: String) {
        self.0.insert(key, fingerprint);
    }
    pub fn forget(&mut self, key: &str) {
        self.0.remove(key);
    }
    pub fn iter(&self) -> impl Iterator<Item = (&String, &String)> {
        self.0.iter()
    }
}
