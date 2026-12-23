use std::path::PathBuf;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("database is at version {found}, newer than this build supports ({supported})")]
    DatabaseTooNew { found: u32, supported: u32 },
    #[error("path is outside the checkout: {0}")]
    InvalidPath(String),
    #[error("terminal error: {0}")]
    Terminal(String),
    /// The user stopped a Command block that still waited for a prompt, so it never ran. The user
    /// asked for it: the UI does not show it as an error.
    #[error("the Command block was stopped before the shell read it")]
    CommandBlockStopped,
    #[error("{0}")]
    Git(String),
    #[error("{0}")]
    Github(String),
    #[error("{0}")]
    Editor(String),
    /// A field or an entry of the SSH hosts added in Oxide; the message is shown as it is.
    #[error("{0}")]
    SshHost(String),
    /// A link from repository content to a host outside the allowlist: the UI shows the host
    /// and asks before opening it.
    #[error("Unlisted link host: {host}")]
    UnlistedLinkHost { host: String },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    /// Whether this error indicates the target file no longer exists on disk or over SFTP.
    pub fn is_not_found(&self) -> bool {
        match self {
            Self::Io { source, .. } => source.kind() == std::io::ErrorKind::NotFound,
            Self::SshHost(msg) => {
                let lower = msg.to_ascii_lowercase();
                lower.contains("no such file") || lower.contains("not found")
            }
            _ => false,
        }
    }
}
