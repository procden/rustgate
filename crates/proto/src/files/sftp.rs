//! Files over SSH.

use futures_util::stream::{FuturesOrdered, FuturesUnordered, StreamExt as _};
use russh::ChannelMsg;
use russh_sftp::{client::{RawSftpSession, error::Error}, protocol::{FileAttributes, FileMode, OpenFlags, StatusCode}};

use super::{Entry, Kind, Problem, copy::{Feed, PIECE, Sink, Split}};
use crate::ssh;

/// Pieces requested at once. Together 2 MiB, enough to fill fast connections over long distances.
const WINDOW: usize = 64;

pub(crate) struct Sftp {
    s: RawSftpSession,
    /// The connection, if this is the only thing it is used for.
    pub own: Option<std::sync::Arc<ssh::Handle>>,
}

impl From<Error> for Problem {
    fn from(e: Error) -> Self {
        match e {
            Error::Status(s) => Self::Refused(match s.status_code {
                StatusCode::NoSuchFile => "there is no such file or folder".into(),
                StatusCode::PermissionDenied => "permission denied".into(),
                StatusCode::ConnectionLost | StatusCode::NoConnection => return Self::Lost("the connection broke".into()),
                StatusCode::OpUnsupported => "the server does not support this".into(),
                _ if s.error_message.is_empty() || s.error_message == "Failure" => "the server refused".into(),
                _ => s.error_message,
            }),
            Error::Timeout => Self::Lost("the server did not answer in time".into()),
            e => Self::Lost(format!("the connection broke: {e}")),
        }
    }
}

fn entry(name: &str, a: &FileAttributes) -> Entry {
    let mode = FileMode::from_bits_truncate(a.permissions.unwrap_or(0) & 0xF000);
    let kind = if mode == FileMode::DIR { Kind::Folder } else if mode == FileMode::LNK { Kind::Link } else { Kind::File };
    Entry { name: name.into(), kind, size: a.size.unwrap_or(0), modified: a.mtime.map(i64::from), mode: a.permissions.map(|p| p & 0o7777), owner: a.uid.map(|u| u.to_string()).unwrap_or_default() }
}

impl Sftp {
    pub async fn open(handle: &ssh::Handle) -> Result<Self, Problem> {
        let lost = |e: russh::Error| if handle.is_closed() { Problem::Lost("the connection broke".into()) } else { Problem::Refused(format!("the server refused: {e}")) };
        let mut channel = handle.channel_open_session().await.map_err(lost)?;
        channel.request_subsystem(true, "sftp").await.map_err(lost)?;
        loop {
            match channel.wait().await {
                Some(ChannelMsg::Success) => break,
                Some(ChannelMsg::Failure | ChannelMsg::Close) | None => return Err(Problem::Refused("this server does not offer SFTP".into())),
                Some(_) => {}
            }
        }
        let s = RawSftpSession::new(channel.into_stream());
        s.set_timeout(60);
        s.init().await?;
        Ok(Self { s, own: None })
    }

    pub async fn home(&mut self) -> Result<String, Problem> {
        Ok(self.s.realpath(".").await?.files.into_iter().next().map_or_else(|| "/".into(), |f| f.filename))
    }

    pub async fn list(&mut self, path: &str) -> Result<Vec<Entry>, Problem> {
        let handle = self.s.opendir(path).await?.handle;
        let mut out = vec![];
        let end = loop {
            match self.s.readdir(handle.clone()).await {
                Ok(n) => for f in n.files {
                    if matches!(f.filename.as_str(), "." | "..") || f.filename.contains('/') { continue }
                    let mut e = entry(&f.filename, &f.attrs);
                    // The long form is meant for people, and the only place with the owner's name.
                    let mut words = f.longname.split_whitespace();
                    if words.next().is_some_and(|p| p.len() >= 10) && let Some(o) = words.nth(1) { e.owner = o.into() }
                    out.push(e);
                },
                Err(Error::Status(s)) if s.status_code == StatusCode::Eof => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        let _ = self.s.close(handle).await;
        end?;
        Ok(out)
    }

    pub async fn stat(&mut self, path: &str) -> Result<Entry, Problem> { Ok(entry(path.rsplit('/').next().unwrap_or_default(), &self.s.stat(path).await?.attrs)) }

    pub async fn make_folder(&mut self, path: &str) -> Result<(), Problem> { self.s.mkdir(path, FileAttributes::empty()).await?; Ok(()) }
    pub async fn rename(&mut self, from: &str, to: &str) -> Result<(), Problem> { self.s.rename(from, to).await?; Ok(()) }
    pub async fn remove_file(&mut self, path: &str) -> Result<(), Problem> { self.s.remove(path).await?; Ok(()) }
    pub async fn remove_folder(&mut self, path: &str) -> Result<(), Problem> { self.s.rmdir(path).await?; Ok(()) }

    pub async fn set_mode(&mut self, path: &str, mode: u32) -> Result<(), Problem> {
        self.s.setstat(path, FileAttributes { permissions: Some(mode), ..FileAttributes::empty() }).await?;
        Ok(())
    }

    pub async fn set_time(&mut self, path: &str, time: i64) -> Result<(), Problem> {
        let t = u32::try_from(time).ok();
        self.s.setstat(path, FileAttributes { atime: t, mtime: t, ..FileAttributes::empty() }).await?;
        Ok(())
    }

    pub async fn keep_alive(&mut self) -> Result<(), Problem> { Ok(()) }

    pub async fn download(&mut self, path: &str, offset: u64, sink: &mut Sink<'_>) -> Result<(), Problem> {
        let handle = self.s.open(path, OpenFlags::READ, FileAttributes::empty()).await?.handle;
        let size = self.s.fstat(handle.clone()).await.ok().and_then(|a| a.attrs.size).unwrap_or(0);
        let s = &self.s;
        let read = |at: u64, len: u32| { let handle = handle.clone(); async move { match s.read(handle, at, len).await {
            Ok(d) => Ok((at, d.data)),
            Err(Error::Status(e)) if e.status_code == StatusCode::Eof => Ok((at, vec![])),
            Err(e) => Err(e),
        } } };
        let end = async {
            // A small file needs few requests: one past its size finds the end.
            let window = usize::try_from(size.saturating_sub(offset) / PIECE as u64 + 2).unwrap_or(WINDOW).min(WINDOW);
            let (mut next, mut pieces) = (offset, FuturesOrdered::new());
            loop {
                while pieces.len() < window { pieces.push_back(read(next, PIECE as u32)); next += PIECE as u64 }
                let (at, mut data) = pieces.next().await.expect("never empty")?;
                if data.is_empty() { return Ok(()) }
                // A server may send less than asked. The rest is fetched before going on.
                while data.len() < PIECE {
                    let (_, more) = read(at + data.len() as u64, (PIECE - data.len()) as u32).await?;
                    if more.is_empty() { sink.put(&data).await?; return Ok(()) }
                    data.extend(more);
                }
                sink.put(&data).await?;
            }
        }.await;
        let _ = self.s.close(handle).await;
        end
    }

    pub async fn download_parts(&mut self, path: &str, split: &Split<'_>) -> Result<(), Problem> {
        let handle = self.s.open(path, OpenFlags::READ, FileAttributes::empty()).await?.handle;
        let s = &self.s;
        let read = |(mut at, n): (u64, u64)| { let handle = handle.clone(); async move {
            let end = at + n;
            // A server may send less than asked.
            while at < end {
                let d = s.read(handle.clone(), at, (end - at) as u32).await?.data;
                if d.is_empty() || d.len() as u64 > end - at { return Err(Problem::Lost("the server sent something else than asked".into())) }
                split.put(at, &d)?;
                at += d.len() as u64;
            }
            Ok(())
        } };
        let end = async {
            while let Some(part) = split.claim() {
                let mut pieces = FuturesUnordered::new();
                loop {
                    while pieces.len() < WINDOW && let Some(p) = split.piece(&part, PIECE as u64) { pieces.push(read(p)) }
                    match pieces.next().await { Some(r) => r?, None => break }
                }
            }
            Ok(())
        }.await;
        if !matches!(end, Err(Problem::Lost(_))) { let _ = self.s.close(handle).await; }
        end
    }

    pub async fn upload(&mut self, path: &str, offset: u64, feed: &mut Feed<'_>) -> Result<(), Problem> {
        let flags = OpenFlags::WRITE | OpenFlags::CREATE | if offset == 0 { OpenFlags::TRUNCATE } else { OpenFlags::empty() };
        let handle = self.s.open(path, flags, FileAttributes::empty()).await?.handle;
        let end: Result<(), Problem> = async {
            let (mut at, mut waiting) = (offset, FuturesUnordered::new());
            while let Some(piece) = feed.next().await? {
                while waiting.len() >= WINDOW { waiting.next().await.expect("not empty")?; }
                waiting.push(self.s.write_nowait(&handle, at, &piece)?);
                at += piece.len() as u64;
                feed.count(piece.len())?;
            }
            while let Some(r) = waiting.next().await { r?; }
            Ok(())
        }.await;
        let closed = self.s.close(handle).await;
        end?;
        // Some servers report a full disk only now.
        closed?;
        Ok(())
    }
}
