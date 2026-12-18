use std::io;

use tokio::net::UnixStream;

use crate::ssh::{BoxedSshAgentStream, SshAgentEndpoint};

pub fn named_pipe_exists(_pipe: &str) -> bool {
    false
}

pub async fn connect_ssh_agent(endpoint: &SshAgentEndpoint) -> io::Result<BoxedSshAgentStream> {
    match endpoint {
        SshAgentEndpoint::UnixSocket(path) => {
            let stream = UnixStream::connect(path).await?;
            Ok(BoxedSshAgentStream::new(stream))
        }
        SshAgentEndpoint::NamedPipe(_) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "named pipe SSH agent is only supported on Windows",
        )),
    }
}
