//! The AI agents on a remote Windows desktop, of which RustGate's helper tells there.
//!
//! The helper is started through the Run window of the desktop, so only when the user asks for it.

use std::{path::{Path, PathBuf}, sync::{Arc, Mutex, atomic::{AtomicU32, Ordering}}, time::Duration};

use anyhow::{Context as _, Result, bail, ensure};
use rustgate_courier::{Order, Wish, file};
use tokio::time::Instant;

use crate::{direct::{Machine, command, lay}, rdp::Desk};

/// What comes from the server is not trusted to be small.
fn read(f: &Path) -> Option<String> {
    if f.metadata().ok()?.len() > 8 << 20 { return None }
    let t = String::from_utf8_lossy(&std::fs::read(f).ok()?).into_owned();
    // Without its end it is still being written.
    t.strip_suffix("RG:done").map(str::to_owned)
}

/// Asks the helper on a desktop for something, and waits for the answer.
#[derive(Clone, Default)]
pub struct Caller { dir: Arc<Mutex<Option<PathBuf>>>, number: Arc<AtomicU32>, one: Arc<tokio::sync::Mutex<()>> }

impl Caller {
    pub(crate) async fn ask(&self, wish: Wish) -> Result<String> {
        let _one = self.one.lock().await;
        let dir = self.dir.lock().expect("lock").clone().context("RustGate no longer looks for agents on that desktop")?;
        let number = self.number.fetch_add(1, Ordering::Relaxed) + 1;
        let new = dir.join("order.new");
        std::fs::write(&new, serde_json::to_vec(&Order { number, wish })?)?;
        std::fs::rename(&new, dir.join(file::ORDER))?;
        let end = Instant::now() + Duration::from_secs(40);
        while Instant::now() < end {
            if let Some(t) = read(&dir.join(file::SAID)) && let Some((head, body)) = t.split_once('\n') && let Some(how) = head.strip_prefix(&format!("{number} ")) {
                let body = body.strip_suffix('\n').unwrap_or(body);
                if how == "ok" { return Ok(body.to_owned()) }
                bail!("{}", body.chars().filter(|c| !c.is_control()).take(300).collect::<String>())
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        bail!("the desktop does not answer")
    }
}

/// The folder for one look at the desktop. It goes away together with this.
struct Mailbox { dir: PathBuf, caller: Caller }
impl Drop for Mailbox {
    fn drop(&mut self) {
        *self.caller.dir.lock().expect("lock") = None;
        let _ = std::fs::write(self.dir.join(file::STOP), "");
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Starts the helper and hands over what it tells, until it falls silent.
pub(crate) async fn look(desk: Desk, helper: impl Fn(Machine) -> Option<Vec<u8>>, caller: &Caller, mut tell: impl FnMut(&str)) -> Result<()> {
    ensure!(desk.available(), "folders cannot be shared with that remote desktop, and the helper needs one");
    let program = helper(Machine::Windows).context("this build of RustGate has no helper for Windows")?;
    let id = format!("agents-{}", caller.number.fetch_add(1, Ordering::Relaxed) + 1);
    let b = Mailbox { dir: desk.dir().join(&id), caller: caller.clone() };
    std::fs::create_dir(&b.dir)?;
    lay(&b.dir, &program, "watch")?;
    let _shared = desk.share();
    // Windows needs a moment to show the new drive.
    tokio::time::sleep(Duration::from_secs(3)).await;
    desk.start(&command(&id)).await;
    follow(&b.dir, caller, Duration::from_secs(60), &mut tell).await
}

async fn follow(dir: &Path, caller: &Caller, patience: Duration, tell: &mut impl FnMut(&str)) -> Result<()> {
    let (mut last, mut heard) = (String::new(), Instant::now());
    loop {
        // The time in it makes each one different.
        if let Some(t) = read(&dir.join(file::AGENTS)).filter(|t| *t != last && t.contains("\nRG:end")) {
            if last.is_empty() { *caller.dir.lock().expect("lock") = Some(dir.to_owned()) }
            tell(&t);
            (last, heard) = (t, Instant::now());
        }
        if last.is_empty() && heard.elapsed() > patience { bail!("the helper did not start on that desktop. The desktop must be signed in, unlocked and free of open menus while it starts") }
        // It tells every few seconds, and is back soon after a break in the connection.
        if heard.elapsed() > patience * 2 { bail!("the desktop has stopped telling about its agents") }
        tokio::time::sleep(Duration::from_millis(400).min(patience / 4)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn hears_the_helper_and_asks_it() {
        let d = tempfile::tempdir().unwrap();
        let dir = d.path().to_owned();
        let caller = Caller::default();
        assert!(caller.ask(Wish::Changes { folder: "x".into() }).await.is_err());
        let at = dir.clone();
        let helper = tokio::spawn(async move {
            let put = |n: &str, t: &str| std::fs::write(at.join(n), t).unwrap();
            put(file::AGENTS, "RG:now\n1 0\nRG:en");
            tokio::time::sleep(Duration::from_millis(100)).await;
            put(file::AGENTS, "RG:now\n1 0\nRG:end\nRG:usage\nRG:done");
            for _ in 0..2 {
                let o: Order = loop { if let Some(o) = rustgate_courier::read(&at, file::ORDER) { break o } tokio::time::sleep(Duration::from_millis(20)).await };
                std::fs::remove_file(at.join(file::ORDER)).unwrap();
                match o.wish { Wish::Changes { folder } => put(file::SAID, &format!("{} ok\nin {folder}\nRG:done", o.number)), _ => put(file::SAID, &format!("{} no\nnot \x1b[here\nRG:done", o.number)) }
            }
        });
        let (c, dir2) = (caller.clone(), dir.clone());
        let mut told = vec![];
        let asks = async {
            while c.dir.lock().unwrap().is_none() { tokio::time::sleep(Duration::from_millis(20)).await }
            assert_eq!(c.ask(Wish::Changes { folder: "x".into() }).await.unwrap(), "in x");
            assert_eq!(c.ask(Wish::Start { program: "a".into(), folder: "b".into() }).await.unwrap_err().to_string(), "not [here");
        };
        let mut tell = |t: &str| told.push(t.to_owned());
        let (end, ()) = tokio::join!(follow(&dir2, &caller, Duration::from_millis(1500), &mut tell), asks);
        assert!(end.unwrap_err().to_string().contains("stopped telling"));
        assert_eq!(told, ["RG:now\n1 0\nRG:end\nRG:usage\n"]);
        helper.await.unwrap();
        let empty = tempfile::tempdir().unwrap();
        assert!(follow(empty.path(), &caller, Duration::from_millis(50), &mut |_| {}).await.unwrap_err().to_string().contains("did not start"));
    }
}
