use std::io;
use std::path::Path;

use tokio::net::windows::named_pipe::ClientOptions;

use crate::ssh::{BoxedSshAgentStream, SshAgentEndpoint};

pub fn named_pipe_exists(pipe: &str) -> bool {
    Path::new(pipe).exists()
}

pub async fn connect_ssh_agent(endpoint: &SshAgentEndpoint) -> io::Result<BoxedSshAgentStream> {
    match endpoint {
        SshAgentEndpoint::NamedPipe(pipe) => {
            let client = ClientOptions::new().open(pipe)?;
            Ok(BoxedSshAgentStream::new(client))
        }
        SshAgentEndpoint::UnixSocket(_) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "Unix socket SSH agent is only supported on Unix",
        )),
    }
}
