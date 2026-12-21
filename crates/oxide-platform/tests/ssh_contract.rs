#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::path::PathBuf;

use oxide_platform::ssh::{SshAgentEndpoint, WINDOWS_SSH_AGENT_PIPE, resolve_ssh_agent_endpoint};

#[test]
fn resolves_unix_and_windows_agent_endpoints_across_platforms() {
    // Unix: uses SSH_AUTH_SOCK when non-empty.
    assert_eq!(
        resolve_ssh_agent_endpoint(false, Some("/tmp/ssh-agent.sock"), |_| false),
        Some(SshAgentEndpoint::UnixSocket(PathBuf::from(
            "/tmp/ssh-agent.sock"
        )))
    );
    assert_eq!(resolve_ssh_agent_endpoint(false, Some(""), |_| true), None);
    assert_eq!(resolve_ssh_agent_endpoint(false, None, |_| true), None);

    // Windows: uses SSH_AUTH_SOCK if set (e.g. custom named pipe), else default pipe if present.
    assert_eq!(
        resolve_ssh_agent_endpoint(true, Some(r"\\.\pipe\custom-agent"), |_| false),
        Some(SshAgentEndpoint::NamedPipe(
            r"\\.\pipe\custom-agent".to_string()
        ))
    );
    assert_eq!(
        resolve_ssh_agent_endpoint(true, None, |pipe| pipe == WINDOWS_SSH_AGENT_PIPE),
        Some(SshAgentEndpoint::NamedPipe(
            WINDOWS_SSH_AGENT_PIPE.to_string()
        ))
    );
    assert_eq!(resolve_ssh_agent_endpoint(true, None, |_| false), None);
}
