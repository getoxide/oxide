//! Contract tests of the platform layer: they run unchanged on macOS, Linux and Windows, so a
//! behaviour that differs between the implementations fails here and not in a scattered
//! integration test (ADR-0019). A per-OS test input is a value chosen with the expression form.
#![allow(
    clippy::disallowed_methods,
    clippy::expect_used,
    reason = "the contract tests start their own fixture processes and fail on any setup error"
)]

use oxide_platform::ListeningPort;
use oxide_platform::diag;
use oxide_platform::process::{
    attach_to_job, group_alive, listening_ports, process_alive, process_table, spawn_in_own_group,
    terminate_group,
};
use oxide_platform::registry::{ProcessRegistry, SHUTDOWN_GRACE};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

/// A process that sleeps for a long time, leading its own group (inside its own job on Windows).
fn sleeper() -> Child {
    let mut command = if cfg!(windows) {
        let mut command = Command::new("cmd.exe");
        command.args(["/C", "ping -n 300 127.0.0.1 > NUL"]);
        command
    } else {
        let mut command = Command::new("sleep");
        command.arg("300");
        command
    };
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let child = spawn_in_own_group(&mut command)
        .spawn()
        .expect("the sleeper starts");
    attach_to_job(child.id()).expect("the sleeper joins its job");
    child
}

fn end(child: &mut Child) {
    let pid = child.id() as i32;
    terminate_group(pid, Duration::ZERO, || {
        diag::best_effort("try_wait", child.try_wait());
    });
    diag::best_effort("wait", child.wait());
}

#[test]
fn a_listener_on_an_ephemeral_port_is_listed_once_with_its_own_pid() {
    let v4 = TcpListener::bind(("127.0.0.1", 0)).expect("bind an ephemeral port");
    let port = v4.local_addr().expect("address").port();
    // The same port on IPv6 too, where this host has it: it still counts once.
    let _v6 = TcpListener::bind(("::1", port));

    let ports = listening_ports().expect("the ports are read");

    let own = ports
        .iter()
        .filter(|listening| listening.port == port)
        .collect::<Vec<_>>();
    assert_eq!(
        own,
        [&ListeningPort {
            pid: std::process::id(),
            port
        }]
    );
}

fn wait_gone(pgid: i32, child: &mut Child) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        diag::best_effort("try_wait", child.try_wait());
        if !group_alive(pgid) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn a_group_can_be_observed_and_terminated() {
    let mut child = sleeper();
    let pid = child.id() as i32;
    assert!(group_alive(pid));
    assert!(process_alive(pid));

    terminate_group(pid, SHUTDOWN_GRACE, || {
        diag::best_effort("try_wait", child.try_wait());
    });

    diag::best_effort("wait", child.wait());
    assert!(!group_alive(pid));
}

#[test]
fn the_process_table_lists_this_process_and_a_child_with_its_parent_and_memory() {
    let mut child = sleeper();
    let own = std::process::id();

    // A child just started may not show its memory yet.
    let deadline = Instant::now() + Duration::from_secs(5);
    let found = loop {
        let table = process_table().expect("the process table is read");
        let me = table.iter().find(|row| row.pid == own).cloned();
        let started = table.iter().find(|row| row.pid == child.id()).cloned();
        let ready = started.as_ref().is_some_and(|row| row.memory > 0);
        if ready || Instant::now() >= deadline {
            break (me, started);
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    end(&mut child);

    let me = found.0.expect("this process is in the table");
    let started = found.1.expect("the child is in the table");
    assert!(me.memory > 0, "{me:?}");
    assert!(started.memory > 0, "{started:?}");
    assert_eq!(started.parent, own);
    assert!(!started.name.is_empty());
    // Unix tells the session and the group; a child in its own group leads it.
    assert_eq!(started.group, (!cfg!(windows)).then_some(started.pid));
    assert_eq!(started.session, me.session);
    assert_eq!(started.session.is_some(), !cfg!(windows));
}

#[test]
fn ids_that_name_no_process_are_not_alive() {
    for id in [0, -1, i32::MIN] {
        assert!(!group_alive(id), "group {id}");
        assert!(!process_alive(id), "process {id}");
    }
}

#[test]
fn reap_stale_kills_groups_whose_leader_matches() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("processes.json");
    let mut orphan = sleeper();
    let pid = orphan.id() as i32;
    let program = if cfg!(windows) { "cmd.exe" } else { "sleep" };
    // The crashed run registered the group and never unregistered it.
    ProcessRegistry::open(&path).register(pid, program);

    let killed = ProcessRegistry::open(&path).reap_stale();

    assert_eq!(killed, vec![pid]);
    assert!(wait_gone(pid, &mut orphan));
}

#[cfg(unix)]
#[test]
fn reap_stale_leaves_the_groups_of_a_live_oxide_alone() {
    // Two Oxides on the same folder: the second must not end the first one's shells, nor forget
    // them when it writes its own.
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("processes.json");
    let mut shell = sleeper();
    let mut other_oxide = sleeper();
    let shell_pid = shell.id() as i32;
    let record = serde_json::json!([{
        "pgid": shell_pid, "executable": "sleep", "owner": other_oxide.id(),
    }]);
    std::fs::write(&path, serde_json::to_vec(&record).expect("json")).expect("write");

    let second = ProcessRegistry::open(&path);
    assert!(second.reap_stale().is_empty());
    assert!(group_alive(shell_pid), "a live Oxide's shell must survive");
    second.register(4_000_003, "sleep");
    let file: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("registry file")).expect("json");
    assert!(
        file.as_array()
            .expect("array")
            .iter()
            .any(|e| e["pgid"] == shell_pid),
        "the other Oxide's record must stay in the file"
    );

    // Once that Oxide is gone, its shells are what a crashed run leaves behind.
    end(&mut other_oxide);
    assert_eq!(ProcessRegistry::open(&path).reap_stale(), vec![shell_pid]);
    assert!(wait_gone(shell_pid, &mut shell));
}

#[cfg(unix)]
#[test]
fn a_live_oxide_keeps_the_records_of_one_that_crashed_beside_it() {
    // Two Oxides on one folder, and the other one crashes: writing our own records must not
    // forget its shells, or the next launch could never end them.
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("processes.json");
    let mut orphan = sleeper();
    let orphan_pid = orphan.id() as i32;
    let mut crashed_oxide = sleeper();
    let record = serde_json::json!([{
        "pgid": orphan_pid, "executable": "sleep", "owner": crashed_oxide.id(),
    }]);
    std::fs::write(&path, serde_json::to_vec(&record).expect("json")).expect("write");
    let live = ProcessRegistry::open(&path);
    live.reap_stale();
    end(&mut crashed_oxide);

    live.register(4_000_004, "sleep");

    assert_eq!(ProcessRegistry::open(&path).reap_stale(), vec![orphan_pid]);
    assert!(wait_gone(orphan_pid, &mut orphan));
}

#[test]
fn reap_stale_leaves_a_reused_pid_alone() {
    // Unix recognises the leader by its command line, Windows by its start time and image: a
    // record that no longer fits the process at that id must not make Oxide kill it.
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("processes.json");
    let mut bystander = sleeper();
    let pid = bystander.id() as i32;
    let registry = ProcessRegistry::open(&path);
    registry.register(pid, "wrapped-cli.cmd");
    if cfg!(windows) {
        let mut entries: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("registry file"))
                .expect("registry json");
        let created = entries[0]["identity"]["creation_time"]
            .as_u64()
            .expect("Windows records the creation time");
        entries[0]["identity"]["creation_time"] = (created + 1).into();
        std::fs::write(&path, serde_json::to_vec(&entries).expect("json")).expect("write");
    }

    assert!(ProcessRegistry::open(&path).reap_stale().is_empty());
    assert!(group_alive(pid), "a mismatched record must survive");
    end(&mut bystander);
}
