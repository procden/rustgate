//! The way on which AI agents on a server reach this computer: a socket in the account there, which only that
//! account can open, and which leads through the SSH connection to [`Gate`]. No port is opened anywhere, and the
//! way ends with the connection.

use std::sync::{Arc, Mutex};

use anyhow::{Context as _, Result, bail, ensure};
use tokio::runtime;

use crate::{direct::{Machine, sh, short}, mcp::Gate, ssh::{Access, Site}};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stage { Opening, /// The names of the agents that know of it now.
    Open(Vec<String>), Failed(String) }

pub struct Door { pub gate: Gate, stage: Arc<Mutex<Stage>>, rt: runtime::Handle, close: Arc<dyn Fn() -> Option<Access> + Send + Sync>, wake: Arc<dyn Fn() + Send + Sync> }

/// Where agents may be, as programs started without a terminal do not know.
const PLACES: &str = r#"PATH="$PATH:$HOME/.local/bin:$HOME/bin:$HOME/.bun/bin:$HOME/.npm-global/bin:/usr/local/bin:/opt/homebrew/bin"
for n in "$HOME"/.nvm/versions/node/*/bin; do [ -d "$n" ] && PATH="$PATH:$n"; done
d="${XDG_DATA_HOME:-$HOME/.local/share}/rustgate/mcp"
quick() { if command -v timeout >/dev/null 2>&1; then timeout 25 "$@"; else "$@"; fi </dev/null >/dev/null 2>&1; }
"#;

const LOOK: &str = r#"umask 077; mkdir -p "$d" && chmod 700 "$d" && cd "$d" || exit 1
rm -f door.sock; echo "RG-DIR=$(pwd)"; echo "RG-SYSTEM=$(uname -s) $(uname -m)"; echo "RG-SUM=$(cat sum 2>/dev/null)""#;

/// Told by their own commands, so that RustGate does not touch their files.
const TELL: &str = r#"if command -v claude >/dev/null 2>&1; then quick claude mcp remove --scope user rustgate; quick claude mcp add --scope user rustgate -- "$d/rustgate-mcp" mcp && echo "RG-KNOWS=Claude Code"; fi
if command -v codex >/dev/null 2>&1; then quick codex mcp remove rustgate; quick codex mcp add rustgate -- "$d/rustgate-mcp" mcp && echo "RG-KNOWS=Codex"; fi
true"#;

const FORGET: &str = r#"rm -f "$d/door.sock"
command -v claude >/dev/null 2>&1 && quick claude mcp remove --scope user rustgate
command -v codex >/dev/null 2>&1 && quick codex mcp remove rustgate
true"#;

async fn site(a: Option<Access>) -> Result<Arc<Site>> { a.context("the connection is not open")?.0.await.context("the connection is not open") }

async fn open(site: &Site, gate: &Gate, helpers: &(dyn Fn(Machine) -> Option<Vec<u8>> + Send + Sync)) -> Result<Vec<String>> {
    let run = async |script: &str, input: &[u8]| sh(site, &format!("{PLACES}{script}"), input).await?.context("the connection broke");
    let found = run(LOOK, &[]).await?;
    let line = |k: &str| found.lines().find_map(|l| l.strip_prefix(k)).map(str::to_owned);
    let dir = line("RG-DIR=").context("the server answers with something else")?;
    let machine = match line("RG-SYSTEM=").unwrap_or_default().as_str() { "Linux x86_64" => Machine::LinuxX64, "Linux aarch64" => Machine::LinuxArm, s => bail!("there is no helper for the system of this server ({s})") };
    let program = helpers(machine).context("this build of RustGate has no helper for that server")?;
    let sum = short(&program);
    if line("RG-SUM=").as_ref() != Some(&sum) {
        run(&format!(r#"umask 077; cd "$d" && cat > new && chmod 700 new && mv -f new rustgate-mcp && echo {sum} > sum"#), &program).await?;
    }
    let path = format!("{dir}/door.sock");
    ensure!(path.len() < 100, "the home folder on the server has too long a name for this");
    site.door(Some((path.clone(), gate.clone())));
    if site.main.streamlocal_forward(&path).await.is_err() { site.door(None); bail!("the server does not allow this. Its setting AllowStreamLocalForwarding must be on") }
    let told = run(TELL, &[]).await?;
    Ok(told.lines().filter_map(|l| l.strip_prefix("RG-KNOWS=")).map(str::to_owned).collect())
}

impl Door {
    pub fn open(rt: &runtime::Handle, access: impl Fn() -> Option<Access> + Send + Sync + 'static, helpers: impl Fn(Machine) -> Option<Vec<u8>> + Send + Sync + 'static, gate: Gate, wake: impl Fn() + Send + Sync + 'static) -> Self {
        let (stage, access, wake) = (Arc::new(Mutex::new(Stage::Opening)), Arc::new(access), Arc::new(wake));
        let (s, a, g, w) = (stage.clone(), access.clone(), gate.clone(), wake.clone());
        rt.spawn(async move {
            let end = async { open(&*site(a()).await?, &g, &helpers).await }.await;
            if end.is_err() { g.close() }
            // It may have been closed meanwhile, before there was anything to clear away.
            let late = end.is_ok() && g.is_closed();
            *s.lock().expect("lock") = match end { Ok(v) => Stage::Open(v), Err(e) => Stage::Failed(format!("{e:#}")) };
            if late { clear(a()).await }
            w();
        });
        Self { gate, stage, rt: rt.clone(), close: access, wake }
    }

    pub fn stage(&self) -> Stage { self.stage.lock().expect("lock").clone() }
}

/// Takes everything out of the account again, except the small program.
async fn clear(a: Option<Access>) {
    let Ok(site) = site(a).await else { return };
    if let Some((path, _)) = site.door(None) { let _ = site.main.cancel_streamlocal_forward(path).await; }
    let _ = sh(&site, &format!("{PLACES}{FORGET}"), &[]).await;
}

impl Drop for Door {
    fn drop(&mut self) {
        // From here on nothing is answered, whatever becomes of the rest.
        self.gate.close();
        if matches!(self.stage(), Stage::Open(_)) {
            // Taken now: soon the session may be gone.
            let (a, wake) = ((self.close)(), self.wake.clone());
            self.rt.spawn(async move { clear(a).await; wake() });
        }
    }
}
