//! Lets the temporary key of one copy in, and out again.

use std::{fs::{File, OpenOptions}, io::{self, Read as _, Write as _}, os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _}, path::{Path, PathBuf}};

/// Where this user's keys are.
fn default_file() -> io::Result<PathBuf> { std::env::var_os("HOME").map(|h| Path::new(&h).join(".ssh/authorized_keys")).ok_or_else(|| io::Error::other("this account has no home folder")) }

/// Changes the list of keys under a lock, and in one step: whoever signs in meanwhile finds the old list or the new one.
fn change(file: Option<&Path>, f: impl FnOnce(String) -> String) -> io::Result<()> {
    let own = default_file();
    let file = match file { Some(f) => f.to_owned(), None => own? };
    // A link is followed, so that it stays one.
    let file = file.canonicalize().unwrap_or(file);
    let dir = file.parent().ok_or_else(|| io::Error::other("no folder for the keys"))?;
    if !dir.is_dir() { std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)? }
    let lock = OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(dir.join(".rustgate-copy.lock"))?;
    lock.lock()?;
    let (mut old, mut mode, mut owner) = (String::new(), 0o600, None);
    match File::open(&file) {
        Ok(mut f) => { f.read_to_string(&mut old)?; let m = f.metadata()?; (mode, owner) = (m.permissions().mode() & 0o777, Some((m.uid(), m.gid()))) }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let new = f(old.clone());
    if new != old {
        let temp = dir.join(format!(".rustgate-copy.{}", std::process::id()));
        let _ = std::fs::remove_file(&temp);
        let mut t = OpenOptions::new().create_new(true).write(true).mode(mode).open(&temp)?;
        let done = (|| { t.write_all(new.as_bytes())?; if let Some((u, g)) = owner { std::os::unix::fs::fchown(&t, Some(u), Some(g))? } t.sync_all()?; std::fs::rename(&temp, &file) })();
        if done.is_err() { let _ = std::fs::remove_file(&temp); }
        done?;
    }
    let _ = std::fs::remove_file(dir.join(".rustgate-copy.lock"));
    Ok(())
}

fn mark(id: &str) -> String { format!("rustgate-copy-{id}") }

fn without(list: &str, id: &str) -> String { let m = mark(id); list.split_inclusive('\n').filter(|l| l.trim_end().rsplit(' ').next() != Some(&m)).collect() }

/// `line` is everything in front of the mark that ends it.
pub fn allow(file: Option<&Path>, id: &str, line: &str) -> io::Result<()> {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') || line.contains(['\n', '\r']) { return Err(io::Error::other("not a key")) }
    change(file, |old| { let mut l = without(&old, id); if !l.is_empty() && !l.ends_with('\n') { l.push('\n') } format!("{l}{} {}\n", line.trim(), mark(id)) })
}

pub fn forget(file: Option<&Path>, id: &str) -> io::Result<()> { change(file, |old| without(&old, id)) }

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::Permissions;

    #[test]
    fn other_keys_are_never_touched() {
        let d = tempfile::tempdir().unwrap();
        let f = d.path().join("ssh/authorized_keys");
        // The first key of an account.
        allow(Some(&f), "a1", "restrict ssh-ed25519 AAAA").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), "restrict ssh-ed25519 AAAA rustgate-copy-a1\n");
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o600);
        // Others, one of them without an end of line, stay as they are.
        let own = "# mine\nssh-rsa AAAB me@home\n\nssh-rsa AAAC rustgate-copy-a12";
        std::fs::write(&f, own).unwrap();
        std::fs::set_permissions(&f, Permissions::from_mode(0o640)).unwrap();
        allow(Some(&f), "a1", "k1").unwrap();
        allow(Some(&f), "b2", "k2").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), format!("{own}\nk1 rustgate-copy-a1\nk2 rustgate-copy-b2\n"));
        forget(Some(&f), "a1").unwrap();
        forget(Some(&f), "b2").unwrap();
        assert_eq!(std::fs::read_to_string(&f).unwrap(), format!("{own}\n"));
        assert_eq!(std::fs::metadata(&f).unwrap().permissions().mode() & 0o777, 0o640);
        assert_eq!(std::fs::read_dir(f.parent().unwrap()).unwrap().count(), 1);
        assert!(allow(Some(&f), "x\ny", "k").is_err() && allow(Some(&f), "x", "k\nssh-rsa evil").is_err());
    }
}
