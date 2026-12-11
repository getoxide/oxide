//! Closing a Terminal ends what runs in it, so Core tells the app which programs besides the
//! shell are still running there.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use oxide_core::{Core, ShellKind, TerminalSettings};
use std::time::{Duration, Instant};

#[test]
fn a_terminal_reports_the_programs_running_besides_its_shell() {
    // PowerShell's sleep is a cmdlet, not a program; the Windows side lists the shell's
    // descendants through the same contract.
    if cfg!(windows) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("user");
    std::fs::create_dir_all(&home).unwrap();
    let core = Core::open_with_user_home(tmp.path().join("oxide"), &home).unwrap();
    core.set_terminal_settings(TerminalSettings {
        shell: ShellKind::Bash,
        load_user_config: false,
        ..Default::default()
    })
    .unwrap();
    let terminal = core.start_block_terminal(None).unwrap();
    let output = core.subscribe_terminal(terminal.id).unwrap();
    let places = core.subscribe_terminal_place(terminal.id).unwrap();
    places.recv_timeout(Duration::from_secs(30)).unwrap();

    assert!(
        core.terminal_running_programs(&[terminal.id]).is_empty(),
        "an idle shell runs nothing else"
    );

    // A background helper, as a prompt's `gitstatusd` is, never holds the terminal's foreground.
    core.run_terminal_block(terminal.id, "sleep 61 &", "helper")
        .unwrap();
    let mut seen = String::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !seen.contains("helper;end;") {
        assert!(Instant::now() < deadline, "the helper block never ended");
        if let Ok(chunk) = output.recv_timeout(Duration::from_millis(100)) {
            seen.push_str(&String::from_utf8_lossy(&chunk));
        }
    }
    assert!(
        core.terminal_running_programs(&[terminal.id]).is_empty(),
        "a background helper alone does not count"
    );

    core.run_terminal_block(terminal.id, "sleep 60", "sleeper")
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let programs = core.terminal_running_programs(&[terminal.id]);
        if programs.iter().any(|p| p == "sleep") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "sleep never showed: {programs:?}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }

    core.close_terminal(terminal.id).unwrap();
    assert!(core.terminal_running_programs(&[terminal.id]).is_empty());
}
