//! Process supervision on Unix: process groups, signals, liveness.

use super::signal::{ignore_gone, signal_group, signal_process};
use crate::ProcessIdentity;
use crate::diag;
use std::io;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};

/// Background CLI calls need no console flag outside Windows.
pub fn hide_console(command: &mut Command) -> &mut Command {
    command
}

/// Makes `command` start in a new process group led by the child (pgid == pid).
pub fn spawn_in_own_group(command: &mut Command) -> &mut Command {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
    command
}

/// How often the after-exit loop checks whether `$1` is gone.
const AFTER_EXIT_POLL_SECONDS: f64 = 0.2;
/// How many times it checks: a process stuck in exit (uninterruptible, blocked on a FUSE mount)
/// must not hold the relaunch helper forever. 150 × 0.2s = 30s.
const AFTER_EXIT_MAX_POLLS: u32 = 150;
/// Directory prefixes the helper falls back to, so `sleep` resolves even when the AppImage runtime
/// left a stripped or empty `PATH` behind.
const AFTER_EXIT_PATH_FALLBACK: &str = "/usr/bin:/bin";

/// Shell loop run by [`spawn_after_exit`]: waits up to [`AFTER_EXIT_MAX_POLLS`] polls for process
/// `$1` to end, then runs the rest. The fallback `PATH` is scoped to the `sleep` call only, so
/// the exec'd program keeps the environment the helper was spawned with; `sleep 0.2` falls back
/// to the POSIX integer `sleep 1` where a shell builtin `sleep` rejects the fraction.
fn after_exit_script(max_polls: u32) -> String {
    format!(
        r#"i=0; while kill -0 "$1" 2>/dev/null && [ "$i" -lt {max} ]; do i=$((i + 1)); PATH="${{PATH:+$PATH:}}{fallback}" sleep {poll} 2>/dev/null || PATH="${{PATH:+$PATH:}}{fallback}" sleep 1; done; shift; exec "$@""#,
        fallback = AFTER_EXIT_PATH_FALLBACK,
        max = max_polls,
        poll = AFTER_EXIT_POLL_SECONDS
    )
}

/// Builds the detached helper command used by [`spawn_after_exit_with_env`], removing any keys in
/// `env_remove` from the child environment.
pub(crate) fn build_after_exit_command(
    pid: u32,
    program: &Path,
    args: &[&std::ffi::OsStr],
    env_remove: &[&str],
) -> Command {
    let mut command = crate::command::os_command("sh");
    command
        .arg("-c")
        .arg(after_exit_script(AFTER_EXIT_MAX_POLLS))
        .arg("oxide-after-exit")
        .arg(pid.to_string())
        .arg(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    for key in env_remove {
        command.env_remove(key);
    }
    spawn_in_own_group(&mut command);
    command
}

/// Starts `program args` in a detached helper once process `pid` has exited, so a relaunch never
/// overlaps the instance that is quitting. The helper outlives the caller: it has its own process
/// group and no stdio. Keys in `env_remove` are stripped from the helper's environment.
pub(crate) fn spawn_after_exit_with_env(
    pid: u32,
    program: &Path,
    args: &[&std::ffi::OsStr],
    env_remove: &[&str],
) -> io::Result<()> {
    let mut command = build_after_exit_command(pid, program, args, env_remove);
    command.spawn().map(drop)
}

/// Starts `program args` in a detached helper once process `pid` has exited, so a relaunch never
/// overlaps the instance that is quitting. The helper outlives the caller: it has its own process
/// group and no stdio.
#[cfg_attr(
    not(target_os = "macos"),
    allow(dead_code, reason = "used by the macOS implementation")
)]
pub(crate) fn spawn_after_exit(
    pid: u32,
    program: &Path,
    args: &[&std::ffi::OsStr],
) -> io::Result<()> {
    spawn_after_exit_with_env(pid, program, args, &[])
}

/// SIGINT to the group of the program `pid`, or to it alone when that group is the shell's.
pub fn interrupt_program(pid: u32, group: Option<u32>, shell_pid: u32) -> io::Result<()> {
    let target =
        |id: u32| i32::try_from(id).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput));
    ignore_gone(match group {
        Some(group) if group != shell_pid => signal_group(target(group)?, libc::SIGINT),
        _ => signal_process(target(pid)?, libc::SIGINT),
    })
}

/// Whether any process of group `pgid` still exists (zombies included).
pub fn group_alive(pgid: i32) -> bool {
    if pgid <= 0 {
        return false;
    }
    match signal_group(pgid, 0) {
        Ok(()) => true,
        Err(error) => error.raw_os_error() == Some(libc::EPERM),
    }
}

/// Whether the single process `pid` still exists (a zombie included).
pub fn process_alive(pid: i32) -> bool {
    if pid <= 0 {
        return false;
    }
    match signal_process(pid, 0) {
        Ok(()) => true,
        Err(error) => error.raw_os_error() == Some(libc::EPERM),
    }
}

/// Sends SIGTERM to the group, then SIGKILL once `grace` has passed with members still alive.
/// `reap` runs on every poll so the caller can `wait` on the group leader (a zombie leader
/// would otherwise keep the group looking alive). Returns once the group is gone.
pub fn terminate_group(pgid: i32, grace: Duration, mut reap: impl FnMut()) {
    if pgid <= 0 {
        return;
    }
    diag::best_effort(
        "signal_group",
        ignore_gone(signal_group(pgid, libc::SIGTERM)),
    );
    let deadline = Instant::now() + grace;
    let mut killed = false;
    loop {
        reap();
        if !group_alive(pgid) {
            return;
        }
        if !killed && Instant::now() >= deadline {
            diag::best_effort(
                "signal_group",
                ignore_gone(signal_group(pgid, libc::SIGKILL)),
            );
            killed = true;
        }
        // After SIGKILL the group dies at once; this bound only guards against uninterruptible
        // processes.
        if killed && Instant::now() >= deadline + Duration::from_secs(5) {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Windows keeps children in a kill-on-close job; Unix has process groups and needs nothing here.
pub fn attach_to_job(_pid: u32) -> io::Result<()> {
    Ok(())
}

/// Windows attaches an already running child (a PTY shell) to a job; nothing to do on Unix.
pub fn attach_running_to_job(_pid: u32) -> io::Result<()> {
    Ok(())
}

/// Windows releases a child's job after it exited; nothing to do on Unix.
pub fn release_job(_pid: i32) {}

/// What identifies `pid` beyond its id. Only Windows can tell; Unix checks the command line in
/// [`leader_runs`] instead.
pub fn process_identity(_pid: i32) -> Option<ProcessIdentity> {
    None
}

/// Whether `pid` leads its own process group and its command line starts with `executable`
/// (directly, or as the script of an interpreter such as `node server.js`).
pub fn leader_runs(pid: i32, executable: &str, _identity: Option<&ProcessIdentity>) -> bool {
    // SAFETY: `getpgid` takes a plain integer, touches no memory and only reports an error.
    if pid <= 0 || unsafe { libc::getpgid(pid) } != pid {
        return false;
    }
    let Ok(output) = crate::command::os_command("ps")
        .args(["-p", &pid.to_string(), "-o", "command="])
        .output()
    else {
        return false;
    };
    let wanted = base_name(executable);
    String::from_utf8_lossy(&output.stdout)
        .split_whitespace()
        .take(2)
        .any(|token| base_name(token) == wanted)
}

fn base_name(token: &str) -> &str {
    let name = Path::new(token)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(token);
    // Login shells show up as `-zsh`.
    name.trim_start_matches('-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn a_program_sharing_the_shells_group_is_interrupted_alone() {
        use std::os::unix::process::CommandExt;
        let sleeper = |group: i32| {
            let mut command = crate::command::os_command("sleep");
            command.arg("30").process_group(group).spawn().unwrap()
        };
        // Stands for the shell: it leads the group the program sits in.
        let mut shell = sleeper(0);
        let shell_pid = shell.id();
        let mut program = sleeper(i32::try_from(shell_pid).unwrap());

        interrupt_program(program.id(), Some(shell_pid), shell_pid).unwrap();

        let status = program.wait().unwrap();
        assert_eq!(
            std::os::unix::process::ExitStatusExt::signal(&status),
            Some(libc::SIGINT)
        );
        assert!(
            shell.try_wait().unwrap().is_none(),
            "the shell was signalled"
        );
        shell.kill().unwrap();
        shell.wait().unwrap();
    }

    #[test]
    fn build_after_exit_command_strips_requested_env_vars() {
        let cmd = build_after_exit_command(
            42,
            Path::new("/tmp/Oxide.AppImage"),
            &[],
            crate::system::APPIMAGE_ENV_VARS,
        );
        let removed: Vec<&std::ffi::OsStr> = cmd
            .get_envs()
            .filter_map(|(key, val)| val.is_none().then_some(key))
            .collect();
        for expected in crate::system::APPIMAGE_ENV_VARS {
            assert!(
                removed.iter().any(|k| *k == std::ffi::OsStr::new(expected)),
                "expected {expected} to be removed from after-exit command"
            );
        }
    }

    #[test]
    fn after_exit_script_is_bounded_and_sleeps_under_a_stripped_path() {
        let script = after_exit_script(AFTER_EXIT_MAX_POLLS);
        assert!(
            script.contains(&format!("[ \"$i\" -lt {AFTER_EXIT_MAX_POLLS} ]")),
            "the wait loop is unbounded: {script}"
        );
        assert!(
            script.contains(AFTER_EXIT_PATH_FALLBACK),
            "the script relies on an inherited PATH for sleep: {script}"
        );
        assert!(
            script.contains(&format!("sleep {AFTER_EXIT_POLL_SECONDS}")),
            "the poll interval is missing: {script}"
        );
        assert!(
            script.contains("sleep 1"),
            "the POSIX integer sleep fallback is missing: {script}"
        );
        assert!(
            !script.contains("export PATH"),
            "PATH must stay scoped to sleep and not leak into the exec'd program: {script}"
        );
    }

    #[test]
    fn after_exit_script_execs_the_program_once_the_poll_cap_is_reached() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("started");
        let mut watched = crate::command::os_command("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let mut command = crate::command::os_command("sh");
        command
            .args([
                "-c",
                &after_exit_script(2),
                "oxide-after-exit",
                &watched.id().to_string(),
                // Portable stand-in for `touch`: PATH is stripped, so the program must be an
                // absolute path; the marker is the inner shell's `$1` ("oxide-marker" is its `$0`).
                "/bin/sh",
                "-c",
                ": > \"$1\"",
                "oxide-marker",
                marker.to_str().unwrap(),
            ])
            .env_remove("PATH")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let status = command.status().unwrap();
        watched.kill().unwrap();
        watched.wait().unwrap();
        assert!(status.success(), "after-exit helper failed: {status}");
        assert!(
            marker.exists(),
            "the helper neither waited out its cap nor ran the program"
        );
    }

    #[test]
    fn spawn_after_exit_runs_the_program_only_once_the_process_has_exited() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("started");
        let mut watched = crate::command::os_command("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        spawn_after_exit(
            watched.id(),
            Path::new("/bin/sh"),
            &[
                OsStr::new("-c"),
                OsStr::new(": > \"$1\""),
                OsStr::new("oxide-marker"),
                marker.as_os_str(),
            ],
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(600));
        assert!(!marker.exists(), "started while the old process still ran");
        watched.kill().unwrap();
        watched.wait().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while !marker.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            marker.exists(),
            "never started after the old process exited"
        );
    }
}
