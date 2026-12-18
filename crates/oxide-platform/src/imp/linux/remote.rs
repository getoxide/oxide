pub use crate::posix::remote::*;

use crate::remote::{PtyInspection, extract_cmdline_program_names, parse_linux_proc_stat};

pub fn inspect_pty_session(shell_pid: u32, master: &dyn portable_pty::MasterPty) -> PtyInspection {
    let mut cwd = (shell_pid >= 2)
        .then(|| std::fs::read_link(format!("/proc/{shell_pid}/cwd")).ok())
        .flatten()
        .and_then(|p| p.into_os_string().into_string().ok());

    let fg_pgid = master.process_group_leader().unwrap_or(0);
    let mut foreground_programs = Vec::new();
    if fg_pgid > 1
        && fg_pgid != shell_pid as i32
        && let Ok(entries) = std::fs::read_dir("/proc")
    {
        for entry in entries.take(65_536).flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let Ok(pid) = name.parse::<u32>() else {
                continue;
            };
            if pid == shell_pid {
                continue;
            }
            let proc_dir = entry.path();
            let Ok(stat) = std::fs::read_to_string(proc_dir.join("stat")) else {
                continue;
            };
            let Some((_, pgrp)) = parse_linux_proc_stat(&stat) else {
                continue;
            };
            if pgrp != fg_pgid {
                continue;
            }
            if let Ok(comm) = std::fs::read_to_string(proc_dir.join("comm")) {
                let comm = comm.trim();
                if !comm.is_empty() {
                    let owned = comm.to_owned();
                    if !foreground_programs.contains(&owned) {
                        foreground_programs.push(owned);
                    }
                }
            }
            if let Ok(cmdline) = std::fs::read(proc_dir.join("cmdline")) {
                let args: Vec<String> = cmdline
                    .split(|&b| b == 0)
                    .filter(|s| !s.is_empty())
                    .map(|s| String::from_utf8_lossy(s).into_owned())
                    .collect();
                for prog in extract_cmdline_program_names(args.iter().map(String::as_str)) {
                    if !foreground_programs.contains(&prog) {
                        foreground_programs.push(prog);
                    }
                }
            }
            if cwd.is_none() {
                cwd = std::fs::read_link(proc_dir.join("cwd"))
                    .ok()
                    .and_then(|p| p.into_os_string().into_string().ok());
            }
        }
    }

    PtyInspection {
        cwd,
        foreground_programs,
    }
}
