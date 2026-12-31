//! Against real Windows desktops: `.github/scripts/rdp.ps1` prepares two accounts on this machine and runs this.
#![cfg(windows)]

mod common;

use std::{path::Path, sync::{Arc, Mutex, mpsc::Receiver}, time::{Duration, Instant}};

use rustgate_core::Protocol;
use rustgate_proto::{Event, Events, direct::{Direct, End, Folder, Machine, Plan, Source, Step, Via}, rdp::{RdpOperation, RdpSession, Scancode}};

struct Desktop { s: RdpSession, rx: Receiver<Event>, user: &'static str }

/// Saves what is on the desktop, as a bitmap.
fn picture(d: &Desktop, name: &str) {
    let Some(dir) = std::env::var_os("RUSTGATE_PICTURES") else { return };
    let fb = d.s.screen.lock().unwrap();
    let ((w, h), px) = (fb.size(), fb.rgba());
    let mut b = b"BM".to_vec();
    for v in [54 + (w * h * 4) as u32, 0, 54, 40, w as u32, (h as u32).wrapping_neg(), 1 | 32 << 16, 0, 0, 2835, 2835, 0, 0] { b.extend(v.to_le_bytes()) }
    b.extend(px.chunks(4).flat_map(|p| [p[2], p[1], p[0], 255]));
    let _ = std::fs::write(Path::new(&dir).join(format!("desktop-{}-{name}.bmp", d.user)), b);
}

fn sign_in(rt: &tokio::runtime::Runtime, user: &'static str) -> Desktop {
    let mut c = common::connection(Protocol::Rdp, 3389);
    c.username = user.into();
    c.password = rustgate_core::Secret::new(std::env::var("RUSTGATE_RDP_PASSWORD").unwrap());
    let (events, rx) = Events::new(|| {});
    let s = RdpSession::open(rt.handle(), &c, Default::default(), (1024, 768), true, events).unwrap();
    let trust = common::pin(common::untrusted(&rx));
    drop(s);
    let (events, rx) = Events::new(|| {});
    let s = RdpSession::open(rt.handle(), &c, trust, (1024, 768), true, events).unwrap();
    let start = Instant::now();
    loop {
        common::pump();
        match rx.recv_timeout(Duration::from_millis(20)) { Ok(Event::Connected) => break, Ok(Event::Closed(e)) => panic!("{user}: {e:?}"), _ => assert!(start.elapsed() < Duration::from_secs(90), "{user}: no connection") }
    }
    let d = Desktop { s, rx, user };
    // The first sign-in takes its time. The desktop is ready once it starts programs.
    let mark = format!(r"C:\rgtest\{user}.txt");
    for n in 0.. {
        rest(&d, 12);
        picture(&d, "1-signed-in");
        run(rt, &d, &format!("cmd /c whoami> {mark}"));
        rest(&d, 4);
        if Path::new(&mark).exists() { break }
        assert!(n < 15, "{user}: the desktop never became ready");
    }
    println!("{user} is ready after {} s", start.elapsed().as_secs());
    d
}

fn rest(d: &Desktop, seconds: u64) {
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end { common::pump(); if let Ok(Event::Closed(e)) = d.rx.try_recv() { panic!("{}: closed: {e:?}", d.user) } std::thread::sleep(Duration::from_millis(20)) }
}

fn run(rt: &tokio::runtime::Runtime, d: &Desktop, command: &str) { rt.block_on(d.s.desk.as_ref().unwrap().start(command)) }

/// Shows what the helper has written so far.
fn mailbox(d: &Path) {
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let (p, m) = (e.path(), e.metadata().unwrap());
        if m.is_dir() { mailbox(&p); continue }
        println!("  {} {} {:?}", p.display(), m.len(), m.modified().unwrap().elapsed());
        if p.file_name().is_some_and(|n| n == "status.json" || n == "link.json") { println!("    {}", std::fs::read_to_string(&p).unwrap_or_default()) }
    }
}

fn end(d: &Arc<Mutex<Desktop>>) -> End { let d = d.clone(); End::Desktop(Arc::new(move || d.lock().unwrap().s.desk.clone())) }

#[test]
#[ignore = "needs a Windows prepared for it"]
fn from_desktop_to_desktop() {
    let rt = common::runtime();
    let (one, two) = (sign_in(&rt, "rgone"), sign_in(&rt, "rgtwo"));
    // As Ctrl+C in the file manager does.
    run(&rt, &one, r"powershell -NoProfile -Command Set-Clipboard -Path C:\rgtest\from\*");
    rest(&one, 12);
    picture(&one, "2-copied");
    let (one, two) = (Arc::new(Mutex::new(one)), Arc::new(Mutex::new(two)));
    let helper = std::fs::read(std::env::var_os("RUSTGATE_HELPER").unwrap()).unwrap();
    let d = Direct::start(rt.handle(), Plan { from: end(&one), to: end(&two), source: Source::Clipboard, folder: Folder::Ask, relay: false, helpers: Arc::new(move |m| (m == Machine::Windows).then(|| helper.clone())) }, || {});
    let (start, mut chosen, mut looked, mut last) = (Instant::now(), false, false, None);
    let v = loop {
        common::pump();
        std::thread::sleep(Duration::from_millis(50));
        let v = d.view();
        if last.as_ref() != Some(&v.step) { println!("{:>3} s: {:?}", start.elapsed().as_secs(), v.step); last = Some(v.step.clone()) }
        if v.step.over() { break v }
        // What the desktop sees of the folder, in case nothing comes of it.
        if v.step == Step::Prepare && !looked && start.elapsed() > Duration::from_secs(14) {
            looked = true;
            let o = one.lock().unwrap();
            picture(&o, "3-waits");
            run(&rt, &o, r"cmd /c (net use & dir /s \\tsclient\RustGate) > C:\rgtest\look.txt 2>&1");
            rest(&o, 3);
            println!("{}", String::from_utf8_lossy(&std::fs::read(r"C:\rgtest\look.txt").unwrap_or_default()));
        }
        if v.step == Step::Choose && !chosen {
            chosen = true;
            let mut t = two.lock().unwrap();
            rest(&t, 3);
            picture(&t, "3-asks");
            for c in r"C:\rgtest\to".chars() { t.s.input([RdpOperation::UnicodeKeyPressed(c), RdpOperation::UnicodeKeyReleased(c)]) }
            rest(&t, 1);
            picture(&t, "4-typed");
            for _ in 0..2 { t.s.input([RdpOperation::KeyPressed(Scancode::from_u16(0x1C)), RdpOperation::KeyReleased(Scancode::from_u16(0x1C))]); rest(&t, 2); if d.view().step != Step::Choose { break } }
            picture(&t, "5-chosen");
        }
        if start.elapsed() > Duration::from_secs(120) {
            for x in [&one, &two] { let x = x.lock().unwrap(); picture(&x, "6-stuck"); println!("{}:", x.user); mailbox(x.s.desk.as_ref().unwrap().dir()) }
            panic!("{v:?}")
        }
    };
    for x in [&one, &two] { picture(&x.lock().unwrap(), "7-end") }
    println!("{v:?}");
    assert_eq!((v.step, v.status.via, v.status.files), (Step::Done, Via::Direct, (2, 2)));
    for f in ["big file.bin", "small.txt"] { assert!(std::fs::read(Path::new(r"C:\rgtest\from").join(f)).unwrap() == std::fs::read(Path::new(r"C:\rgtest\to").join(f)).unwrap(), "{f}") }
}
