//! Stop on a Local servers entry: Core interrupts a program of one of its own Terminals as Ctrl+C
//! would, and refuses every other pid (ADR-0034).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

mod support;

use std::time::{Duration, Instant};

use oxide_core::{Core, LocalServers, ShellKind, TerminalSettings, TerminalSummary};

const WAIT: Duration = Duration::from_secs(30);

/// A server that listens on a free loopback port until Ctrl+C. Not `http.server`, which looks its
/// host name up first and hung for over 30 seconds on CI's macOS runner.
const SERVER: &str = "\
import socket
import time

server = socket.socket()
server.bind(('127.0.0.1', 0))
server.listen()
print('Listening', flush=True)
try:
    time.sleep(600)
except KeyboardInterrupt:
    print('Interrupted', flush=True)
";

/// Bash, and zsh where it is installed: CI's Linux runner has none.
fn shells() -> Vec<ShellKind> {
    let tmp = tempfile::tempdir().unwrap();
    let available = Core::open(tmp.path().join("oxide"))
        .unwrap()
        .available_shells();
    [ShellKind::Bash, ShellKind::Zsh]
        .into_iter()
        .filter(|kind| {
            let installed = available.iter().any(|shell| shell.kind == *kind);
            if !installed {
                eprintln!("skipped {kind:?}: not installed here");
            }
            installed
        })
        .collect()
}

/// A Core and one Terminal running `shell`, with everything it has printed.
struct Shell {
    core: Core,
    terminal: TerminalSummary,
    output: crossbeam_channel::Receiver<Vec<u8>>,
    seen: String,
    _home: tempfile::TempDir,
}

impl Drop for Shell {
    fn drop(&mut self) {
        self.core.shutdown();
    }
}

impl Shell {
    fn start(kind: ShellKind) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("user");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("server.py"), SERVER).unwrap();
        let core = Core::open_with_user_home(tmp.path().join("oxide"), &home).unwrap();
        core.set_terminal_settings(TerminalSettings {
            shell: kind,
            load_user_config: false,
            ..Default::default()
        })
        .unwrap();
        let terminal = core.start_block_terminal(None).unwrap();
        let output = core.subscribe_terminal(terminal.id).unwrap();
        let places = core.subscribe_terminal_place(terminal.id).unwrap();
        places.recv_timeout(WAIT).unwrap();
        Self {
            core,
            terminal,
            output,
            seen: String::new(),
            _home: tmp,
        }
    }

    /// Reads output until `text` has been printed.
    fn wait_for(&mut self, text: &str) {
        let deadline = Instant::now() + WAIT;
        while !self.seen.contains(text) {
            assert!(
                Instant::now() < deadline,
                "never printed {text:?}: {:?}",
                self.seen
            );
            if let Ok(chunk) = self.output.recv_timeout(Duration::from_millis(100)) {
                self.seen.push_str(&String::from_utf8_lossy(&chunk));
            }
        }
    }

    fn run(&self, command: &str, token: &str) {
        self.core
            .run_terminal_block(self.terminal.id, command, token)
            .unwrap();
    }

    /// The local servers of one Footer reading.
    fn servers(&self) -> LocalServers {
        let (_, servers) = self.core.footer_reading().unwrap();
        servers.expect("the listening ports are readable")
    }

    /// The pids of the programs named `name` in the Terminal.
    fn programs(&self, name: &str) -> Vec<u32> {
        let servers = self.servers();
        servers
            .terminals
            .iter()
            .filter(|terminal| terminal.terminal_id == self.terminal.id)
            .flat_map(|terminal| &terminal.programs)
            .filter(|program| program.name == name)
            .map(|program| program.pid)
            .collect()
    }

    fn wait_until(&self, what: &str, mut done: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done(self) {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Starts `command` as a background job and returns the pid of the new `name` it runs.
    fn background(&mut self, command: &str, name: &str, token: &str) -> u32 {
        let before = self.programs(name);
        self.run(command, token);
        self.wait_for(&format!("{token};end;"));
        let mut new = None;
        self.wait_until("the job never showed", |shell| {
            new = shell
                .programs(name)
                .into_iter()
                .find(|pid| !before.contains(pid));
            new.is_some()
        });
        new.unwrap()
    }
}

#[test]
fn stopping_a_foreground_server_returns_the_shell_to_its_prompt() {
    // PowerShell's jobs and signals differ; Windows ends the process tree instead.
    if !support::unix_only("Ctrl+C and job control") {
        return;
    }
    for kind in shells() {
        let mut shell = Shell::start(kind);
        shell.run("python3 -u server.py", "server");
        shell.wait_for("Listening");
        let mut server = Vec::new();
        shell.wait_until("the server never listened", |shell| {
            let servers = shell.servers();
            server = servers
                .terminals
                .iter()
                .flat_map(|terminal| &terminal.programs)
                .filter(|program| !program.ports.is_empty())
                .map(|program| program.pid)
                .collect();
            !server.is_empty()
        });

        shell
            .core
            .stop_program(shell.terminal.id, server[0])
            .unwrap();

        // The server answers the interrupt itself, so the block ends as it does on Ctrl+C.
        shell.wait_for("Interrupted");
        shell.wait_for("server;end;");
        shell.run("echo still-$((40+2))", "after");
        shell.wait_for("still-42");
    }
}

#[test]
fn a_stopped_foreground_command_ends_its_block_as_interrupted() {
    if !support::unix_only("Ctrl+C and job control") {
        return;
    }
    for kind in shells() {
        let mut shell = Shell::start(kind);
        shell.run("sleep 61", "sleeper");
        shell.wait_until("sleep never showed", |shell| {
            !shell.programs("sleep").is_empty()
        });

        let sleep = shell.programs("sleep")[0];
        shell.core.stop_program(shell.terminal.id, sleep).unwrap();

        shell.wait_for("sleeper;end;130;");
    }
}

#[test]
fn stopping_a_background_job_leaves_the_other_jobs_and_the_foreground_command_running() {
    if !support::unix_only("Ctrl+C and job control") {
        return;
    }
    for kind in shells() {
        let mut shell = Shell::start(kind);
        let first = shell.background("sleep 61 &", "sleep", "first");
        let second = shell.background("sleep 62 &", "sleep", "second");
        shell.run("sleep 63", "front");
        shell.wait_until("the foreground sleep never showed", |shell| {
            shell.programs("sleep").len() == 3
        });

        shell.core.stop_program(shell.terminal.id, first).unwrap();

        shell.wait_until("the job was not stopped", |shell| {
            !shell.programs("sleep").contains(&first)
        });
        let left = shell.programs("sleep");
        assert_eq!(left.len(), 2, "{left:?}");
        assert!(left.contains(&second), "{left:?}");
        assert!(!shell.seen.contains("front;end;"), "{:?}", shell.seen);
    }
}

#[test]
fn a_pid_outside_the_terminal_its_shell_and_an_unknown_terminal_are_refused() {
    if !support::unix_only("Ctrl+C and job control") {
        return;
    }
    let mut shell = Shell::start(ShellKind::Bash);
    let job = shell.background("sleep 61 &", "sleep", "job");
    let other = shell.core.start_block_terminal(None).unwrap();
    let mut outside = oxide_platform::command::os_command("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let id = shell.terminal.id;

    for (terminal, pid, why) in [
        (id, outside.id(), "the test's own child"),
        (id, shell.terminal.pid, "the Terminal's shell"),
        (id, std::process::id(), "Oxide itself"),
        (id, 1, "init"),
        (id + 100, job, "an unknown Terminal"),
        (other.id, job, "another Terminal's job"),
    ] {
        assert!(shell.core.stop_program(terminal, pid).is_err(), "{why}");
    }

    std::thread::sleep(Duration::from_millis(300));
    assert!(
        outside.try_wait().unwrap().is_none(),
        "the child was signalled"
    );
    assert_eq!(shell.programs("sleep"), [job]);
    shell.run("echo still-$((40+2))", "after");
    shell.wait_for("still-42");
    outside.kill().unwrap();
    outside.wait().unwrap();
}
