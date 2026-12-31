//! Copies files straight from one server to another.
//!
//! RustGate puts this small program on both servers, together with a folder that serves as a mailbox: it
//! writes there what is to be done, and reads how far it is. The two programs then talk to each other
//! alone, so the copy goes on even when RustGate is closed.
//!
//! On a Windows desktop it can also tell which AI agents run there, while the user looks at them.

#[cfg(feature = "engine")]
pub mod copy;
#[cfg(all(feature = "engine", unix))]
pub mod keys;
#[cfg(feature = "engine")]
pub mod link;
#[cfg(all(feature = "engine", unix))]
pub mod mcp;
#[cfg(feature = "engine")]
pub mod run;
#[cfg(feature = "engine")]
pub mod watch;

use std::{io, path::Path};

use serde::{Deserialize, Serialize, de::DeserializeOwned};

/// Both programs and RustGate must be of the same kind.
pub const VERSION: u32 = 1;

/// Names of the files in a mailbox.
pub mod file {
    pub const JOB: &str = "job.json";
    pub const LINK: &str = "link.json";
    pub const ANSWER: &str = "answer.json";
    pub const STOP: &str = "stop";
    pub const STATUS: &str = "status.json";
    /// The temporary key of one copy, and the only server it is for.
    pub const KEY: &str = "key";
    pub const HOSTS: &str = "hosts";
    /// The public half of the temporary key, which is let in.
    pub const ALLOW: &str = "allow";
    /// Named by whoever works here now. An older process that still hangs on a dead connection gives way.
    pub const TURN: &str = "turn";
    /// The AI agents on a desktop, what RustGate asks for there, and the answer.
    pub const AGENTS: &str = "agents.txt";
    pub const ORDER: &str = "order.json";
    pub const SAID: &str = "said.txt";
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub version: u32,
    pub id: String,
    /// Known to both sides only.
    pub token: String,
    pub role: Role,
    /// Seconds since 1970 after which everything stops.
    pub until: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Role {
    Send(Source),
    Receive { folder: Folder, existing: Option<Existing> },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Source {
    Paths(Vec<String>),
    /// What the user copied with Ctrl+C on a Windows desktop.
    Clipboard,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Folder {
    Path(String),
    /// Asks the user on the desktop where this runs.
    Ask,
}

/// What to do with a file that exists already.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Existing { Replace, Skip, KeepBoth }

/// The way that is to be tried now. A higher number replaces the one before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Try { pub number: u32, pub link: Link }

/// How this side reaches the other one.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Link {
    /// Signs in to the other server with the temporary key.
    Ssh { host: String, port: u16, user: String },
    /// Waits for the other side, and tells its own address in the status.
    Listen { relay: bool },
    Dial { address: String, relay: bool },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub phase: Phase,
    /// The name of what is copied.
    pub name: String,
    pub done: u64,
    pub total: u64,
    pub files: (usize, usize),
    /// Files that were left alone because they existed.
    pub skipped: usize,
    /// Links to folders and other things that cannot be copied.
    pub left_out: usize,
    /// Whether a file with the same name was met.
    pub met: bool,
    pub via: Via,
    /// Where the other side can reach this one, once it listens.
    pub address: Option<String>,
    /// Where the files go, once known.
    pub folder: String,
    /// Whether this computer has a program for SSH.
    pub ssh: bool,
    /// Grows while the program is alive.
    pub beat: u64,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Phase {
    /// Waits to be told how to reach the other side.
    #[default]
    Ready,
    /// The user is being asked for a folder.
    Asking,
    Connecting,
    /// This way does not lead there. Waits for another one.
    Unreachable(String),
    Copying,
    /// This file exists. Goes on once there is an answer.
    Conflict(String),
    Done,
    Failed(String),
    Stopped,
}

impl Phase { pub fn over(&self) -> bool { matches!(self, Phase::Done | Phase::Failed(_) | Phase::Stopped) } }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Via {
    #[default]
    None,
    Ssh,
    /// From one server to the other.
    Direct,
    /// Through a relay, which only sees encrypted data.
    Relay,
}

/// Something the user wants from the agents on a desktop. A higher number is a new wish.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Order { pub number: u32, pub wish: Wish }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Wish {
    /// What differs from the last commit in this folder.
    Changes { folder: String },
    /// How one file differs.
    Difference { folder: String, path: String, new: bool },
    /// Opens a window with an agent.
    Start { program: String, folder: String },
}

/// Reads one file of a mailbox. `None` if it is not there or was only written in part.
pub fn read<T: DeserializeOwned>(dir: &Path, name: &str) -> Option<T> { serde_json::from_slice(&std::fs::read(dir.join(name)).ok()?).ok() }

pub fn write<T: Serialize>(dir: &Path, name: &str, value: &T) -> io::Result<()> { std::fs::write(dir.join(name), serde_json::to_vec(value)?) }
