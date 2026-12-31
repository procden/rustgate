//! The helper for direct copies, for every kind of server. Packed into the program when it is built for release.

use std::io::Read as _;

use rustgate_proto::direct::Machine;

/// Empty for a machine without one, as in builds for development.
const WINDOWS: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/windows-x64"));
const LINUX_X64: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/linux-x64"));
const LINUX_ARM: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/linux-arm64"));

fn packed(m: Machine) -> &'static [u8] { match m { Machine::Windows => WINDOWS, Machine::LinuxX64 => LINUX_X64, Machine::LinuxArm => LINUX_ARM } }

pub fn there(m: Machine) -> bool { !packed(m).is_empty() }

pub fn any() -> bool { there(Machine::Windows) || there(Machine::LinuxX64) }

pub fn get(m: Machine) -> Option<Vec<u8>> {
    let mut out = vec![];
    flate2::read::DeflateDecoder::new(packed(m)).read_to_end(&mut out).ok().filter(|n| *n > 0)?;
    Some(out)
}
