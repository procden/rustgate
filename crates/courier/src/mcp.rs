//! Connects an AI agent on this server with RustGate, which has opened a socket beside this program.

use std::{io::{Read, Write}, net::Shutdown, os::unix::net::UnixStream};

use anyhow::{Context as _, Result};

fn pass(mut from: impl Read, mut to: impl Write) {
    let mut b = vec![0; 64 * 1024];
    while let Ok(n @ 1..) = from.read(&mut b) { if to.write_all(&b[..n]).and_then(|()| to.flush()).is_err() { break } }
}

pub fn run() -> Result<()> {
    let door = std::env::current_exe()?.with_file_name("door.sock");
    let s = UnixStream::connect(door).context("RustGate is not connected to this server, or its user has not opened their computer to AI agents")?;
    let (near, far) = (s.try_clone()?, s.try_clone()?);
    std::thread::spawn(move || { pass(std::io::stdin(), near); let _ = s.shutdown(Shutdown::Write); });
    // Ends when RustGate does, even while the agent still waits for its input.
    pass(far, std::io::stdout());
    Ok(())
}
