//! The copy itself, over connections that break.
#![cfg(feature = "engine")]

use std::{path::{Path, PathBuf}, sync::{Arc, atomic::{AtomicUsize, Ordering}}};

use rustgate_courier::{Existing, copy::{Ask, Final, PART, Shared, Taker, give}};

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

struct Says(Option<Existing>, Arc<AtomicUsize>);
impl Ask for Says { async fn ask(&mut self, _: &str) -> anyhow::Result<Existing> { self.1.fetch_add(1, Ordering::SeqCst); Ok(self.0.expect("nobody should ask")) } }

fn taker(to: &Path, says: Option<Existing>) -> (Taker<Says>, Arc<AtomicUsize>) {
    let n = Arc::<AtomicUsize>::default();
    (Taker { folder: to.join("in"), existing: None, ask: Says(says, n.clone()), log: to.join("log"), shared: Shared::default() }, n)
}

/// One connection that breaks after `limit` bytes from the sender.
async fn once(from: &[PathBuf], t: &mut Taker<Says>, limit: Option<u64>, token: &str) -> (anyhow::Result<()>, anyhow::Result<()>, u64) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let (a, a2) = tokio::io::duplex(65536);
    let (b, b2) = tokio::io::duplex(65536);
    let ((ar, aw), (br, bw)) = (tokio::io::split(a), tokio::io::split(b));
    let ((mut a2r, mut a2w), (mut b2r, mut b2w)) = (tokio::io::split(a2), tokio::io::split(b2));
    let wire = tokio::spawn(async move {
        let forth = async { let mut n = 0u64; let mut d = vec![0; 40_000]; while let Ok(k @ 1..) = a2r.read(&mut d).await {
            if limit.is_some_and(|l| n + k as u64 > l) || b2w.write_all(&d[..k]).await.is_err() { break }
            n += k as u64;
        } let _ = b2w.shutdown().await; n };
        let back = async { let _ = tokio::io::copy(&mut b2r, &mut a2w).await; std::future::pending::<()>().await };
        tokio::select! { n = forth => n, () = back => 0 }
    });
    let s = Shared::default();
    let (g, t) = tokio::join!(give(ar, aw, token, from, &s), t.take(br, bw, TOKEN));
    (g, t, wire.await.unwrap())
}

fn tree(d: &Path) -> Vec<PathBuf> {
    let f = d.join("from/data");
    std::fs::create_dir_all(f.join("empty")).unwrap();
    std::fs::create_dir_all(f.join("پوشه")).unwrap();
    let big: Vec<u8> = (0..6_000_000u32).flat_map(|i| (i.wrapping_mul(2_654_435_761) >> 13).to_le_bytes()).take(20_000_000).collect();
    std::fs::write(f.join("big.bin"), big).unwrap();
    std::fs::write(f.join("پوشه/سلام.txt"), "درود").unwrap();
    std::fs::write(f.join("none"), "").unwrap();
    for i in 0..300 { std::fs::write(f.join(format!("small{i}")), format!("{i}")).unwrap() }
    let one = d.join("from/one.txt");
    std::fs::write(&one, "one").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(f.join("none"), std::fs::Permissions::from_mode(0o750)).unwrap();
        // Would never end if it were followed.
        std::os::unix::fs::symlink("..", f.join("loop")).unwrap();
    }
    let mut o = std::fs::File::options();
    #[cfg(windows)]
    std::os::windows::fs::OpenOptionsExt::custom_flags(o.write(true), 0x0200_0000);
    #[cfg(not(windows))]
    o.read(true);
    for p in [&one, &f.join("empty")] { o.open(p).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000)).unwrap() }
    vec![f, one]
}

fn same(a: &Path, b: &Path) -> usize {
    let mut n = 0;
    for e in std::fs::read_dir(a).unwrap().map(|e| e.unwrap().path()) {
        let to = b.join(e.file_name().unwrap());
        if e.is_symlink() { assert!(!to.exists(), "{to:?}"); continue }
        assert_eq!(e.is_dir(), to.is_dir(), "{to:?}");
        if e.is_dir() { n += same(&e, &to); continue }
        assert!(std::fs::read(&e).unwrap() == std::fs::read(&to).unwrap(), "{to:?}");
        #[cfg(unix)]
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&e.metadata().unwrap().permissions()), std::os::unix::fs::PermissionsExt::mode(&to.metadata().unwrap().permissions()));
        n += 1;
    }
    n
}

#[tokio::test(flavor = "multi_thread")]
async fn breaks_do_not_matter() {
    let d = tempfile::tempdir().unwrap();
    let from = tree(d.path());
    let (mut t, _) = taker(d.path(), None);
    let mut sent = 0;
    for limit in [Some(10), Some(3_000), Some(5_000_000), Some(9_000_000), None] {
        let (g, r, n) = once(&from, &mut t, limit, TOKEN).await;
        assert_eq!((g.is_ok(), r.is_ok()), (limit.is_none(), limit.is_none()), "{limit:?} {g:?} {r:?}");
        assert!(r.as_ref().err().is_none_or(|e| !e.is::<Final>()));
        sent += n;
    }
    assert_eq!(same(&d.path().join("from"), &d.path().join("in")), 304);
    // What had arrived was not sent again.
    assert!(sent < 21_500_000, "{sent}");
    let s = t.shared.with(|s| s.clone());
    assert_eq!((s.files, s.skipped, s.done), ((304, 304), 0, s.total));
    #[cfg(unix)]
    assert_eq!(s.left_out, 1);
    for p in ["one.txt", "data/empty"] { assert_eq!(d.path().join("in").join(p).metadata().unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(), 1_000_000_000) }
    // Once more with everything there: nothing is asked and nothing sent.
    let (g, r, n) = once(&from, &mut t, None, TOKEN).await;
    assert!(g.is_ok() && r.is_ok() && n < 100_000, "{g:?} {r:?} {n}");
}

#[tokio::test(flavor = "multi_thread")]
async fn existing_files_and_wrong_parts() {
    for what in [Existing::Skip, Existing::KeepBoth, Existing::Replace] {
        let d = tempfile::tempdir().unwrap();
        let (a, b) = (d.path().join("a.txt"), d.path().join("b.txt"));
        std::fs::write(&a, "new a").unwrap();
        std::fs::write(&b, "new b").unwrap();
        let to = d.path().join("in");
        std::fs::create_dir(&to).unwrap();
        for f in ["a.txt", "b.txt"] { std::fs::write(to.join(f), "old").unwrap() }
        // Left by something else, so none of it may be used.
        std::fs::write(to.join(format!("a.txt{PART}")), "xyz").unwrap();
        let (mut t, asked) = taker(d.path(), Some(what));
        let (g, r, _) = once(&[a, b], &mut t, None, TOKEN).await;
        assert!(g.is_ok() && r.is_ok(), "{g:?} {r:?}");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        let read = |n: &str| std::fs::read_to_string(to.join(n)).unwrap_or_default();
        assert_eq!([read("a.txt"), read("b.txt"), read("a (2).txt"), read("b (2).txt")], match what { Existing::Skip => ["old", "old", "", ""], Existing::KeepBoth => ["old", "old", "new a", "new b"], Existing::Replace => ["new a", "new b", "", ""] });
        assert_eq!(t.shared.with(|s| (s.skipped, s.met)), (if what == Existing::Skip { 2 } else { 0 }, true));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn strangers_and_lost_files_end_it() {
    let d = tempfile::tempdir().unwrap();
    let a = d.path().join("a");
    std::fs::write(&a, "x").unwrap();
    let (mut t, _) = taker(d.path(), None);
    let (g, r, _) = once(std::slice::from_ref(&a), &mut t, None, "another token").await;
    assert!(g.unwrap_err().is::<Final>() && r.unwrap_err().is::<Final>());
    assert!(!d.path().join("in/a").exists());
    // Both sides learn why.
    let (g, r, _) = once(&[d.path().join("missing")], &mut t, None, TOKEN).await;
    for e in [g, r] { let e = e.unwrap_err(); assert!(e.is::<Final>() && e.to_string().contains("missing cannot be read"), "{e}") }
}
