//! Local language servers. Core owns process lifetime and stdio framing; the editor owns LSP.
use crate::{Core, Error, Result};
use crossbeam_channel::{Receiver, bounded};
use oxide_platform::bounded_lines::{BoundedLines, LOG_LINE_CAP, read_bounded_line};
use oxide_platform::child::attach_child_to_job;
use oxide_platform::command::find_in;
use oxide_platform::diag;
use oxide_platform::diag::SenderExt as _;
use oxide_platform::process::{release_job, spawn_in_own_group, terminate_group};
use oxide_platform::registry::{ProcessRegistry, SHUTDOWN_GRACE};
use oxide_platform::sync::LockExt as _;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const MAX_MESSAGE: usize = 8 * 1024 * 1024;
const LANGUAGES: [(&str, &str, &str, &[&str]); 5] = [
    (
        "python",
        "Python · Pyright",
        "pyright-langserver",
        &["--stdio"],
    ),
    ("cpp", "C / C++ · clangd", "clangd", &[]),
    (
        "typescript",
        "JavaScript / TypeScript",
        "typescript-language-server",
        &["--stdio"],
    ),
    ("rust", "Rust · rust-analyzer", "rust-analyzer", &[]),
    ("java", "Java · jdtls", "jdtls", &[]),
];

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LanguageServerConfig {
    pub command: String,
    pub args: Vec<String>,
    pub interpreter: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageTool {
    pub language: String,
    pub name: String,
    pub config: LanguageServerConfig,
    pub installed: bool,
    pub resolved_path: Option<String>,
    pub install_command: String,
    pub documentation: String,
    pub custom: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageServerSummary {
    pub id: u32,
    pub root: String,
    pub language: String,
    pub initialization_options: String,
}

#[allow(clippy::needless_pass_by_value)]
fn failure(message: impl ToString) -> Error {
    Error::Editor(message.to_string())
}

fn definition(language: &str) -> Result<(&'static str, &'static str, &'static [&'static str])> {
    LANGUAGES
        .iter()
        .find(|d| d.0 == language)
        .map(|d| (d.1, d.2, d.3))
        .ok_or_else(|| failure("Unsupported language server."))
}

fn configurations(home: &Path) -> HashMap<String, LanguageServerConfig> {
    std::fs::read(home.join("language-servers.json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn resolve(program: &str, home: &Path) -> Option<PathBuf> {
    let mut directories = vec![
        home.join("tools/language-servers/python/node_modules/.bin"),
        home.join("tools/language-servers/typescript/node_modules/.bin"),
        home.join("tools/language-servers/bin"),
    ];
    let user_home = if cfg!(windows) {
        std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
    } else {
        std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))
    };
    if let Some(user) = user_home {
        let user = PathBuf::from(user);
        directories.push(user.join(".cargo/bin"));
        if !cfg!(windows) {
            directories.push(user.join(".local/bin"));
        }
    }
    if !cfg!(windows) {
        directories.extend([
            PathBuf::from("/usr/local/bin"),
            PathBuf::from("/opt/homebrew/bin"),
        ]);
    }
    directories.extend(oxide_platform::system::llvm_dirs());
    directories.extend(std::env::split_paths(
        &std::env::var_os("PATH").unwrap_or_default(),
    ));
    find_in(
        &std::env::join_paths(directories).ok()?,
        OsStr::new(program),
        std::env::var_os("PATHEXT").as_deref(),
    )
}

fn normalize_language_id(language: &str) -> Result<String> {
    let normalized = language.trim().to_ascii_lowercase();
    if normalized.is_empty()
        || normalized
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '/' || c == '\\')
    {
        return Err(failure(
            "Enter a valid language name (for example: go, java, ruby).",
        ));
    }
    Ok(normalized)
}

fn custom_language_label(id: &str) -> String {
    let mut chars = id.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut label = String::new();
    label.extend(first.to_uppercase());
    label.push_str(chars.as_str());
    format!("{label} · Custom")
}

pub fn tools(home: &Path) -> Vec<LanguageTool> {
    let saved = configurations(home);
    let python_prefix = home
        .join("tools")
        .join("language-servers")
        .join("python")
        .to_string_lossy()
        .replace('"', "");
    let ts_prefix = home
        .join("tools")
        .join("language-servers")
        .join("typescript")
        .to_string_lossy()
        .replace('"', "");
    let mut list: Vec<LanguageTool> = LANGUAGES
        .iter()
        .map(|(id, name, command, args)| {
            let config = saved
                .get(*id)
                .cloned()
                .unwrap_or_else(|| LanguageServerConfig {
                    command: command.to_string(),
                    args: args.iter().map(|s| s.to_string()).collect(),
                    interpreter: None,
                });
            let resolved = resolve(&config.command, home);
            let install_command = match *id {
                "python" => format!(
                    "npm install --ignore-scripts --prefix \"{python_prefix}\" pyright@1.1.414"
                ),
                "typescript" => format!(
                    "npm install --ignore-scripts --prefix \"{ts_prefix}\" typescript@6.0.3 typescript-language-server@6.0.2"
                ),
                "rust" => "rustup component add rust-analyzer".into(),
                "java" if cfg!(target_os = "macos") => "brew install jdtls".into(),
                "java" => "Install jdtls from https://github.com/eclipse-jdtls/eclipse.jdt.ls".into(),
                _ if cfg!(windows) => "winget install --id LLVM.LLVM --exact".into(),
                _ if cfg!(target_os = "macos") => "brew install llvm".into(),
                _ => "sudo apt install clangd".into(),
            };
            let documentation = match *id {
                "python" => "https://github.com/microsoft/pyright/blob/main/docs/installation.md",
                "typescript" => {
                    "https://github.com/typescript-language-server/typescript-language-server"
                }
                "rust" => "https://rust-analyzer.github.io/book/installation.html",
                "java" => "https://github.com/eclipse-jdtls/eclipse.jdt.ls",
                _ => "https://clangd.llvm.org/installation",
            };
            LanguageTool {
                language: id.to_string(),
                name: name.to_string(),
                installed: resolved.is_some(),
                resolved_path: resolved.map(|p| p.to_string_lossy().into_owned()),
                config,
                install_command,
                documentation: documentation.into(),
                custom: false,
            }
        })
        .collect();

    let mut custom_keys: Vec<String> = saved
        .keys()
        .filter(|key| !LANGUAGES.iter().any(|(id, ..)| *id == key.as_str()))
        .cloned()
        .collect();
    custom_keys.sort();
    for key in custom_keys {
        if let Some(config) = saved.get(&key).cloned() {
            let resolved = resolve(&config.command, home);
            list.push(LanguageTool {
                name: custom_language_label(&key),
                language: key,
                installed: resolved.is_some(),
                resolved_path: resolved.map(|p| p.to_string_lossy().into_owned()),
                config,
                install_command: String::new(),
                documentation: String::new(),
                custom: true,
            });
        }
    }
    list
}

pub fn configure(home: &Path, language: &str, mut config: LanguageServerConfig) -> Result<()> {
    let language = normalize_language_id(language)?;
    let command = config.command.trim();
    if command.is_empty()
        || command.chars().any(char::is_control)
        || config.args.iter().any(|a| a.chars().any(char::is_control))
    {
        return Err(failure("Enter an executable path and valid arguments."));
    }
    // A path with directories must be absolute: a relative one would depend on the app's
    // working directory. A bare name is looked up in the same places the server starts from.
    let given = Path::new(command);
    if given.components().count() > 1 && !given.is_absolute() {
        return Err(failure("Enter the full path of the executable."));
    }
    // The absolute path as found, symlinks left in place: `~/.cargo/bin/rust-analyzer` is a
    // proxy that dispatches on its own name, and a Homebrew link must survive an upgrade. A
    // symlink is followed only to check that it ends at a regular file.
    let resolved = resolve(command, home)
        .and_then(|found| std::path::absolute(found).ok())
        .filter(|found| found.is_file())
        .ok_or_else(|| failure(format!("{command} is not an existing executable file.")))?;
    config.command = dunce::simplified(&resolved).to_string_lossy().into_owned();
    let path = home.join("language-servers.json");
    let mut saved: HashMap<String, LanguageServerConfig> = if path.exists() {
        serde_json::from_slice(&std::fs::read(&path).map_err(failure)?)
            .map_err(|e| failure(format!("Repair language-servers.json before saving: {e}")))?
    } else {
        HashMap::new()
    };
    saved.insert(language, config);
    write_configurations(home, &saved)
}

pub fn remove(home: &Path, language: &str) -> Result<()> {
    let language = normalize_language_id(language)?;
    let path = home.join("language-servers.json");
    if !path.exists() {
        return Ok(());
    }
    let mut saved: HashMap<String, LanguageServerConfig> =
        serde_json::from_slice(&std::fs::read(&path).map_err(failure)?)
            .map_err(|e| failure(format!("Repair language-servers.json before saving: {e}")))?;
    if saved.remove(&language).is_some() {
        write_configurations(home, &saved)?;
    }
    Ok(())
}

fn write_configurations(home: &Path, saved: &HashMap<String, LanguageServerConfig>) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(home).map_err(failure)?;
    file.write_all(&serde_json::to_vec_pretty(saved).map_err(failure)?)
        .map_err(failure)?;
    file.persist(home.join("language-servers.json"))
        .map_err(failure)?;
    Ok(())
}

pub struct LanguageServers {
    next_id: AtomicU32,
    sessions: Mutex<HashMap<u32, Arc<Session>>>,
    install_lock: Mutex<()>,
}
impl Default for LanguageServers {
    fn default() -> Self {
        Self {
            next_id: AtomicU32::new(1),
            sessions: Mutex::new(HashMap::new()),
            install_lock: Mutex::new(()),
        }
    }
}
struct Session {
    child: Mutex<Child>,
    input: Mutex<ChildStdin>,
    registry: Arc<ProcessRegistry>,
    pid: i32,
}
impl Session {
    fn stop(&self) {
        let mut child = self.child.lock_recover();
        terminate_group(self.pid, SHUTDOWN_GRACE, || {
            diag::best_effort("try_wait", child.try_wait());
        });
        diag::best_effort("wait", child.wait());
        release_job(self.pid);
        self.registry.unregister(self.pid);
    }
}
impl LanguageServers {
    pub fn install(
        &self,
        home: &Path,
        language: &str,
        progress: impl Fn(&str),
    ) -> Result<LanguageTool> {
        definition(language)?;
        let _lock = self.install_lock.lock_recover();
        crate::language_install::install(home, language, &progress)?;
        tools(home)
            .into_iter()
            .find(|t| t.language == language)
            .ok_or_else(|| failure("Unknown language"))
    }
    pub fn start(
        &self,
        home: &Path,
        root: &Path,
        language: &str,
        registry: Arc<ProcessRegistry>,
    ) -> Result<(LanguageServerSummary, Receiver<String>)> {
        let tool = tools(home)
            .into_iter()
            .find(|t| t.language == language)
            .ok_or_else(|| failure(format!("{language} has no language server tool")))?;
        let executable = tool.resolved_path.ok_or_else(|| {
            failure(format!(
                "{} is not installed. Install it from the language button in the Code status bar.",
                tool.name
            ))
        })?;
        let root = dunce::simplified(root);
        let mut command = oxide_platform::command::resolved_command(&executable);
        command
            .args(tool.config.args)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let node = home.join("tools/node");
        let mut paths = vec![node.clone(), node.join("bin")];
        paths.extend(std::env::split_paths(
            &std::env::var_os("PATH").unwrap_or_default(),
        ));
        if let Ok(path) = std::env::join_paths(paths) {
            command.env("PATH", path);
        }
        let mut child = spawn_in_own_group(&mut command).spawn().map_err(failure)?;
        attach_child_to_job(&mut child).map_err(failure)?;
        let pid = child.id() as i32;
        registry.register(pid, &executable);
        let (Some(input), Some(output), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            diag::best_effort("kill", child.kill());
            registry.unregister(pid);
            return Err(failure("language server pipes were not available"));
        };
        let session = Arc::new(Session {
            child: Mutex::new(child),
            input: Mutex::new(input),
            registry,
            pid,
        });
        let (sender, receiver) = bounded(128);
        let errors = sender.clone();
        #[derive(Default)]
        struct StderrCapture {
            lines: Vec<String>,
            done: bool,
        }
        let stderr_capture = Arc::new((Mutex::new(StderrCapture::default()), Condvar::new()));
        let stderr_capture_reader = Arc::clone(&stderr_capture);
        std::thread::spawn(move || {
            let mut reader = BufReader::new(output);
            let exit_err = loop {
                match read_message(&mut reader) {
                    Ok(Some(message)) => {
                        if sender.send(message).is_err() {
                            return;
                        }
                    }
                    Ok(None) => break None,
                    Err(err) => break Some(err.to_string()),
                }
            };
            let (lock, cvar) = &*stderr_capture_reader;
            let deadline = Instant::now() + Duration::from_millis(250);
            let guard = lock.lock_recover();
            let (capture, _) = cvar
                .wait_timeout_while(
                    guard,
                    deadline.saturating_duration_since(Instant::now()),
                    |s| !s.done,
                )
                .unwrap_or_else(|e| e.into_inner());
            let stderr_reason = if capture.lines.is_empty() {
                None
            } else {
                Some(
                    capture
                        .lines
                        .join("\n")
                        .chars()
                        .take(600)
                        .collect::<String>(),
                )
            };
            let reason = stderr_reason.or(exit_err);
            let params = match reason {
                Some(message) => serde_json::json!({ "message": message }),
                None => serde_json::json!({}),
            };
            sender.tell(
                serde_json::json!({"jsonrpc":"2.0", "method":"$/oxide/serverExited", "params": params})
                    .to_string(),
            );
        });
        std::thread::spawn(move || {
            let mut stderr = BufReader::new(stderr);
            for line in
                BoundedLines::new(&mut stderr, LOG_LINE_CAP).map_while(std::result::Result::ok)
            {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    let (lock, _) = &*stderr_capture;
                    let mut capture = lock.lock_recover();
                    if capture.lines.len() >= 8 {
                        capture.lines.remove(0);
                    }
                    capture
                        .lines
                        .push(trimmed.chars().take(300).collect::<String>());
                }
                if errors.send(serde_json::json!({"jsonrpc":"2.0", "method":"window/logMessage", "params":{"type":4,"message":line.chars().take(2000).collect::<String>()}}).to_string()).is_err() { break; }
            }
            {
                let (lock, cvar) = &*stderr_capture;
                let mut capture = lock.lock_recover();
                capture.done = true;
                cvar.notify_all();
            }
            // A line over the cap ends the log feed; keep emptying the pipe so the server never blocks.
            diag::best_effort("copy", std::io::copy(&mut stderr, &mut std::io::sink()));
        });
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.sessions.lock_recover().insert(id, session);
        Ok((
            LanguageServerSummary {
                id,
                root: root.to_string_lossy().into_owned(),
                language: language.into(),
                initialization_options: if language == "typescript" {
                    let local = root.join("node_modules/typescript/lib/tsserver.js");
                    let managed = home.join(
                        "tools/language-servers/typescript/node_modules/typescript/lib/tsserver.js",
                    );
                    let sdk = if local.is_file() {
                        Some(local)
                    } else if managed.is_file() {
                        Some(managed)
                    } else {
                        None
                    };
                    serde_json::json!({"hostInfo":"oxide","tsserver":{"path":sdk.map(|path| path.to_string_lossy().into_owned())}}).to_string()
                } else if language == "rust" {
                    let threads = std::thread::available_parallelism()
                        .map(|n| (n.get() / 2).clamp(1, 4))
                        .unwrap_or(2);
                    serde_json::json!({
                        "cachePriming": { "enable": false },
                        "lru": { "capacity": 64 },
                        "numThreads": threads,
                        "cargo": { "targetDir": true },
                        "files": { "excludeDirs": [".git", "target", "node_modules"] }
                    })
                    .to_string()
                } else {
                    "{}".into()
                },
            },
            receiver,
        ))
    }
    pub fn send(&self, id: u32, message: &str) -> Result<()> {
        if message.len() > MAX_MESSAGE {
            return Err(failure("Language server message is too large."));
        }
        serde_json::from_str::<serde_json::Value>(message).map_err(failure)?;
        let session = self
            .sessions
            .lock_recover()
            .get(&id)
            .cloned()
            .ok_or_else(|| failure("Language server stopped."))?;
        let mut input = session.input.lock_recover();
        write!(
            input,
            "Content-Length: {}\r\n\r\n{}",
            message.len(),
            message
        )
        .and_then(|_| input.flush())
        .map_err(failure)
    }
    pub fn stop(&self, id: u32) {
        if let Some(session) = self.sessions.lock_recover().remove(&id) {
            session.stop();
        }
    }
    pub fn shutdown(&self) {
        let sessions: Vec<_> = self
            .sessions
            .lock_recover()
            .drain()
            .map(|(_, s)| s)
            .collect();
        for session in sessions {
            session.stop();
        }
    }
}

/// LSP headers may include Content-Type. Length is in bytes and may span arbitrary pipe reads.
fn read_message(reader: &mut impl BufRead) -> std::io::Result<Option<String>> {
    let mut length = None;
    let mut total = 0;
    loop {
        let mut line = Vec::new();
        if !read_bounded_line(reader, &mut line, LOG_LINE_CAP)? {
            return Ok(None);
        }
        let header = String::from_utf8_lossy(&line);
        // The terminator is stripped by the reader; count it back for the total.
        total += header.len() + 2;
        if total > 8192 {
            return Err(std::io::Error::other("LSP header too large"));
        }
        if header.trim().is_empty() {
            break;
        }
        if let Some((name, value)) = header.split_once(':')
            && name.eq_ignore_ascii_case("Content-Length")
        {
            length = value.trim().parse::<usize>().ok();
        }
    }
    let length = length
        .filter(|n| *n <= MAX_MESSAGE)
        .ok_or_else(|| std::io::Error::other("Invalid LSP Content-Length"))?;
    let mut bytes = vec![0; length];
    reader.read_exact(&mut bytes)?;
    String::from_utf8(bytes)
        .map(Some)
        .map_err(std::io::Error::other)
}

impl Core {
    pub fn language_tools(&self) -> Vec<LanguageTool> {
        tools(&self.home)
    }

    pub fn configure_language_server(
        &self,
        language: &str,
        config: LanguageServerConfig,
    ) -> Result<()> {
        configure(&self.home, language, config)
    }

    pub fn remove_language_server(&self, language: &str) -> Result<()> {
        remove(&self.home, language)
    }

    pub fn install_language_support(
        &self,
        language: &str,
        progress: impl Fn(&str),
    ) -> Result<LanguageTool> {
        self.language_servers
            .install(&self.home, language, progress)
    }

    pub fn start_language_server(
        &self,
        project_id: u32,
        language: &str,
    ) -> Result<(LanguageServerSummary, Receiver<String>)> {
        if !self.project_trusted(project_id)? {
            return Err(Error::Editor(
                "Trust this Project before starting a language server.".into(),
            ));
        }
        let root = PathBuf::from(self.checkout_path(project_id)?);
        self.language_servers
            .start(&self.home, &root, language, Arc::clone(&self.processes))
    }

    pub fn language_server_message(&self, id: u32, message: &str) -> Result<()> {
        self.language_servers.send(id, message)
    }

    pub fn stop_language_server(&self, id: u32) {
        self.language_servers.stop(id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reads_utf8_byte_lengths_multiple_messages_and_content_type() {
        let first = "{\"text\":\"è\"}";
        let wire = format!(
            "Content-Type: application/vscode-jsonrpc; charset=utf-8\r\nContent-Length: {}\r\n\r\n{}Content-Length: 2\r\n\r\n{{}}",
            first.len(),
            first
        );
        let mut reader = std::io::Cursor::new(wire);
        assert_eq!(read_message(&mut reader).unwrap().as_deref(), Some(first));
        assert_eq!(read_message(&mut reader).unwrap().as_deref(), Some("{}"));
        assert!(read_message(&mut reader).unwrap().is_none());
    }
    fn config(command: &str, args: &[&str]) -> LanguageServerConfig {
        LanguageServerConfig {
            command: command.into(),
            args: args.iter().map(|a| (*a).into()).collect(),
            interpreter: None,
        }
    }

    #[test]
    fn configuring_refuses_a_missing_executable_a_directory_and_a_relative_path() {
        let home = tempfile::tempdir().unwrap();
        let missing = home.path().join("nope");
        for command in [
            missing.to_string_lossy().into_owned(),
            home.path().to_string_lossy().into_owned(),
            "definitely-not-installed-oxide-ls".into(),
            "./relative/server".into(),
            "bad\ncommand".into(),
        ] {
            assert!(
                configure(home.path(), "python", config(&command, &[])).is_err(),
                "{command}"
            );
        }
        assert!(!home.path().join("language-servers.json").exists());
    }

    #[test]
    fn configuring_refuses_control_characters_in_arguments() {
        let home = tempfile::tempdir().unwrap();
        let executable = std::env::current_exe().unwrap();
        let command = executable.to_string_lossy();
        for argument in ["a\nb", "a\0b", "a\u{1b}[0m"] {
            assert!(configure(home.path(), "python", config(&command, &[argument])).is_err());
        }
    }

    #[test]
    fn configuring_keeps_a_symlink_as_given_and_refuses_a_dangling_one() {
        use crate::test_support::symlink;
        if !crate::test_support::unix_only("symlinks and sh scripts") {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        // `rust-analyzer` in `~/.cargo/bin` is a link to `rustup`, which acts on its own name.
        let real = bin.join("rustup");
        std::fs::write(&real, "#!/bin/sh\n").unwrap();
        oxide_platform::fs::make_executable(&real).unwrap();
        let link = bin.join("rust-analyzer");
        symlink(&real, &link);
        let dangling = bin.join("gone");
        symlink(&bin.join("missing"), &dangling);

        configure(home.path(), "rust", config(&link.to_string_lossy(), &[])).unwrap();
        assert!(
            configure(
                home.path(),
                "python",
                config(&dangling.to_string_lossy(), &[])
            )
            .is_err()
        );

        let saved: HashMap<String, LanguageServerConfig> = serde_json::from_slice(
            &std::fs::read(home.path().join("language-servers.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(saved["rust"].command, link.to_string_lossy());
    }

    #[test]
    fn configuring_stores_the_resolved_absolute_path() {
        let home = tempfile::tempdir().unwrap();
        let executable = std::env::current_exe().unwrap();
        configure(
            home.path(),
            "python",
            config(
                &format!("  {}  ", executable.to_string_lossy()),
                &["--stdio"],
            ),
        )
        .unwrap();
        let saved = configurations(home.path());
        let stored = Path::new(&saved["python"].command);
        assert!(stored.is_absolute() && stored.is_file());
        assert_eq!(saved["python"].args, ["--stdio"]);
    }

    /// A server that never ends its header line must fail the session, not fill memory.
    #[test]
    fn a_header_line_over_the_cap_is_an_error_with_bounded_memory() {
        struct Endless(usize);
        impl std::io::Read for Endless {
            fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
                self.0 += out.len();
                assert!(
                    self.0 < 10 * 1024 * 1024,
                    "reader kept consuming past the cap"
                );
                out.fill(b'x');
                Ok(out.len())
            }
        }
        let mut reader = BufReader::new(Endless(0));
        let error = read_message(&mut reader).unwrap_err();
        assert!(oxide_platform::bounded_lines::is_line_too_long(&error));
    }
    #[test]
    fn rejects_unbounded_messages_and_invalid_utf8() {
        assert!(
            read_message(&mut std::io::Cursor::new(
                "Content-Length: 999999999\r\n\r\n"
            ))
            .is_err()
        );
        assert!(read_message(&mut std::io::Cursor::new(b"Content-Length: 1\r\n\r\n\xff")).is_err());
    }

    #[test]
    fn captures_stderr_when_server_exits_immediately() {
        if !crate::test_support::unix_only("sh script") {
            return;
        }
        let home = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let script = home.path().join("fake-rust-analyzer");
        std::fs::write(
            &script,
            "#!/bin/sh\necho \"error: Unknown binary 'rust-analyzer' in official toolchain '1.100.1'.\" >&2\nexit 1\n",
        )
        .unwrap();
        oxide_platform::fs::make_executable(&script).unwrap();
        configure(home.path(), "rust", config(&script.to_string_lossy(), &[])).unwrap();

        let servers = LanguageServers::default();
        let registry = Arc::new(ProcessRegistry::open(home.path().join("pids.json")));
        let (_summary, rx) = servers
            .start(home.path(), root.path(), "rust", registry)
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut exit_message = None;
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(raw) => {
                    let val: serde_json::Value = serde_json::from_str(&raw).unwrap();
                    if val.get("method").and_then(|m| m.as_str()) == Some("$/oxide/serverExited") {
                        exit_message = val
                            .pointer("/params/message")
                            .and_then(|m| m.as_str())
                            .map(str::to_string);
                        break;
                    }
                }
                Err(_) => continue,
            }
        }
        servers.shutdown();
        let msg = exit_message.expect("expected $/oxide/serverExited message");
        assert!(
            msg.contains("Unknown binary 'rust-analyzer'"),
            "expected stderr in exit reason, got: {msg}"
        );
    }

    #[test]
    fn includes_java_and_custom_language_servers() {
        let home = tempfile::tempdir().unwrap();
        let initial = tools(home.path());
        assert!(initial.iter().any(|t| t.language == "java" && !t.custom));

        let executable = std::env::current_exe().unwrap();
        configure(
            home.path(),
            "  Go  ",
            config(&executable.to_string_lossy(), &[]),
        )
        .unwrap();
        assert!(configure(home.path(), "bad lang", config("echo", &[])).is_err());

        let updated = tools(home.path());
        let go_tool = updated
            .iter()
            .find(|t| t.language == "go")
            .expect("custom go language tool");
        assert!(go_tool.custom);
        assert!(go_tool.installed);
        assert_eq!(go_tool.name, "Go · Custom");

        remove(home.path(), "go").unwrap();
        assert!(!tools(home.path()).iter().any(|t| t.language == "go"));
    }

    #[test]
    fn rust_language_server_uses_memory_bounded_initialization_options() {
        let home = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let script = home.path().join(if cfg!(windows) {
            "fake-ra.cmd"
        } else {
            "fake-ra.sh"
        });
        std::fs::write(
            &script,
            if cfg!(windows) {
                "@echo off\r\n"
            } else {
                "#!/bin/sh\nsleep 1\n"
            },
        )
        .unwrap();
        oxide_platform::fs::make_executable(&script).unwrap();
        configure(home.path(), "rust", config(&script.to_string_lossy(), &[])).unwrap();
        let servers = LanguageServers::default();
        let (summary, _rx) = servers
            .start(
                home.path(),
                workspace.path(),
                "rust",
                Arc::new(ProcessRegistry::open(home.path().join("pids.json"))),
            )
            .unwrap();
        let opts: serde_json::Value =
            serde_json::from_str(&summary.initialization_options).unwrap();
        assert_eq!(opts["cachePriming"]["enable"], false);
        assert_eq!(opts["lru"]["capacity"], 64);
        assert_eq!(opts["cargo"]["targetDir"], true);
        assert!(
            opts["files"]["excludeDirs"]
                .as_array()
                .is_some_and(|dirs| dirs.iter().any(|d| d == "target"))
        );
        servers.shutdown();
    }
}
