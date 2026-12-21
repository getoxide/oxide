pub use crate::posix::remote::*;

use std::io::BufReader;
use std::process::Stdio;

use crate::bounded_lines::BoundedLines;
use crate::diag;
use crate::remote::{PtyInspection, parse_macos_lsof_cwd, parse_macos_ps_foreground};

pub fn inspect_pty_session(shell_pid: u32, master: &dyn portable_pty::MasterPty) -> PtyInspection {
    let cwd = if shell_pid >= 2 {
        let mut cmd = crate::command::os_command("lsof");
        cmd.args(["-a", "-d", "cwd", "-p", &shell_pid.to_string(), "-Fn"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cmd.output()
            .ok()
            .and_then(|out| String::from_utf8(out.stdout).ok())
            .and_then(|text| parse_macos_lsof_cwd(&text))
    } else {
        None
    };

    let fg_pgid = master.process_group_leader().unwrap_or(0);
    let mut foreground_programs = Vec::new();
    if fg_pgid > 1 && fg_pgid != shell_pid as i32 {
        let mut cmd = crate::command::os_command("ps");
        cmd.args(["-A", "-o", "pid=,pgid=,args="])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        if let Ok(mut child) = cmd.spawn() {
            if let Some(stdout) = child.stdout.take() {
                let text = BoundedLines::new(BufReader::new(stdout), 4096)
                    .take(65_536)
                    .map_while(Result::ok)
                    .collect::<Vec<_>>()
                    .join("\n");
                foreground_programs = parse_macos_ps_foreground(&text, shell_pid, fg_pgid);
            }
            diag::best_effort("ps kill", child.kill());
            diag::best_effort("ps wait", child.wait());
        }
    }

    PtyInspection {
        cwd,
        foreground_programs,
    }
}
