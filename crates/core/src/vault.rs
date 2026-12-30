//! Encrypted storage.
//!
//! File layout: `MAGIC(8) | m_cost u32 | t_cost u32 | p_cost u32 | salt(16) | nonce(24) | ciphertext`.
//! The key is Argon2id(master password, salt). The body is XChaCha20-Poly1305 with the whole
//! header as associated data, so changing any header byte makes the file fail to open.

use std::{
    fs, io::{self, Write as _},
    path::{Path, PathBuf},
};

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::{KeyInit as _, XChaCha20Poly1305, aead::{Aead as _, Payload}};
use zeroize::Zeroizing;

use crate::model::Database;

const MAGIC: &[u8; 8] = b"RGVAULT1";
const EXPORT_MAGIC: &[u8; 8] = b"RGEXPRT1";
const HEADER_LEN: usize = 8 + 12 + 16 + 24;
pub const MIN_PASSWORD_CHARS: usize = 10;

#[derive(Debug, thiserror::Error)]
pub enum VaultError {
    #[error("wrong password, or the file was modified")]
    Decrypt,
    #[error("this is not a RustGate vault")]
    Format,
    #[error("the vault header asks for unreasonable key-derivation settings")]
    KdfParams,
    #[error("the password must have at least {MIN_PASSWORD_CHARS} characters")]
    WeakPassword,
    #[error("a vault already exists at this location")]
    Exists,
    #[error("vault contents could not be read: {0}")]
    Data(#[from] serde_json::Error),
    #[error("vault file: {0}")]
    Io(#[from] io::Error),
}

#[derive(Clone, Copy)]
struct Kdf { m: u32, t: u32, p: u32 }

impl Kdf {
    /// 64 MiB, 3 passes: above the OWASP minimum and well under a second on a desktop.
    const DEFAULT: Self = Self { m: 64 * 1024, t: 3, p: 1 };

    /// Bounds stop a planted file from downgrading the KDF or exhausting memory.
    fn validate(self) -> Result<Self, VaultError> {
        let ok = (19 * 1024..=1024 * 1024).contains(&self.m) && (2..=20).contains(&self.t) && (1..=8).contains(&self.p);
        if ok { Ok(self) } else { Err(VaultError::KdfParams) }
    }

    fn derive(self, password: &str, salt: &[u8; 16]) -> Result<Zeroizing<[u8; 32]>, VaultError> {
        let params = Params::new(self.m, self.t, self.p, Some(32)).map_err(|_| VaultError::KdfParams)?;
        let mut key = Zeroizing::new([0u8; 32]);
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(password.as_bytes(), salt, key.as_mut())
            .map_err(|_| VaultError::KdfParams)?;
        Ok(key)
    }
}

/// An unlocked vault. Dropping it wipes the key.
pub struct Vault {
    path: PathBuf,
    kdf: Kdf,
    salt: [u8; 16],
    key: Zeroizing<[u8; 32]>,
    pub db: Database,
}

impl Vault {
    pub fn create(path: &Path, password: &str) -> Result<Self, VaultError> {
        if path.exists() {
            return Err(VaultError::Exists);
        }
        check_password(password)?;
        let kdf = Kdf::DEFAULT;
        let salt = random();
        let vault = Self { path: path.into(), kdf, salt, key: kdf.derive(password, &salt)?, db: Database::default() };
        vault.save()?;
        Ok(vault)
    }

    pub fn open(path: &Path, password: &str) -> Result<Self, VaultError> {
        let (plain, Keys { kdf, salt, key }) = unseal(MAGIC, &fs::read(path)?, password)?;
        Ok(Self { path: path.into(), kdf, salt, key, db: serde_json::from_slice(&plain)? })
    }

    /// Encrypts under a fresh nonce and atomically replaces the file, keeping the previous one as `.bak`.
    pub fn save(&self) -> Result<(), VaultError> {
        let plain = Zeroizing::new(serde_json::to_vec(&self.db)?);
        let out = seal(MAGIC, &Keys { kdf: self.kdf, salt: self.salt, key: self.key.clone() }, &plain)?;
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let tmp = self.path.with_extension("tmp");
        write_private(&tmp, &out)?;
        if self.path.exists() {
            fs::copy(&self.path, self.path.with_extension("bak"))?;
        }
        fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    /// Copies the vault into `backups` beside it once a day and keeps the newest `keep`.
    pub fn back_up(&self, keep: u32, day: &str) -> io::Result<()> {
        if keep == 0 || !self.path.exists() { return Ok(()) }
        let dir = self.backup_dir();
        fs::create_dir_all(&dir)?;
        let to = dir.join(format!("vault-{day}.rgvault"));
        if !to.exists() { write_private(&to, &fs::read(&self.path)?)? }
        let all = self.backups()?;
        for old in all.iter().rev().skip(keep as usize) { fs::remove_file(old)? }
        Ok(())
    }

    pub fn path(&self) -> &Path { &self.path }

    pub fn backup_dir(&self) -> PathBuf { self.path.with_file_name("backups") }

    /// Automatic copies, oldest first.
    pub fn backups(&self) -> io::Result<Vec<PathBuf>> {
        let ours = |p: &PathBuf| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("vault-") && n.ends_with(".rgvault"));
        let mut all: Vec<PathBuf> = match fs::read_dir(self.backup_dir()) {
            Ok(d) => d.filter_map(|e| Some(e.ok()?.path())).filter(ours).collect(),
            Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
            Err(e) => return Err(e),
        };
        all.sort();
        Ok(all)
    }

    pub fn verify_password(&self, password: &str) -> bool {
        // Compared through the derived key, folding all bytes so timing does not depend on them.
        self.kdf.derive(password, &self.salt).is_ok_and(|k| k.iter().zip(self.key.iter()).fold(0, |a, (x, y)| a | (x ^ y)) == 0)
    }

    /// Re-keys the vault. Older copies are removed because they still open with the old password.
    pub fn change_password(&mut self, password: &str) -> Result<(), VaultError> {
        check_password(password)?;
        let salt = random();
        let key = Kdf::DEFAULT.derive(password, &salt)?;
        let old = (self.kdf, self.salt, std::mem::replace(&mut self.key, key));
        (self.kdf, self.salt) = (Kdf::DEFAULT, salt);
        if let Err(e) = self.save() {
            (self.kdf, self.salt, self.key) = old;
            return Err(e);
        }
        for old in self.backups()? { fs::remove_file(old)? }
        match fs::remove_file(self.path.with_extension("bak")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }
}

struct Keys { kdf: Kdf, salt: [u8; 16], key: Zeroizing<[u8; 32]> }

fn seal(magic: &[u8; 8], k: &Keys, plain: &[u8]) -> Result<Vec<u8>, VaultError> {
    let nonce: [u8; 24] = random();
    let mut out = Vec::with_capacity(HEADER_LEN + plain.len() + 16);
    out.extend_from_slice(magic);
    for v in [k.kdf.m, k.kdf.t, k.kdf.p] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&k.salt);
    out.extend_from_slice(&nonce);
    let body = XChaCha20Poly1305::new((&*k.key).into())
        .encrypt(&nonce.into(), Payload { msg: plain, aad: &out })
        .map_err(|_| VaultError::Decrypt)?;
    out.extend_from_slice(&body);
    Ok(out)
}

fn unseal(magic: &[u8; 8], bytes: &[u8], password: &str) -> Result<(Zeroizing<Vec<u8>>, Keys), VaultError> {
    if bytes.len() < HEADER_LEN || &bytes[..8] != magic {
        return Err(VaultError::Format);
    }
    let (header, body) = bytes.split_at(HEADER_LEN);
    let word = |i: usize| u32::from_le_bytes(header[i..i + 4].try_into().expect("4 bytes"));
    let kdf = Kdf { m: word(8), t: word(12), p: word(16) }.validate()?;
    let salt: [u8; 16] = header[20..36].try_into().expect("16 bytes");
    let nonce: [u8; 24] = header[36..60].try_into().expect("24 bytes");
    let key = kdf.derive(password, &salt)?;
    let plain = XChaCha20Poly1305::new((&*key).into())
        .decrypt(&nonce.into(), Payload { msg: body, aad: header })
        .map(Zeroizing::new)
        .map_err(|_| VaultError::Decrypt)?;
    Ok((plain, Keys { kdf, salt, key }))
}

/// Whether this is a RustGate vault or an encrypted export.
pub(crate) fn is_sealed(bytes: &[u8]) -> bool {
    bytes.starts_with(MAGIC) || bytes.starts_with(EXPORT_MAGIC)
}

/// Encrypts an export with its own password.
pub(crate) fn seal_export(password: &str, plain: &[u8]) -> Result<Vec<u8>, VaultError> {
    check_password(password)?;
    let (kdf, salt) = (Kdf::DEFAULT, random());
    seal(EXPORT_MAGIC, &Keys { kdf, salt, key: kdf.derive(password, &salt)? }, plain)
}

/// Decrypts an encrypted export, or another vault.
pub(crate) fn unseal_any(bytes: &[u8], password: &str) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let magic = if bytes.starts_with(MAGIC) { MAGIC } else { EXPORT_MAGIC };
    unseal(magic, bytes, password).map(|(plain, _)| plain)
}

/// Writes a file only the current user can read. (On Windows the user profile's permissions do that.)
pub fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}

fn check_password(p: &str) -> Result<(), VaultError> {
    if p.chars().count() < MIN_PASSWORD_CHARS { Err(VaultError::WeakPassword) } else { Ok(()) }
}

fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("operating system random generator");
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Connection, Protocol, Secret};

    const PW: &str = "correct horse battery";

    fn sample(dir: &Path) -> (PathBuf, Vault) {
        let path = dir.join("v.rgvault");
        let mut v = Vault::create(&path, PW).unwrap();
        let mut c = Connection::new(Protocol::Ssh);
        c.host = "secret-host.example".into();
        c.password = Secret::new("hunter2-hunter2");
        v.db.connections.push(c);
        v.save().unwrap();
        (path, v)
    }

    #[test]
    fn round_trip_and_nothing_in_clear() {
        let d = tempfile::tempdir().unwrap();
        let (path, v) = sample(d.path());
        assert_eq!(Vault::open(&path, PW).unwrap().db, v.db);
        let raw = fs::read(&path).unwrap();
        for needle in [&b"secret-host"[..], b"hunter2", b"connections"] {
            assert!(!raw.windows(needle.len()).any(|w| w == needle));
        }
    }

    #[test]
    fn wrong_password_and_any_tampering_fail() {
        let d = tempfile::tempdir().unwrap();
        let (path, _) = sample(d.path());
        assert!(matches!(Vault::open(&path, "wrong password!"), Err(VaultError::Decrypt)));
        let good = fs::read(&path).unwrap();
        for i in [0, 8, 21, 40, HEADER_LEN, good.len() - 1] {
            let mut bad = good.clone();
            bad[i] ^= 1;
            fs::write(&path, &bad).unwrap();
            assert!(Vault::open(&path, PW).is_err(), "byte {i}");
        }
        fs::write(&path, &good[..30]).unwrap();
        assert!(matches!(Vault::open(&path, PW), Err(VaultError::Format)));
    }

    #[test]
    fn hostile_kdf_parameters_are_refused_before_use() {
        let d = tempfile::tempdir().unwrap();
        let (path, _) = sample(d.path());
        let mut b = fs::read(&path).unwrap();
        b[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
        fs::write(&path, &b).unwrap();
        assert!(matches!(Vault::open(&path, PW), Err(VaultError::KdfParams)));
    }

    #[test]
    fn change_password_rekeys_and_drops_old_backup() {
        let d = tempfile::tempdir().unwrap();
        let (path, mut v) = sample(d.path());
        assert!(path.with_extension("bak").exists());
        for day in ["2026-01-01", "2026-01-02", "2026-01-03", "2026-01-03"] { v.back_up(2, day).unwrap() }
        let kept = v.backups().unwrap();
        assert_eq!(kept.len(), 2);
        assert!(kept[0].ends_with("vault-2026-01-02.rgvault") && Vault::open(&kept[1], PW).is_ok());
        v.change_password("another long password").unwrap();
        assert!(!path.with_extension("bak").exists() && v.backups().unwrap().is_empty());
        assert!(Vault::open(&path, PW).is_err());
        assert_eq!(Vault::open(&path, "another long password").unwrap().db, v.db);
        assert!(v.verify_password("another long password") && !v.verify_password(PW));
    }

    #[test]
    fn create_refuses_weak_password_and_overwrite() {
        let d = tempfile::tempdir().unwrap();
        assert!(matches!(Vault::create(&d.path().join("x"), "short"), Err(VaultError::WeakPassword)));
        let (path, _) = sample(d.path());
        assert!(matches!(Vault::create(&path, PW), Err(VaultError::Exists)));
    }

    #[test]
    fn debug_output_hides_secrets() {
        let mut c = Connection::new(Protocol::Rdp);
        c.password = Secret::new("hunter2");
        assert!(!format!("{c:?}").contains("hunter2"));
    }
}
