//! Core integration and security negative tests for hardened SSH file upload (ADR-0016).
#![allow(
    clippy::unwrap_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

mod support;

use oxide_core::{
    Core, ShellKind, SshTransferRunner, SshUploadCancel, SshUploadItem, SshUploadProgress,
    TerminalSettings, parse_ssh_upload_target, remote_upload_command, safe_remote_filename,
};
use std::path::{Path, PathBuf};
use std::sync::Arc;

fn write_fake_ssh(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("ssh");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    oxide_platform::fs::make_executable(&path).unwrap();
    path
}

#[test]
fn parses_transport_safe_flags_and_builds_hardened_arg_array() {
    let target = parse_ssh_upload_target(
        "env FOO=1 ssh -t -v -4 -p 2222 -i ~/.ssh/id_ed25519 -J jump -F /tmp/ssh_cfg -l deploy -S /tmp/mux -c aes256-gcm@openssh.com -b 127.0.0.1 -B eth0 -L 8080:localhost:80 -o ControlMaster=auto -o ServerAliveInterval=30 prod.example",
    )
    .unwrap();

    assert_eq!(target.destination, "prod.example");
    let args = target.build_args("echo ok");
    assert_eq!(
        args,
        vec![
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-T",
            "-4",
            "-p",
            "2222",
            "-i",
            "~/.ssh/id_ed25519",
            "-J",
            "jump",
            "-F",
            "/tmp/ssh_cfg",
            "-l",
            "deploy",
            "-S",
            "/tmp/mux",
            "-c",
            "aes256-gcm@openssh.com",
            "-b",
            "127.0.0.1",
            "-B",
            "eth0",
            "-o",
            "ControlMaster=auto",
            "-o",
            "ServerAliveInterval=30",
            "--",
            "prod.example",
            "echo ok",
        ]
    );
}

#[test]
fn strips_doas_and_sshpass_wrappers_in_upload_target() {
    let doas_target = parse_ssh_upload_target("doas -u ops ssh -p 2222 prod").unwrap();
    assert_eq!(doas_target.destination, "prod");
    assert_eq!(doas_target.forwarded_args, vec!["-p", "2222"]);

    for cmd in [
        "sshpass -p secret ssh prod",
        "sshpass -f /tmp/pw ssh prod",
        "sshpass -d 3 ssh prod",
        "sshpass -e SSHPASS ssh prod",
        "sshpass -P 'Password:' ssh prod",
    ] {
        let target = parse_ssh_upload_target(cmd).unwrap();
        assert_eq!(target.destination, "prod", "cmd: {cmd}");
    }
}

#[test]
fn rejects_dangerous_options_flag_injection_and_control_bytes() {
    for dangerous_opt in [
        "LocalCommand=id",
        "PermitLocalCommand=yes",
        "ProxyCommand=sh -c id",
        "RemoteCommand=id",
        "KnownHostsCommand=id",
        "Match=all",
        "UnknownOption=1",
    ] {
        let cmd = format!("ssh -o {dangerous_opt} user@host");
        let err = parse_ssh_upload_target(&cmd).unwrap_err();
        assert!(
            err.to_string().contains("not allowed"),
            "expected disallowed -o error for {dangerous_opt}, got: {err}"
        );
    }

    assert!(parse_ssh_upload_target("ssh -- -oProxyCommand=id").is_err());
    assert!(parse_ssh_upload_target("ssh -p 22 -").is_err());
    assert!(parse_ssh_upload_target("ssh user@host\0evil").is_err());
    assert!(parse_ssh_upload_target("ssh -i /tmp/key\x07 user@host").is_err());
    assert!(parse_ssh_upload_target("prod-wrapper-alias").is_err());
    assert!(parse_ssh_upload_target("mosh user@host").is_err());
    assert!(parse_ssh_upload_target("").is_err());
}

#[test]
fn generated_remote_filename_is_strictly_alphanumeric_dot_underscore_dash() {
    let name = safe_remote_filename(Path::new("/tmp/my evil $(id) 'file' name.png"));
    assert!(
        name.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-'),
        "unsafe remote filename: {name}"
    );
    assert!(!name.starts_with('-'));
    assert!(!name.starts_with('.'));
    assert!(name.ends_with(".png"));
}

#[test]
fn streams_file_in_chunks_reports_progress_and_cleans_up_temp_files() {
    if !support::unix_only("fake ssh shell script") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let bin_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let args_log = tmp.path().join("args.log");
    let stdin_dump = tmp.path().join("stdin.bin");
    let remote_drop_dir = tmp.path().join("remote_drops");
    std::fs::create_dir_all(&remote_drop_dir).unwrap();

    write_fake_ssh(
        &bin_dir,
        &format!(
            r#"
printf '%s\n' "$@" > "{args_log}"
cat > "{stdin_dump}"
remote_cmd=""
for a in "$@"; do remote_cmd="$a"; done
# Extract f="$d/<name>" from the remote command
name=$(printf '%s' "$remote_cmd" | sed -n 's/.*f="\$d\/\([^"]*\)".*/\1/p')
printf '%s/%s\n' "{remote_dir}" "$name"
"#,
            args_log = args_log.display(),
            stdin_dump = stdin_dump.display(),
            remote_dir = remote_drop_dir.display(),
        ),
    );

    let core = Core::open(tmp.path().join("core")).unwrap();
    core.set_ssh_search_path(Some(vec![bin_dir]));
    let payload: Vec<u8> = (0..200_000).map(|i| (i % 251) as u8).collect();
    let temp_file = tmp.path().join("pasted-image.png");
    let keep_file = tmp.path().join("user-doc.txt");
    std::fs::write(&temp_file, &payload).unwrap();
    std::fs::write(&keep_file, b"hello remote").unwrap();

    let mut progress_events: Vec<SshUploadProgress> = Vec::new();
    let cancel = SshUploadCancel::new();
    let remote_paths = core
        .upload_ssh_files(
            "ssh -p 2222 -o ControlMaster=auto user@prod",
            &[
                SshUploadItem {
                    path: temp_file.clone(),
                    remove_after: true,
                },
                SshUploadItem {
                    path: keep_file.clone(),
                    remove_after: false,
                },
            ],
            &cancel,
            |p| progress_events.push(p),
        )
        .unwrap();

    assert_eq!(remote_paths.len(), 2);
    assert!(remote_paths[0].starts_with(&remote_drop_dir.to_string_lossy().to_string()));
    assert!(!temp_file.exists(), "temp clipboard file must be deleted");
    assert!(keep_file.exists(), "user dropped file must not be deleted");
    assert_eq!(std::fs::read(&stdin_dump).unwrap(), b"hello remote");

    let recorded_args = std::fs::read_to_string(&args_log).unwrap();
    let lines: Vec<&str> = recorded_args.lines().collect();
    assert_eq!(
        &lines[..8],
        &[
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-T",
            "-p",
            "2222",
            "-o"
        ]
    );
    assert!(lines.contains(&"--"));
    assert!(lines.contains(&"user@prod"));

    // First file (200 KB) must have produced multiple progress updates up to 200_000.
    let first_file_updates: Vec<_> = progress_events
        .iter()
        .filter(|p| p.file_index == 0)
        .collect();
    assert!(first_file_updates.len() >= 3);
    assert_eq!(first_file_updates.last().unwrap().bytes_sent, 200_000);
    assert_eq!(first_file_updates.last().unwrap().total_bytes, 200_000);
}

#[test]
fn cancellation_kills_child_process_and_cleans_up_temp_files() {
    if !support::unix_only("fake ssh shell script") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let bin_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let pid_file = tmp.path().join("ssh.pid");

    write_fake_ssh(
        &bin_dir,
        &format!(
            r#"
echo $$ > "{pid_file}"
sleep 30
"#,
            pid_file = pid_file.display()
        ),
    );

    let core = Core::open(tmp.path().join("core")).unwrap();
    core.set_ssh_search_path(Some(vec![bin_dir]));
    let temp_file = tmp.path().join("large.bin");
    std::fs::write(&temp_file, vec![42u8; 100_000]).unwrap();

    let cancel = SshUploadCancel::new();
    let cancel_clone = cancel.clone();
    let err = core
        .upload_ssh_files(
            "ssh user@prod",
            &[SshUploadItem {
                path: temp_file.clone(),
                remove_after: true,
            }],
            &cancel,
            move |p| {
                if p.bytes_sent > 0 {
                    cancel_clone.cancel();
                }
            },
        )
        .unwrap_err();

    assert!(err.to_string().contains("cancelled"), "got: {err}");
    assert!(
        !temp_file.exists(),
        "cancelled upload must still delete temp file"
    );

    if let Ok(pid_str) = std::fs::read_to_string(&pid_file) {
        let pid = pid_str.trim();
        let status = oxide_platform::command::os_command("sh")
            .args(["-c", &format!("kill -0 {pid} 2>/dev/null")])
            .status()
            .unwrap();
        assert!(
            !status.success(),
            "cancelled ssh child {pid} is still alive"
        );
    }
}

#[test]
fn enforces_settings_size_limit_and_rejects_non_regular_files() {
    let tmp = tempfile::tempdir().unwrap();
    let core = Core::open(tmp.path().join("core")).unwrap();
    core.set_terminal_settings(TerminalSettings {
        shell: ShellKind::Default,
        load_user_config: true,
        ssh_upload_max_mb: 1,
    })
    .unwrap();

    let too_big = tmp.path().join("huge.bin");
    std::fs::write(&too_big, vec![0u8; 2 * 1024 * 1024]).unwrap();
    let cancel = SshUploadCancel::new();
    let err = core
        .upload_ssh_files(
            "ssh user@prod",
            &[SshUploadItem {
                path: too_big,
                remove_after: false,
            }],
            &cancel,
            |_| {},
        )
        .unwrap_err();
    assert!(err.to_string().contains("exceeds the 1 MiB"), "got: {err}");

    let dir_path = tmp.path().join("a-dir");
    std::fs::create_dir_all(&dir_path).unwrap();
    let dir_err = core
        .upload_ssh_files(
            "ssh user@prod",
            &[SshUploadItem {
                path: dir_path,
                remove_after: false,
            }],
            &cancel,
            |_| {},
        )
        .unwrap_err();
    assert!(
        dir_err.to_string().contains("not a regular file"),
        "got: {dir_err}"
    );
}

#[test]
fn bounds_stderr_and_redacts_url_credentials() {
    if !support::unix_only("fake ssh shell script") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let bin_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();

    write_fake_ssh(
        &bin_dir,
        r#"
printf 'Permission denied (publickey) via https://alice:super-secret-pass@proxy.internal:8443/path\n' >&2
printf '%10000s' '' | tr ' ' 'x' >&2
exit 255
"#,
    );

    let core = Core::open(tmp.path().join("core")).unwrap();
    core.set_ssh_search_path(Some(vec![bin_dir]));
    let f = tmp.path().join("note.txt");
    std::fs::write(&f, b"hi").unwrap();
    let err = core
        .upload_ssh_files(
            "ssh user@prod",
            &[SshUploadItem {
                path: f,
                remove_after: false,
            }],
            &SshUploadCancel::new(),
            |_| {},
        )
        .unwrap_err()
        .to_string();

    assert!(
        !err.contains("super-secret-pass"),
        "password leaked in error: {err}"
    );
    assert!(
        err.contains("ControlMaster auto"),
        "missing ControlMaster hint: {err}"
    );
    assert!(
        err.len() <= 9000,
        "stderr was not bounded: {} bytes",
        err.len()
    );
}

#[test]
fn remote_command_enforces_private_dir_and_rejects_symlinks() {
    if !support::unix_only("POSIX sh directory ownership and symlink checks") {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let xdg_dir = tmp.path().join("xdg");
    std::fs::create_dir_all(&xdg_dir).unwrap();

    let safe_name = safe_remote_filename(Path::new("shot.png"));
    let remote_cmd = remote_upload_command(&safe_name).unwrap();

    // 1. Valid directory creation: creates 0700 dir and 0600 file.
    let out = oxide_platform::command::os_command("sh")
        .args(["-c", &remote_cmd])
        .env("XDG_RUNTIME_DIR", &xdg_dir)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .and_then(|mut child| {
            use std::io::Write;
            child.stdin.take().unwrap().write_all(b"png-bytes").unwrap();
            child.wait_with_output()
        })
        .unwrap();
    assert!(out.status.success(), "remote cmd failed: {:?}", out);
    let created_path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    assert!(created_path.is_file());
    assert_eq!(support::mode(&created_path), 0o600);
    assert_eq!(support::mode(created_path.parent().unwrap()), 0o700);

    // 2. Symlink at drop dir path must be rejected by `[ ! -L "$d" ]`.
    let drop_dir = created_path.parent().unwrap().to_path_buf();
    std::fs::remove_dir_all(&drop_dir).unwrap();
    let decoy = tmp.path().join("decoy");
    std::fs::create_dir_all(&decoy).unwrap();
    support::symlink(&decoy, &drop_dir);

    let sym_out = oxide_platform::command::os_command("sh")
        .args(["-c", &remote_cmd])
        .env("XDG_RUNTIME_DIR", &xdg_dir)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert!(
        !sym_out.status.success(),
        "symlink drop dir must be rejected"
    );
}

#[test]
fn core_allows_injecting_custom_ssh_transfer_runner() {
    struct StubRunner;
    impl SshTransferRunner for StubRunner {
        fn upload_files(
            &self,
            _ssh_command: &str,
            items: &[SshUploadItem],
            _max_bytes: u64,
            _cancel: &SshUploadCancel,
            on_progress: &mut dyn FnMut(SshUploadProgress),
        ) -> oxide_core::Result<Vec<String>> {
            on_progress(SshUploadProgress {
                file_index: 0,
                file_count: items.len(),
                file_name: "stub.png".into(),
                bytes_sent: 10,
                total_bytes: 10,
            });
            Ok(vec!["/tmp/oxide-drops-1000/stub.png".into()])
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let core = Core::open(tmp.path().join("core")).unwrap();
    core.set_ssh_transfer_runner(Arc::new(StubRunner));

    let temp_file = tmp.path().join("temp.png");
    std::fs::write(&temp_file, b"1234567890").unwrap();
    let mut seen = Vec::new();
    let paths = core
        .upload_ssh_files(
            "ssh user@host",
            &[SshUploadItem {
                path: temp_file.clone(),
                remove_after: true,
            }],
            &SshUploadCancel::new(),
            |p| seen.push(p),
        )
        .unwrap();
    assert_eq!(paths, vec!["/tmp/oxide-drops-1000/stub.png"]);
    assert_eq!(seen.len(), 1);
    assert!(
        !temp_file.exists(),
        "Core must clean up temp files even with injected runner"
    );
}

#[test]
fn target_detects_control_path_and_builds_control_check_and_upload_args() {
    let plain = parse_ssh_upload_target("ssh matteo@192.168.58.105").unwrap();
    assert!(!plain.has_control_path_or_socket());

    let cm_path = Path::new("/Users/m/.oxide/ssh/%C");
    assert_eq!(
        plain.build_control_check_args(cm_path).unwrap(),
        vec![
            "-O",
            "check",
            "-o",
            "ControlPath=/Users/m/.oxide/ssh/%C",
            "--",
            "matteo@192.168.58.105",
        ]
    );
    assert_eq!(
        plain.build_args_with_control_path("echo ok", Some(cm_path)),
        vec![
            "-o",
            "BatchMode=yes",
            "-o",
            "ConnectTimeout=10",
            "-T",
            "-o",
            "ControlPath=/Users/m/.oxide/ssh/%C",
            "--",
            "matteo@192.168.58.105",
            "echo ok",
        ]
    );

    let with_s = parse_ssh_upload_target("ssh -S /tmp/mux matteo@host").unwrap();
    assert!(with_s.has_control_path_or_socket());

    let with_cp = parse_ssh_upload_target("ssh -o ControlPath=/tmp/mux matteo@host").unwrap();
    assert!(with_cp.has_control_path_or_socket());
}

fn connect_loopback_sftp_server() -> (
    support::ssh_server::TestSshServer,
    tempfile::TempDir,
    tempfile::TempDir,
    Core,
    oxide_core::SshConnectionInfo,
) {
    use oxide_core::{
        LockExt as _, SecretError, SshAuthMode, SshConnectOptions, SshConnectOutcome, SshHostDraft,
        SshHostTarget, SshTrustedHostKey, System,
    };
    use std::collections::HashMap;
    use std::sync::Mutex;
    use support::ssh_server::{TestSshServer, TestSshServerConfig};

    #[derive(Default)]
    struct MemorySecretsSystem {
        secrets: Mutex<HashMap<(String, String), String>>,
    }

    impl System for MemorySecretsSystem {
        fn open_url(&self, _url: &str) {}
        fn open_path(&self, _path: &Path) {}
        fn reveal_in_finder(&self, _path: &Path) {}
        fn store_secret(
            &self,
            service: &str,
            account: &str,
            value: &str,
        ) -> Result<(), SecretError> {
            self.secrets
                .lock_recover()
                .insert((service.to_owned(), account.to_owned()), value.to_owned());
            Ok(())
        }
        fn load_secret(&self, service: &str, account: &str) -> Result<Option<String>, SecretError> {
            Ok(self
                .secrets
                .lock_recover()
                .get(&(service.to_owned(), account.to_owned()))
                .cloned())
        }
        fn delete_secret(&self, service: &str, account: &str) -> Result<(), SecretError> {
            self.secrets
                .lock_recover()
                .remove(&(service.to_owned(), account.to_owned()));
            Ok(())
        }
    }

    let server = TestSshServer::start(TestSshServerConfig::new("test").with_password("pw"));
    let home = tempfile::tempdir().unwrap();
    let user_home = tempfile::tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));
    core.set_ssh_search_path(Some(Vec::new()));
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: "sftp-test".into(),
            address: "127.0.0.1".into(),
            user: "test".into(),
            port: server.port().to_string(),
            auth_mode: SshAuthMode::Password,
            key_file: String::new(),
            jump_host: String::new(),
            password: "pw".into(),
            ..Default::default()
        },
    )
    .unwrap();

    let target = SshHostTarget::Oxide("sftp-test".to_owned());
    let SshConnectOutcome::HostKeyUnknown {
        host,
        port,
        algorithm,
        key_base64,
        ..
    } = core
        .connect_ssh_host(&target, SshConnectOptions::default())
        .unwrap()
    else {
        panic!("expected HostKeyUnknown");
    };
    let SshConnectOutcome::Connected(info) = core
        .connect_ssh_host(
            &target,
            SshConnectOptions {
                trust_host_key: Some(SshTrustedHostKey {
                    host,
                    port,
                    algorithm,
                    key_base64,
                }),
                ..Default::default()
            },
        )
        .unwrap()
    else {
        panic!("expected Connected");
    };
    (server, home, user_home, core, info)
}

#[test]
fn sftp_upload_streams_into_0700_drop_dir_reports_progress_and_cleans_temp_files() {
    let (server, _home, _user_home, core, info) = connect_loopback_sftp_server();

    let local_dir = tempfile::tempdir().unwrap();
    let temp_img = local_dir.path().join("pasted-1.png");
    let local_doc = local_dir.path().join("notes & draft.txt");
    let img_bytes = vec![0x89, b'P', b'N', b'G', 1, 2, 3, 4];
    let doc_bytes = vec![b'x'; 100 * 1024];
    std::fs::write(&temp_img, &img_bytes).unwrap();
    std::fs::write(&local_doc, &doc_bytes).unwrap();

    let mut progress = Vec::new();
    let cancel = SshUploadCancel::new();
    let remote_paths = core
        .upload_ssh_files_sftp(
            &info.connection_key,
            &[
                SshUploadItem {
                    path: temp_img.clone(),
                    remove_after: true,
                },
                SshUploadItem {
                    path: local_doc.clone(),
                    remove_after: false,
                },
            ],
            &cancel,
            |p| progress.push(p),
        )
        .unwrap();

    assert_eq!(remote_paths.len(), 2);
    assert!(remote_paths[0].starts_with("/home/test/.oxide-drops/oxide-"));
    assert!(remote_paths[0].ends_with(".png"));
    assert!(remote_paths[1].starts_with("/home/test/.oxide-drops/oxide-"));
    assert!(remote_paths[1].ends_with(".txt"));
    assert_eq!(
        server.sftp_permissions("/home/test/.oxide-drops"),
        Some(0o700)
    );
    assert_eq!(
        server.sftp_file_bytes(&remote_paths[0]).as_deref(),
        Some(img_bytes.as_slice())
    );
    assert_eq!(
        server.sftp_file_bytes(&remote_paths[1]).as_deref(),
        Some(doc_bytes.as_slice())
    );
    assert!(!temp_img.exists(), "temp image must be cleaned up");
    assert!(local_doc.exists(), "dropped local file must be preserved");
    assert!(!progress.is_empty());
    assert_eq!(progress.last().unwrap().file_index, 1);
    assert_eq!(progress.last().unwrap().file_count, 2);
    assert_eq!(progress.last().unwrap().bytes_sent, doc_bytes.len() as u64);
}

#[test]
fn sftp_upload_rejects_symlink_and_wrong_owner_and_tightens_loose_permissions() {
    // 1. Symlink drop dir is rejected and temp file is cleaned up.
    let (server, _home, _user_home, core, info) = connect_loopback_sftp_server();
    server.insert_sftp_symlink("/home/test/.oxide-drops", "/tmp/evil", 1000);

    let local_dir = tempfile::tempdir().unwrap();
    let temp_img = local_dir.path().join("shot.png");
    std::fs::write(&temp_img, b"png").unwrap();

    let err = core
        .upload_ssh_files_sftp(
            &info.connection_key,
            &[SshUploadItem {
                path: temp_img.clone(),
                remove_after: true,
            }],
            &SshUploadCancel::new(),
            |_| {},
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("symbolic link"),
        "expected symlink rejection, got {err}"
    );
    assert!(!temp_img.exists(), "temp file must be cleaned up on error");

    // 2. Wrong-owner drop dir is rejected.
    let (server2, _home2, _user_home2, core2, info2) = connect_loopback_sftp_server();
    server2.insert_sftp_dir("/home/test/.oxide-drops", 0o700, 9999);
    let file2 = local_dir.path().join("doc.txt");
    std::fs::write(&file2, b"hello").unwrap();
    let err2 = core2
        .upload_ssh_files_sftp(
            &info2.connection_key,
            &[SshUploadItem {
                path: file2.clone(),
                remove_after: false,
            }],
            &SshUploadCancel::new(),
            |_| {},
        )
        .unwrap_err();
    assert!(
        err2.to_string().contains("not owned"),
        "expected ownership rejection, got {err2}"
    );

    // 3. Existing group/world-accessible drop dir owned by the user is tightened to 0700.
    let (server3, _home3, _user_home3, core3, info3) = connect_loopback_sftp_server();
    server3.insert_sftp_dir("/home/test/.oxide-drops", 0o755, 1000);
    let remote_paths = core3
        .upload_ssh_files_sftp(
            &info3.connection_key,
            &[SshUploadItem {
                path: file2,
                remove_after: false,
            }],
            &SshUploadCancel::new(),
            |_| {},
        )
        .unwrap();
    assert_eq!(remote_paths.len(), 1);
    assert_eq!(
        server3.sftp_permissions("/home/test/.oxide-drops"),
        Some(0o700)
    );
}

#[test]
fn sftp_upload_enforces_size_limit_and_cancellation_cleans_up_temp_files() {
    let (server, _home, _user_home, core, info) = connect_loopback_sftp_server();
    core.set_terminal_settings(TerminalSettings {
        shell: ShellKind::Default,
        load_user_config: true,
        ssh_upload_max_mb: 1,
    })
    .unwrap();

    let local_dir = tempfile::tempdir().unwrap();
    let oversized = local_dir.path().join("huge.bin");
    std::fs::write(&oversized, vec![b'a'; 1024 * 1024 + 1]).unwrap();

    let err = core
        .upload_ssh_files_sftp(
            &info.connection_key,
            &[SshUploadItem {
                path: oversized.clone(),
                remove_after: true,
            }],
            &SshUploadCancel::new(),
            |_| {},
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("exceeds"),
        "expected size-limit error, got {err}"
    );
    assert!(
        !oversized.exists(),
        "oversized temp file must be cleaned up"
    );

    // Cancellation mid-stream removes temp file and cleans up partial remote file.
    let multi_chunk = local_dir.path().join("stream.bin");
    std::fs::write(&multi_chunk, vec![b'z'; 256 * 1024]).unwrap();
    let cancel = SshUploadCancel::new();
    let cancel_cb = cancel.clone();
    let err = core
        .upload_ssh_files_sftp(
            &info.connection_key,
            &[SshUploadItem {
                path: multi_chunk.clone(),
                remove_after: true,
            }],
            &cancel,
            move |p| {
                if p.bytes_sent > 0 {
                    cancel_cb.cancel();
                }
            },
        )
        .unwrap_err();
    assert!(
        err.to_string().contains("cancelled"),
        "expected cancellation error, got {err}"
    );
    assert!(
        !multi_chunk.exists(),
        "cancelled temp file must be cleaned up"
    );
    let _ = server;
}
