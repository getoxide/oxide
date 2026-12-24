#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

mod support;

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use oxide_core::{
    Core, LockExt as _, SecretError, SshAuthMode, SshConnectOptions, SshConnectOutcome,
    SshHostDraft, SshHostTarget, SshTrustedHostKey, System,
};
use support::ssh_server::{TestSshServer, TestSshServerConfig};
use tempfile::tempdir;

#[derive(Default)]
struct MemorySecretsSystem {
    secrets: Mutex<HashMap<(String, String), String>>,
}

impl System for MemorySecretsSystem {
    fn open_url(&self, _url: &str) {}
    fn open_path(&self, _path: &std::path::Path) {}
    fn reveal_in_finder(&self, _path: &std::path::Path) {}
    fn store_secret(&self, service: &str, account: &str, value: &str) -> Result<(), SecretError> {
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

fn connect_test_host(core: &Core, port: u16, alias: &str) -> String {
    core.save_ssh_host(
        None,
        &SshHostDraft {
            alias: alias.to_owned(),
            address: "127.0.0.1".to_owned(),
            user: "alice".to_owned(),
            port: port.to_string(),
            auth_mode: SshAuthMode::Password,
            password: "pw".to_owned(),
            ..Default::default()
        },
    )
    .unwrap();

    let target = SshHostTarget::Oxide(alias.to_owned());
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
    info.connection_key
}

fn wait_for_bytes(rx: &crossbeam_channel::Receiver<Vec<u8>>, needle: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    while std::time::Instant::now() < deadline {
        if let Ok(chunk) = rx.recv_timeout(Duration::from_millis(50)) {
            out.extend_from_slice(&chunk);
            if out.windows(needle.len()).any(|w| w == needle) {
                return out;
            }
        }
    }
    out
}

#[test]
fn ssh_terminal_installs_ephemeral_hook_and_tracks_remote_cwd_and_blocks() {
    let server = TestSshServer::start(TestSshServerConfig::new("alice").with_password("pw"));
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));

    let key = connect_test_host(&core, server.port(), "box-blocks");
    let term = core.open_ssh_terminal_in_cwd(&key, 80, 24, None).unwrap();
    let rx = core.subscribe_terminal(term.id).unwrap();
    let place_rx = core.subscribe_terminal_place(term.id).unwrap();

    // Ephemeral POSIX hook is written to the remote PTY without touching user dotfiles.
    let init_out = wait_for_bytes(&rx, b"_oxide_rearm");
    let init_str = String::from_utf8_lossy(&init_out);
    assert!(init_str.contains("633;Oxide;ssh-info;"));
    assert!(init_str.contains("_oxide_precmd"));
    assert!(init_str.contains("_oxide_prompt_command"));

    // Simulate remote shell emitting ssh-info + prompt marker for a remote POSIX path.
    core.write_terminal(
        term.id,
        b"\x1b]633;Oxide;ssh-info;4242;pts/7\x07\x1b]633;Oxide;prompt;/home/alice/remote-app\x07",
    )
    .unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut moved = false;
    while std::time::Instant::now() < deadline {
        if let Ok(place) = place_rx.recv_timeout(Duration::from_millis(50))
            && place.folder == "/home/alice/remote-app"
        {
            assert_eq!(place.project_id, None);
            assert_eq!(place.repository, None);
            moved = true;
            break;
        }
    }
    assert!(
        moved,
        "expected remote prompt marker to update terminal_place"
    );

    // Running a Command block emits POSIX block_script and updates cwd on end marker.
    core.run_terminal_block(term.id, "cd /var/log && ls", "blk-1")
        .unwrap();
    let block_out = wait_for_bytes(&rx, b"blk-1");
    let block_str = String::from_utf8_lossy(&block_out);
    assert!(block_str.contains("_oxide_token='blk-1'"));

    core.write_terminal(term.id, b"\x1b]633;Oxide;blk-1;end;0;/var/log\x07")
        .unwrap();

    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut ended_at_var_log = false;
    while std::time::Instant::now() < deadline {
        if core.terminal_place(term.id).unwrap().folder == "/var/log" {
            ended_at_var_log = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        ended_at_var_log,
        "expected block end marker to update remote cwd to /var/log"
    );

    core.close_terminal(term.id).unwrap();
    core.disconnect_ssh_host(&key).unwrap();
}

/// The test server marks no prompt by itself, so the block waits until it is stopped.
#[test]
fn stopping_a_waiting_ssh_block_answers_that_it_was_stopped() {
    let server = TestSshServer::start(TestSshServerConfig::new("alice").with_password("pw"));
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));
    let key = connect_test_host(&core, server.port(), "box-stop");
    let term = core.open_ssh_terminal_in_cwd(&key, 80, 24, None).unwrap();

    let result = std::thread::scope(|scope| {
        let block = scope.spawn(|| core.run_terminal_block(term.id, "ls", "blk-stop"));
        // A stop sent before the block is queued does nothing, so stop until the block answers.
        while !block.is_finished() {
            core.write_terminal(term.id, b"\x03").unwrap();
            std::thread::sleep(Duration::from_millis(20));
        }
        block.join().unwrap()
    });

    assert!(
        matches!(result, Err(oxide_core::Error::CommandBlockStopped)),
        "{result:?}"
    );
    core.close_terminal(term.id).unwrap();
    core.disconnect_ssh_host(&key).unwrap();
}

#[test]
fn ssh_terminal_probes_remote_foreground_programs_over_exec() {
    let server = TestSshServer::start(
        TestSshServerConfig::new("alice")
            .with_password("pw")
            .with_exec_responder(|cmd| {
                if cmd.contains("ps ") {
                    b"  100   100   100 pts/7    -zsh\n  201   201   201 pts/7    claude\n  301   301   301 pts/8    vim\n  401   401   500 pts/7    node\n".to_vec()
                } else {
                    Vec::new()
                }
            }),
    );
    let home = tempdir().unwrap();
    let user_home = tempdir().unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    core.set_system(Arc::new(MemorySecretsSystem::default()));

    let key = connect_test_host(&core, server.port(), "box-ps");
    let term = core.open_ssh_terminal_in_cwd(&key, 80, 24, None).unwrap();
    let rx = core.subscribe_terminal(term.id).unwrap();

    core.write_terminal(
        term.id,
        b"\x1b]633;Oxide;ssh-info;100;pts/7\x07\x1b]633;Oxide;prompt;/home/alice\x07",
    )
    .unwrap();
    wait_for_bytes(&rx, b"ssh-info;100;pts/7");
    // Give follow() a moment to record RemoteShellInfo.
    std::thread::sleep(Duration::from_millis(50));

    let programs = core.terminal_running_programs(&[term.id]);
    assert_eq!(programs, vec!["claude".to_string()]);

    core.close_terminal(term.id).unwrap();
    core.disconnect_ssh_host(&key).unwrap();
}
