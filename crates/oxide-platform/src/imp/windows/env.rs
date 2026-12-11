//! The process environment on Windows: the app starts with the session's `PATH`.

/// Nothing to merge: the session's `PATH` is already the user's.
pub fn inherit_login_shell_path() {}

/// Returns `%SystemRoot%\System32\OpenSSH\ssh.exe` when present on disk.
pub fn fallback_ssh_executable() -> Option<std::path::PathBuf> {
    let root = std::env::var("SystemRoot")
        .ok()
        .filter(|r| !r.is_empty())
        .unwrap_or_else(|| "C:\\Windows".to_string());
    let candidate = std::path::PathBuf::from(root.trim_end_matches('\\'))
        .join("System32")
        .join("OpenSSH")
        .join("ssh.exe");
    candidate.is_file().then_some(candidate)
}
