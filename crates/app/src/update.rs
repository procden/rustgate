//! Newer versions of RustGate, from its page on GitHub.
//!
//! Looking for one only asks GitHub for the newest release. It is fetched when the user says so, must be exactly
//! the file whose checksum GitHub tells, and is installed after RustGate has closed.

use std::{io::{Read as _, Write as _}, path::{Path, PathBuf}, process::Command, sync::{Arc, Mutex}, time::{Duration, Instant}};

use anyhow::{Context as _, Result, bail, ensure};
use egui::{RichText, Ui, ViewportId};
use sha2::{Digest as _, Sha256};
use tokio::runtime::Handle;

use crate::theme::{self, icon};

pub const PAGE: &str = "https://github.com/procden/rustgate/releases/latest";
const FILE: &str = if cfg!(windows) { "RustGate-Setup.exe" } else { "RustGate-x86_64.AppImage" };
/// No release is nearly as large.
const MOST: u64 = 400 << 20;
const DAY: Duration = Duration::from_secs(24 * 3600);

type Version = (u32, u32, u32);

/// Reads `v0.7.1`. Anything else, such as a version for testers, is not offered.
fn version(s: &str) -> Option<Version> {
    let mut n = s.strip_prefix('v').unwrap_or(s).split('.').map(|p| p.parse().ok());
    let v = (n.next()??, n.next()??, n.next()??);
    n.next().is_none().then_some(v)
}

fn text(v: Version) -> String { format!("{}.{}.{}", v.0, v.1, v.2) }

fn current() -> Version { version(env!("CARGO_PKG_VERSION")).expect("a version of three numbers") }

/// Where to ask, and what every file must come from.
#[derive(Clone)]
struct Source { latest: String, files: String }

impl Source {
    fn new() -> Self {
        // For trying out updates. Not in released programs, where it would let others choose the source.
        #[cfg(debug_assertions)]
        if let Ok(base) = std::env::var("RUSTGATE_UPDATES") { return Self { latest: format!("{base}/latest"), files: format!("{base}/") } }
        Self { latest: "https://api.github.com/repos/procden/rustgate/releases/latest".into(), files: "https://github.com/procden/rustgate/releases/download/".into() }
    }

    fn client(&self) -> Result<reqwest::Client> {
        Ok(reqwest::Client::builder().user_agent("RustGate").https_only(self.files.starts_with("https:")).connect_timeout(Duration::from_secs(20)).read_timeout(Duration::from_secs(40)).build()?)
    }
}

#[derive(Debug, PartialEq)]
pub struct Release { version: Version, notes: String, url: String, size: u64, sha256: String }

/// Reads GitHub's answer. `None` if there is nothing newer than `now`.
fn read(answer: &[u8], files: &str, now: Version) -> Result<Option<Release>> {
    let v: serde_json::Value = serde_json::from_slice(answer).context("GitHub answered with something else")?;
    let version = v["tag_name"].as_str().and_then(version).context("GitHub names no version")?;
    if version <= now { return Ok(None) }
    let a = v["assets"].as_array().and_then(|a| a.iter().find(|a| a["name"] == FILE)).context("the new version is not complete yet, try again later")?;
    let url = a["browser_download_url"].as_str().filter(|u| u.starts_with(files)).context("the new version is not where it should be")?;
    let sha256 = a["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")).filter(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit())).context("GitHub tells no checksum")?;
    let size = a["size"].as_u64().filter(|n| (1..=MOST).contains(n)).context("the size of the new version is wrong")?;
    let notes = v["body"].as_str().unwrap_or_default().replace('\r', "");
    // How to install by hand is of no use here.
    let notes = notes.split("\n### Installing").next().unwrap_or_default().trim().chars().take(20_000).collect();
    Ok(Some(Release { version, notes, url: url.into(), size, sha256: sha256.to_ascii_lowercase() }))
}

async fn look(s: &Source) -> Result<Option<Release>> {
    let mut r = s.client()?.get(&s.latest).header("Accept", "application/vnd.github+json").send().await?;
    if matches!(r.status().as_u16(), 403 | 429) { bail!("GitHub answers too many questions from this network. Try again in an hour") }
    ensure!(r.status().is_success(), "GitHub answered {}", r.status());
    let mut all = vec![];
    while let Some(b) = r.chunk().await? { all.extend_from_slice(&b); ensure!(all.len() < 4 << 20, "the answer is too long") }
    read(&all, &s.files, current())
}

fn hash(p: &Path) -> std::io::Result<(Sha256, u64)> {
    let (mut f, mut h, mut b, mut all) = (std::fs::File::open(p)?, Sha256::new(), vec![0; 1 << 20], 0);
    loop { let n = f.read(&mut b)?; if n == 0 { return Ok((h, all)) } h.update(&b[..n]); all += n as u64 }
}

fn hex(h: Sha256) -> String { h.finalize().iter().map(|b| format!("{b:02x}")).collect() }

fn is(p: &Path, r: &Release) -> bool { hash(p).is_ok_and(|(h, n)| n == r.size && hex(h) == r.sha256) }

/// Fetches the file into `dir`, and goes on with what is there from before.
async fn get(s: &Source, r: &Release, dir: &Path, mut progress: impl FnMut(u64)) -> Result<PathBuf> {
    let to = dir.join(format!("RustGate-{}{}", text(r.version), if cfg!(windows) { "-Setup.exe" } else { ".AppImage" }));
    if is(&to, r) { return Ok(to) }
    std::fs::create_dir_all(dir)?;
    let part = dir.join(format!("{}.part", r.sha256));
    let (mut sum, mut done) = hash(&part).unwrap_or_default();
    if done >= r.size { (sum, done) = Default::default() }
    let mut q = s.client()?.get(&r.url);
    if done > 0 { q = q.header("Range", format!("bytes={done}-")) }
    let mut a = q.send().await?;
    ensure!(a.status().is_success(), "GitHub answered {}", a.status());
    if a.status().as_u16() != 206 { (sum, done) = Default::default() }
    let mut f = std::fs::OpenOptions::new().create(true).write(true).truncate(false).open(&part)?;
    f.set_len(done)?;
    std::io::Seek::seek(&mut f, std::io::SeekFrom::End(0))?;
    while let Some(b) = a.chunk().await? {
        done += b.len() as u64;
        ensure!(done <= r.size, "the file is longer than it should be");
        f.write_all(&b)?;
        sum.update(&b);
        progress(done);
    }
    ensure!(done == r.size, "the download was interrupted. Try again, and it goes on where it stopped");
    f.sync_all()?;
    drop(f);
    if hex(sum) != r.sha256 { let _ = std::fs::remove_file(&part); bail!("the file was damaged on its way, or somebody changed it. It was deleted") }
    std::fs::rename(&part, &to)?;
    Ok(to)
}

fn dir() -> PathBuf { crate::transfers::root().with_file_name("update") }

/// Removes what earlier updates left behind.
pub fn tidy() {
    let Ok(all) = std::fs::read_dir(dir()) else { return };
    for p in all.filter_map(|e| Some(e.ok()?.path())) {
        let old = p.file_name().and_then(|n| n.to_str()).and_then(|n| version(n.strip_prefix("RustGate-")?.trim_end_matches("-Setup.exe").trim_end_matches(".AppImage"))).is_some_and(|v| v <= current());
        let stale = std::fs::metadata(&p).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|t| t > 14 * DAY);
        if old || stale { let _ = std::fs::remove_file(p); }
    }
}

/// How this copy of RustGate can be replaced.
#[derive(Clone, PartialEq)]
enum Way { Setup, AppImage(PathBuf), /** Only by hand, and why. */ Hand(&'static str) }

fn way(vault: &Path) -> Way {
    if cfg!(windows) {
        let beside = std::env::current_exe().ok().and_then(|p| Some(vault.parent()? == p.parent()?)).unwrap_or(false);
        return if beside { Way::Hand("This copy keeps its vault next to the program, where an installed one would not look for it.") } else { Way::Setup };
    }
    match std::env::var_os("APPIMAGE") { Some(p) => Way::AppImage(p.into()), None => Way::Hand("This copy was not started from the AppImage.") }
}

/// Started once every window is closed.
static NEXT: Mutex<Option<Command>> = Mutex::new(None);

pub fn finish() { if let Some(mut c) = NEXT.lock().expect("lock").take() { let _ = c.spawn(); } }

/// Puts the new version in place, or prepares that. RustGate has to close afterwards.
fn install(way: &Way, r: &Release, file: &Path) -> Result<()> {
    // It may have been there for a while.
    ensure!(is(file, r), "the downloaded file has changed since. Download it again");
    let next = match way {
        Way::Setup => { let mut c = Command::new(file); c.args(["/SILENT", "/SP-", "/NORESTART", "/UPDATE=1"]); c }
        Way::AppImage(to) => {
            // Next to the old one, so that it is replaced in one step. The old one stays usable until then.
            let mut new = to.clone().into_os_string();
            new.push(".new");
            let new = PathBuf::from(new);
            let put = || -> std::io::Result<()> {
                std::fs::copy(file, &new)?;
                #[cfg(unix)]
                std::fs::set_permissions(&new, std::os::unix::fs::PermissionsExt::from_mode(0o755))?;
                std::fs::File::open(&new)?.sync_all()?;
                std::fs::rename(&new, to)
            };
            put().inspect_err(|_| { let _ = std::fs::remove_file(&new); }).with_context(|| format!("{} cannot be replaced", to.display()))?;
            Command::new(to)
        }
        Way::Hand(why) => bail!("{why}"),
    };
    *NEXT.lock().expect("lock") = Some(next);
    Ok(())
}

#[derive(Clone, Default)]
enum State {
    #[default]
    Unknown,
    Looking,
    Newest,
    Found(Arc<Release>),
    Getting(Arc<Release>, u64),
    Ready(Arc<Release>, PathBuf),
    /// Holds the version if one was found before.
    Failed(String, Option<Arc<Release>>),
}

impl State {
    fn release(&self) -> Option<&Arc<Release>> { match self { State::Found(r) | State::Getting(r, _) | State::Ready(r, _) | State::Failed(_, Some(r)) => Some(r), _ => None } }
}

pub struct Updates { state: Arc<Mutex<State>>, source: Source, way: Way, looked: Option<Instant>, /** Its window is on screen. */ pub open: bool }

impl Updates {
    pub fn new(vault: &Path) -> Self { Self { state: Arc::default(), source: Source::new(), way: way(vault), looked: None, open: false } }

    fn state(&self) -> State { self.state.lock().expect("lock").clone() }

    /// Looks once a day. Runs in every frame.
    pub fn tick(&mut self, ctx: &egui::Context, rt: &Handle, on: bool) {
        if on && self.looked.is_none_or(|t| t.elapsed() > DAY) && self.state().release().is_none() { self.look(ctx, rt) }
    }

    fn look(&mut self, ctx: &egui::Context, rt: &Handle) {
        self.looked = Some(Instant::now());
        let (state, source, ctx) = (self.state.clone(), self.source.clone(), ctx.clone());
        *state.lock().expect("lock") = State::Looking;
        rt.spawn(async move {
            let s = match look(&source).await { Ok(Some(r)) => State::Found(Arc::new(r)), Ok(None) => State::Newest, Err(e) => State::Failed(format!("{e:#}"), None) };
            *state.lock().expect("lock") = s;
            ctx.request_repaint_of(ViewportId::ROOT);
        });
    }

    fn get(&self, ctx: &egui::Context, rt: &Handle, r: Arc<Release>) {
        let (state, source, ctx) = (self.state.clone(), self.source.clone(), ctx.clone());
        *state.lock().expect("lock") = State::Getting(r.clone(), 0);
        rt.spawn(async move {
            let show = |done| { *state.lock().expect("lock") = State::Getting(r.clone(), done); ctx.request_repaint_of(ViewportId::ROOT) };
            let s = match get(&source, &r, &dir(), show).await { Ok(p) => State::Ready(r.clone(), p), Err(e) => State::Failed(format!("{e:#}"), Some(r.clone())) };
            *state.lock().expect("lock") = s;
            ctx.request_repaint_of(ViewportId::ROOT);
        });
    }

    /// The button at the top, once there is a newer version.
    pub fn button(&mut self, ui: &mut Ui) {
        let state = self.state();
        let Some(r) = state.release() else { return };
        let label = match &state { State::Getting(_, done) => format!("{:.0}%", *done as f64 * 100.0 / r.size as f64), _ => "Update".into() };
        if ui.add(theme::primary(format!("{}  {label}", icon::ARROW_CIRCLE_UP))).on_hover_text(format!("RustGate {} is there", text(r.version))).clicked() { self.open = true }
    }

    /// The part of the settings.
    pub fn section(&mut self, ui: &mut Ui, rt: &Handle, auto: &mut bool) {
        theme::section(ui, "Updates", "", |ui| {
            let state = self.state();
            ui.horizontal(|ui| {
                match &state {
                    State::Looking => { ui.spinner(); ui.label("Looking for a new version"); }
                    State::Newest => { ui.label(RichText::new(icon::CHECK_CIRCLE).size(17.0).color(theme::ok(ui))); ui.label("This is the newest version."); }
                    State::Failed(_, None) => { ui.label(RichText::new(icon::WARNING_CIRCLE).size(17.0).color(theme::warn(ui))); ui.label("It was not possible to look for a new version."); }
                    State::Unknown => { ui.label("Not looked for yet."); }
                    s => if let Some(r) = s.release() { ui.label(RichText::new(icon::ARROW_CIRCLE_UP).size(17.0).color(theme::ACCENT)); ui.label(format!("RustGate {} is there.", text(r.version))); },
                }
            });
            if let State::Failed(e, None) = &state { ui.add(egui::Label::new(RichText::new(e).weak()).wrap()); }
            ui.horizontal(|ui| {
                if state.release().is_some() { if ui.add(theme::primary("Show the update")).clicked() { self.open = true } }
                else if ui.add_enabled(!matches!(state, State::Looking), egui::Button::new("Look now")).clicked() { self.look(ui.ctx(), rt) }
            });
            ui.add_space(4.0);
            ui.checkbox(auto, "Look for new versions once a day");
            ui.weak("This asks GitHub for the newest version and sends nothing about you or your connections. Nothing is downloaded or installed until you say so.");
        });
    }

    /// The window about the new version. `lost` tells what a restart would interrupt. Returns whether RustGate has to close now.
    pub fn dialog(&mut self, ctx: &egui::Context, rt: &Handle, lost: Option<String>) -> bool {
        if !self.open { return false }
        let state = self.state();
        let Some(r) = state.release().cloned() else { self.open = false; return false };
        let mut close = false;
        let modal = theme::modal(ctx, "update").show(ctx, |ui| {
            ui.set_width(500.0);
            ui.heading(format!("RustGate {}", text(r.version)));
            ui.weak(format!("You have {}. The new version is a download of {}.", text(current()), theme::bytes(r.size)));
            ui.add_space(8.0);
            egui::Frame::new().fill(ui.visuals().faint_bg_color).corner_radius(8).inner_margin(12).show(ui, |ui| {
                egui::ScrollArea::vertical().max_height(260.0).auto_shrink([false, true]).show(ui, |ui| notes(ui, &r.notes));
            });
            ui.add_space(8.0);
            match (&self.way, &state) {
                (Way::Hand(why), _) => { ui.add(egui::Label::new(format!("{why} Please download the new version from its page.")).wrap()); }
                (_, State::Getting(_, done)) => {
                    ui.add(egui::ProgressBar::new(*done as f32 / r.size as f32).desired_height(8.0).fill(theme::ACCENT));
                    ui.weak(format!("{} of {}. You can go on working.", theme::bytes(*done), theme::bytes(r.size)));
                }
                (_, State::Ready(..)) => {
                    if let Some(l) = &lost { theme::notice(ui, theme::warn(ui), icon::WARNING, l) }
                    ui.add(egui::Label::new("Downloaded and checked. RustGate closes, is updated, and starts again. Your vault stays as it is.").wrap());
                }
                (_, State::Failed(e, _)) => theme::notice(ui, theme::danger(ui), icon::WARNING_CIRCLE, &format!("That did not work: {e}")),
                _ => {}
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                match (&self.way, &state) {
                    (Way::Hand(_), _) => if ui.add(theme::primary("Open the download page")).clicked() { ctx.open_url(egui::OpenUrl::new_tab(PAGE)); self.open = false },
                    (_, State::Getting(..)) => {}
                    (way, State::Ready(_, file)) => if ui.add(theme::primary("Restart and update")).clicked() {
                        match install(way, &r, file) { Ok(()) => close = true, Err(e) => *self.state.lock().expect("lock") = State::Failed(format!("{e:#}"), Some(r.clone())) }
                    },
                    (_, State::Failed(..)) => {
                        if ui.add(theme::primary("Try again")).clicked() { self.get(ctx, rt, r.clone()) }
                        if ui.button("Open the download page").clicked() { ctx.open_url(egui::OpenUrl::new_tab(PAGE)) }
                    }
                    _ => if ui.add(theme::primary("Download")).clicked() { self.get(ctx, rt, r.clone()) },
                }
                if ui.button(if matches!(state, State::Getting(..)) { "Hide" } else { "Later" }).clicked() { self.open = false }
            });
        });
        if modal.should_close() { self.open = false }
        close
    }
}

/// Shows the few kinds of text that the notes of a release use.
fn notes(ui: &mut Ui, s: &str) {
    if s.is_empty() { ui.weak("There are no notes for this version."); }
    for l in s.lines().map(str::trim_end).filter(|l| !l.is_empty()) {
        let plain = |s: &str| s.replace("**", "").replace('`', "");
        if let Some(t) = l.strip_prefix("### ").or_else(|| l.strip_prefix("## ")) { ui.add_space(4.0); ui.strong(plain(t)); }
        else if let Some(t) = l.trim_start().strip_prefix("- ") { ui.horizontal_top(|ui| { ui.label("•"); ui.add(egui::Label::new(plain(t)).wrap()) }); }
        else { ui.add(egui::Label::new(plain(l)).wrap()); }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(tag: &str, url: &str, digest: &str, size: usize) -> Vec<u8> {
        serde_json::json!({ "tag_name": tag, "body": "### Added\r\n- **New** things\r\n\r\n### Installing\r\nBy hand", "assets": [{ "name": "other", "size": 1 }, { "name": FILE, "size": size, "digest": digest, "browser_download_url": url }] }).to_string().into_bytes()
    }

    #[test]
    fn offers_only_newer_versions_from_the_right_place() {
        assert_eq!([version("v1.20.3"), version("0.7.0"), version("v0.8.0-beta"), version("v1.2"), version("1.2.3.4")], [Some((1, 20, 3)), Some((0, 7, 0)), None, None, None]);
        let (files, sum) = ("https://github.com/procden/rustgate/releases/download/", format!("sha256:{}", "aB".repeat(32)));
        let url = format!("{files}v0.10.0/{FILE}");
        let r = read(&answer("v0.10.0", &url, &sum, 5), files, (0, 9, 9)).unwrap().unwrap();
        assert_eq!((r.version, r.notes.as_str(), r.sha256), ((0, 10, 0), "### Added\n- **New** things", "ab".repeat(32)));
        for old in ["v0.9.9", "v0.9.8"] { assert_eq!(read(&answer(old, &url, &sum, 5), files, (0, 9, 9)).unwrap(), None) }
        for bad in [answer("v1.0.0", "https://example.com/x", &sum, 5), answer("v1.0.0", &url, "md5:1", 5), answer("v1.0.0", &url, &sum, 0), answer("nightly", &url, &sum, 5), b"<html>".to_vec()] { assert!(read(&bad, files, (0, 9, 9)).is_err()) }
    }

    /// Answers `/latest` and `/file`, and breaks off the first download in the middle.
    fn server(file: Vec<u8>, digest: String) -> String {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let json = answer("v99.0.0", &format!("{base}/file"), &digest, file.len());
        std::thread::spawn(move || {
            let mut first = true;
            for s in l.incoming() {
                let mut s = s.unwrap();
                let (mut q, mut b) = (vec![], [0; 1024]);
                while !q.windows(4).any(|w| w == b"\r\n\r\n") { let n = s.read(&mut b).unwrap(); if n == 0 { break } q.extend_from_slice(&b[..n]) }
                let q = String::from_utf8_lossy(&q).to_lowercase();
                let from: usize = q.lines().find_map(|l| l.strip_prefix("range: bytes=")?.strip_suffix('-')?.parse().ok()).unwrap_or(0);
                let (body, status) = if q.starts_with("get /latest") { (&json[..], "200 OK") } else { (&file[from..], if from > 0 { "206 Partial Content" } else { "200 OK" }) };
                write!(s, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).unwrap();
                let cut = !q.starts_with("get /latest") && std::mem::take(&mut first);
                s.write_all(if cut { &body[..body.len() / 2] } else { body }).unwrap();
            }
        });
        base
    }

    #[test]
    fn fetches_goes_on_after_a_break_and_refuses_a_changed_file() {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        let d = std::env::temp_dir().join(format!("rustgate-test-{}", rustgate_core::model::new_id()));
        let file: Vec<u8> = (0..3_000_000u32).map(|n| (n * 7 % 251) as u8).collect();
        let sum = hex(Sha256::new_with_prefix(&file));
        for (digest, good) in [(sum.clone(), true), ("0".repeat(64), false)] {
            let base = server(file.clone(), format!("sha256:{digest}"));
            let s = Source { latest: format!("{base}/latest"), files: format!("{base}/") };
            let r = rt.block_on(look(&s)).unwrap().unwrap();
            assert!(rt.block_on(get(&s, &r, &d, |_| ())).is_err(), "it was cut off");
            let mut seen = vec![];
            let got = rt.block_on(get(&s, &r, &d, |n| seen.push(n)));
            assert!(seen[0] > 1_000_000, "it starts over");
            if !good { assert!(got.is_err() && !d.join(format!("{digest}.part")).exists()); continue }
            let got = got.unwrap();
            assert_eq!(std::fs::read(&got).unwrap(), file);
            // The old program is replaced as a whole, and only by the file that was checked.
            #[cfg(unix)]
            {
                let old = d.join("Rust Gate.AppImage");
                std::fs::write(&old, "old").unwrap();
                install(&Way::AppImage(old.clone()), &r, &got).unwrap();
                assert_eq!(std::fs::read(&old).unwrap(), file);
                assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&old).unwrap().permissions()) & 0o777, 0o755);
                assert_eq!(NEXT.lock().unwrap().take().unwrap().get_program(), old.as_os_str());
            }
            std::fs::write(&got, "changed").unwrap();
            assert!(install(&Way::Setup, &r, &got).is_err() && NEXT.lock().unwrap().is_none());
            std::fs::remove_file(got).unwrap();
        }
        std::fs::remove_dir_all(d).unwrap();
    }
}
