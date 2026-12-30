//! Connections to servers, directly or through other SSH servers.

use std::{pin::Pin, sync::Arc, task::{Context, Poll}, time::Duration};

use anyhow::Context as _;
use rustgate_core::{Connection, model::host_port, trust::TrustStore};
use tokio::{io::{AsyncRead, AsyncWrite, ReadBuf}, net::TcpStream};

use crate::{Events, ssh};

pub(crate) trait Stream: AsyncRead + AsyncWrite + Unpin + Send + Sync {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + Sync> Stream for T {}
pub(crate) type Boxed = Box<dyn Stream>;

/// Opens connections the way one saved connection asks for.
#[derive(Clone)]
pub(crate) enum Dialer { Direct, Through(Arc<ssh::Handle>, String) }

impl Dialer {
    /// Signs in to the SSH server the connection goes through, if any.
    pub async fn new(c: &Connection, trust: &TrustStore, events: &Events) -> anyhow::Result<Self> {
        let Some(next) = &c.route else { return Ok(Self::Direct) };
        // Boxed because that server may itself be reached through another one.
        let session = Box::pin(ssh::sign_in(next, trust, events)).await.with_context(|| format!("through {}", next.display_name()))?;
        Ok(Self::Through(Arc::new(session), next.display_name().to_owned()))
    }

    pub async fn connect(&self, host: &str, port: u16, events: &Events) -> anyhow::Result<Boxed> {
        events.status(format!("Connecting to {}", host_port(host, port)));
        self.quietly(host, port).await
    }

    pub async fn quietly(&self, host: &str, port: u16) -> anyhow::Result<Boxed> {
        match self {
            Self::Direct => Ok(Box::new(tcp(host, port).await?)),
            Self::Through(session, name) => {
                let channel = session.channel_open_direct_tcpip(host, port.into(), "127.0.0.1", 0).await
                    .with_context(|| format!("{name} cannot reach {}", host_port(host, port)))?;
                Ok(Box::new(Tunnelled { stream: channel.into_stream(), _session: session.clone() }))
            }
        }
    }
}

/// Keeps the SSH session alive for as long as something runs through it.
struct Tunnelled<S> { stream: S, _session: Arc<ssh::Handle> }

impl<S: AsyncRead + Unpin> AsyncRead for Tunnelled<S> {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &mut ReadBuf<'_>) -> Poll<std::io::Result<()>> { Pin::new(&mut self.stream).poll_read(cx, b) }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Tunnelled<S> {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, b: &[u8]) -> Poll<std::io::Result<usize>> { Pin::new(&mut self.stream).poll_write(cx, b) }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> { Pin::new(&mut self.stream).poll_flush(cx) }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> { Pin::new(&mut self.stream).poll_shutdown(cx) }
}

pub(crate) async fn tcp(host: &str, port: u16) -> anyhow::Result<TcpStream> {
    let stream = tokio::time::timeout(Duration::from_secs(15), TcpStream::connect((host, port))).await
        .map_err(|_| anyhow::anyhow!("{} did not answer within 15 seconds", host_port(host, port)))?
        .with_context(|| format!("cannot connect to {}", host_port(host, port)))?;
    stream.set_nodelay(true)?;
    Ok(stream)
}
