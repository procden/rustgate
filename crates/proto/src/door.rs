//! The way on which sessions of AI agents on a server reach this computer: a socket in the account there, which only
//! that account can open, and which leads through the SSH connection to [`Gate`]. No port is opened anywhere, and the
//! way ends with the connection. Each session shows a key, so that others in that account do not get in by chance.

use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, bail, ensure};
use rustgate_core::model::{Guest, new_id};
use tokio::runtime;

use crate::{agents::Pass, direct::{Machine, quoted, sh, short}, mcp::Gate, ssh::{Access, Site}};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage { Opening, /// The folder on the server with the helper.
    Open(String), Failed(String) }

pub struct Door { stage: Arc<Mutex<Stage>>, over: Arc<Mutex<bool>>, rt: runtime::Handle, access: Reaching, wake: Arc<dyn Fn() + Send + Sync> }

/// Gives access to the server, as long as there is a connection.
pub type Reaching = Arc<dyn Fn() -> Option<Access> + Send + Sync>;

const PLACE: &str = r#"d="${XDG_DATA_HOME:-$HOME/.local/share}/rustgate/mcp"; umask 077
"#;

const LOOK: &str = r#"mkdir -p "$d" && chmod 700 "$d" && cd "$d" || exit 1
rm -f door.sock "$w"-*.sock; echo "RG-DIR=$(pwd)"; echo "RG-SYSTEM=$(uname -s) $(uname -m)"; echo "RG-SUM=$(cat sum 2>/dev/null)""#;

/// Version 0.7.14 told every session of the agents. By their own commands, so that RustGate does not touch their files.
const OLD: &str = r#"PATH="$PATH:$HOME/.local/bin:$HOME/bin:$HOME/.bun/bin:$HOME/.npm-global/bin:/usr/local/bin:/opt/homebrew/bin"
for n in "$HOME"/.nvm/versions/node/*/bin; do [ -d "$n" ] && PATH="$PATH:$n"; done
quick() { if command -v timeout >/dev/null 2>&1; then timeout 25 "$@"; else "$@"; fi </dev/null >/dev/null 2>&1; }
grep -qs 'rustgate/mcp/rustgate-mcp' "${CLAUDE_CONFIG_DIR:-$HOME}/.claude.json" && quick claude mcp remove --scope user rustgate
grep -qs 'rustgate/mcp/rustgate-mcp' "${CODEX_HOME:-$HOME/.codex}/config.toml" && quick codex mcp remove rustgate
true"#;

async fn site(a: Option<Access>) -> Result<Arc<Site>> { a.context("the connection is not open")?.0.await.context("the connection is not open") }

async fn run(site: &Site, script: &str, input: &[u8]) -> Result<String> { sh(site, &format!("{PLACE}{script}"), input).await?.context("the connection broke") }

/// Both come from RustGate itself, but they become names of files.
fn plain(name: &str) -> Result<&str> { ensure!(!name.is_empty() && name.len() <= 40 && name.bytes().all(|b| b.is_ascii_alphanumeric()), "not a name"); Ok(name) }

async fn open(site: &Site, gate: &Gate, way: &str, helpers: &(dyn Fn(Machine) -> Option<Vec<u8>> + Send + Sync)) -> Result<String> {
    // Another name each time: a door that is just being closed must not take this one with it.
    let socket = format!("{}-{}.sock", &plain(way)?[..way.len().min(8)], &new_id()[..6]);
    let found = run(site, &format!("w={}; {LOOK}", &way[..way.len().min(8)]), &[]).await?;
    let line = |k: &str| found.lines().find_map(|l| l.strip_prefix(k)).map(str::to_owned);
    let dir = line("RG-DIR=").context("the server answers with something else")?;
    let machine = match line("RG-SYSTEM=").unwrap_or_default().as_str() { "Linux x86_64" => Machine::LinuxX64, "Linux aarch64" => Machine::LinuxArm, s => bail!("there is no helper for the system of this server ({s})") };
    let program = helpers(machine).context("this build of RustGate has no helper for that server")?;
    let sum = short(&program);
    if line("RG-SUM=").as_ref() != Some(&sum) {
        run(site, &format!(r#"cd "$d" && cat > new && chmod 700 new && mv -f new rustgate-mcp && echo {sum} > sum"#), &program).await?;
    }
    let path = format!("{dir}/{socket}");
    ensure!(path.len() < 100, "the home folder on the server has too long a name for this");
    site.door(Some((path.clone(), gate.clone())));
    if site.main.streamlocal_forward(&path).await.is_err() { site.door(None); bail!("the server does not allow this. Its setting AllowStreamLocalForwarding must be on") }
    run(site, &format!(r#"cd "$d" || exit 1
echo {socket} > {way}.new && mv -f {way}.new {way}.way
grep -ls '^{way}$' *.key | while read -r k; do touch "$k"; done
find . -maxdepth 1 \( -name '*.key' -o -name '*.way' -o -name '*.sock' \) ! -name {socket} -mtime +90 -exec rm -f {{}} \;"#), &[]).await?;
    let _ = run(site, OLD, &[]).await;
    Ok(dir)
}

/// Puts the key of a session on the server, where its helper finds it.
pub async fn admit(a: Option<Access>, dir: &str, way: &str, g: &Guest) -> Result<Pass> {
    let (id, way, key) = (plain(&g.id)?, plain(way)?, plain(&g.key)?);
    // Through the standard input, as others on the server can see the commands that run.
    let told = run(&*site(a).await?, &format!(r#"cd {} && cat > {id}.key && echo RG-DONE"#, quoted(dir)), format!("{way}\n{key}\n").as_bytes()).await?;
    ensure!(told.contains("RG-DONE"), "the server could not keep the key of the session");
    Ok(Pass { dir: dir.into(), id: id.into() })
}

/// Takes the keys of sessions away from the server. RustGate does not know them any more, so this only tidies up.
pub async fn dismiss(a: Option<Access>, ids: &[String]) {
    let Ok(site) = site(a).await else { return };
    let names: Vec<_> = ids.iter().filter_map(|i| plain(i).ok()).map(|i| format!("{i}.key")).collect();
    if !names.is_empty() { let _ = run(&site, &format!(r#"cd "$d" && rm -f {}"#, names.join(" ")), &[]).await; }
}

impl Door {
    pub fn open(rt: &runtime::Handle, access: Reaching, helpers: impl Fn(Machine) -> Option<Vec<u8>> + Send + Sync + 'static, gate: Gate, way: String, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (stage, over, wake) = (Arc::new(Mutex::new(Stage::Opening)), Arc::<Mutex<bool>>::default(), Arc::new(wake));
        let (s, a, o, w) = (stage.clone(), access.clone(), over.clone(), wake.clone());
        rt.spawn(async move {
            let end = async { open(&*site(a()).await?, &gate, &way, &helpers).await }.await;
            // It may have been closed meanwhile, before there was anything to clear away.
            let late = { let o = o.lock().expect("lock"); let late = *o && end.is_ok(); *s.lock().expect("lock") = match end { Ok(v) => Stage::Open(v), Err(e) => Stage::Failed(format!("{e:#}")) }; late };
            if late { clear(a()).await }
            w();
        });
        Self { stage, over, rt: rt.clone(), access, wake }
    }

    pub fn stage(&self) -> Stage { self.stage.lock().expect("lock").clone() }
}

async fn clear(a: Option<Access>) {
    let Ok(site) = site(a).await else { return };
    if let Some((path, _)) = site.door(None) { let _ = site.main.cancel_streamlocal_forward(&path).await; let (dir, name) = path.rsplit_once('/').unwrap_or_default();
        // The note that names this door goes, too, unless another one has been opened meanwhile.
        let _ = sh(&site, &format!("cd {} && rm -f {name} && for w in *.way; do [ \"$(cat \"$w\" 2>/dev/null)\" = {name} ] && rm -f \"$w\"; done; true", quoted(dir)), &[]).await; }
}

impl Drop for Door {
    fn drop(&mut self) {
        let mut o = self.over.lock().expect("lock");
        *o = true;
        if matches!(self.stage(), Stage::Open(_)) {
            // Taken now: soon the session may be gone.
            let (a, wake) = ((self.access)(), self.wake.clone());
            self.rt.spawn(async move { clear(a).await; wake() });
        }
    }
}
