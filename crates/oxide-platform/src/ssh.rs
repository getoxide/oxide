//! SSH agent transport across platforms (ADR-0031).

use std::io;
use std::path::PathBuf;
use std::pin::Pin;
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

use crate::imp::ssh as imp;

/// Default Windows OpenSSH agent named pipe.
pub const WINDOWS_SSH_AGENT_PIPE: &str = r"\\.\pipe\openssh-ssh-agent";

/// Where the OS's SSH agent listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SshAgentEndpoint {
    /// Unix domain socket path (`SSH_AUTH_SOCK`).
    UnixSocket(PathBuf),
    /// Windows OpenSSH named pipe (`\\.\pipe\openssh-ssh-agent` or `SSH_AUTH_SOCK`).
    NamedPipe(String),
}

/// Trait object for a bidirectional async SSH agent stream.
pub trait SshAgentStream: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> SshAgentStream for T {}

/// Boxed SSH agent stream implementing [`AsyncRead`] + [`AsyncWrite`].
pub struct BoxedSshAgentStream(Box<dyn SshAgentStream>);

impl BoxedSshAgentStream {
    pub(crate) fn new<S: SshAgentStream + 'static>(stream: S) -> Self {
        Self(Box::new(stream))
    }
}

impl AsyncRead for BoxedSshAgentStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.0).poll_read(cx, buf)
    }
}

impl AsyncWrite for BoxedSshAgentStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut *self.0).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.0).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut *self.0).poll_shutdown(cx)
    }
}

/// Pure endpoint resolution shared across macOS, Linux, and Windows.
pub fn resolve_ssh_agent_endpoint(
    is_windows: bool,
    ssh_auth_sock: Option<&str>,
    default_pipe_exists: impl FnOnce(&str) -> bool,
) -> Option<SshAgentEndpoint> {
    let env_value = ssh_auth_sock.map(str::trim).filter(|s| !s.is_empty());
    if is_windows {
        if let Some(pipe) = env_value {
            return Some(SshAgentEndpoint::NamedPipe(pipe.to_owned()));
        }
        if default_pipe_exists(WINDOWS_SSH_AGENT_PIPE) {
            return Some(SshAgentEndpoint::NamedPipe(
                WINDOWS_SSH_AGENT_PIPE.to_owned(),
            ));
        }
        return None;
    }
    env_value.map(|path| SshAgentEndpoint::UnixSocket(PathBuf::from(path)))
}

/// Returns the OS SSH agent endpoint if one is available.
///
/// - macOS / Linux: reads `SSH_AUTH_SOCK` if non-empty.
/// - Windows: uses `SSH_AUTH_SOCK` if set, otherwise `\\.\pipe\openssh-ssh-agent` when present.
pub fn ssh_agent_endpoint() -> Option<SshAgentEndpoint> {
    let sock = std::env::var("SSH_AUTH_SOCK").ok();
    resolve_ssh_agent_endpoint(cfg!(windows), sock.as_deref(), imp::named_pipe_exists)
}

/// Connects to the OS SSH agent at `endpoint`.
///
/// - macOS / Linux: connects to the Unix domain socket.
/// - Windows: connects to the named pipe.
pub async fn connect_ssh_agent(endpoint: &SshAgentEndpoint) -> io::Result<BoxedSshAgentStream> {
    imp::connect_ssh_agent(endpoint).await
}
