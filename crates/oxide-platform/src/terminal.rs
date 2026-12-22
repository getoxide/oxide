//! Terminals: which shells a Terminal may run, how to start one, how to run Command blocks in it
//! and how to end it with everything it started.
//!
//! # The shell-integration markers
//!
//! The one written contract of the markers a Terminal's PTY stream carries besides the shell's own
//! output. Producers and parsers link here; a change to a marker changes every shell and both
//! parsers in one pull request, and this section with them.
//!
//! **Frame.** `ESC ] 633;Oxide;<payload> BEL` (`\x1b]633;Oxide;` ... `\x07`), fields separated by
//! `;`. A folder is the last field and may itself contain `;`, so a reader takes everything after
//! the previous separators as the folder.
//!
//! | Marker | Payload | Printed by | Read by |
//! |---|---|---|---|
//! | start | `<token>;start` | the block wrapper of [`block_script`] (`imp/posix`, `imp/windows`), before the command | `BlockParser` (`Start`), fed by the app; `ShellMarkers` ignores it |
//! | end | `<token>;end;<exit>;<folder>` | the block wrapper after the command, or the shell's prompt hook when the wrapper could not finish (Ctrl+C): zsh `precmd`, bash `PROMPT_COMMAND`, PowerShell `prompt` | Core `ShellMarkers` (token and folder; ignores `<exit>`); `BlockParser` (`End`, `<exit>` must be an integer, else the marker is dropped) |
//! | prompt | `prompt;<folder>` | the same prompt hooks, only outside a block | Core `ShellMarkers` (folder; with `end`, it also tells Core's `InputGate` to type a block's next line); the app ignores it (it is consumed, not shown) |
//! | complete | `complete;<id>;<base64 JSON>` | [`completion_script`], PowerShell only: `<id>` is a number Core chose for the request, the JSON holds `replacementIndex`, `replacementLength` and `matches` | `terminal_completion::complete` in Core, which scans the raw stream for its own `<id>`; `ShellMarkers` and the app ignore it |
//!
//! **Fields.** `<token>` is the Command block's token: ASCII letters, digits and `-`, chosen by the
//! app per block and checked by [`block_script`] (the shell code embeds it, ADR-0016). `<exit>` is
//! the decimal exit code. `<folder>` is the shell's current folder as the shell prints it (`$PWD`,
//! PowerShell `$pwd.ProviderPath`).
//!
//! **Delivery.** Core reads the PTY in chunks and runs every chunk through `ShellMarkers`, then
//! passes the chunk to the subscribers unchanged, markers included; the app runs it through Core's
//! `BlockParser`, which takes them out of the text it shows. Both parsers keep a marker split across reads until its `BEL`
//! arrives, and an unknown or malformed marker moves nothing. A marker still open past 8 KiB is
//! not a marker: Core drops the pending bytes (`ShellMarkers::LIMIT`); the app shows them as
//! output (`MAX_PENDING_BYTES` in `BlockParser`). Each parser has its own prefix and limit constants.
//!
//! **Validation.** A program inside a block can print any marker, so Core trusts a folder only
//! from an `end` carrying the token of the block that runs now (the token is then cleared, so the
//! end counts once) or from a `prompt` outside any block, and only when the folder is absolute and
//! an existing directory. Anything else moves nothing. The token only tells the
//! running block's own end from one a program printed.
//!
//! **The end of the output is not a marker.** When the shell's output ends, Core ends every
//! subscriber's channel; the view shows the shell exited when its channel ends. Neither parser
//! reads a `closed` payload, so a program that prints one changes nothing.
//!
//! **A Terminal's place is not a marker.** Which Project a Terminal belongs to is worked out by
//! Core from the folder and sent on a channel of its own, because a program could print a fake
//! marker (ADR-0023). Markers carry only the folder.
//!
//! **Pinned by.** `crates/oxide-core/src/terminal.rs` (`markers_are_read_across_split_reads`,
//! `only_end_and_prompt_markers_are_read_and_an_unfinished_one_is_dropped_past_8_kib`,
//! `only_the_running_block_or_a_prompt_outside_one_moves_the_folder`);
//! `crates/oxide-core/src/terminal/blocks.rs` (`parses_split_osc_633_markers_across_chunks`,
//! `ignores_the_markers_the_app_has_no_use_for_and_a_printed_closed_one`,
//! `an_unfinished_marker_past_8_kib_is_shown_as_output`); this file
//! (`the_block_wrapper_refuses_a_token_that_could_break_out_of_it`);
//! `crates/oxide-platform/src/imp/posix/terminal.rs` (`the_block_wrapper_is_one_line_that_runs_the_command_unchanged`);
//! `crates/oxide-core/tests/project_terminals.rs` and `workbench.rs` (real shells print the
//! start, end and prompt markers). **Kept current by** those tests and by the rule that a change to
//! a marker updates this section in the same pull request.

use crate::imp::terminal as imp;
use portable_pty::MasterPty;
use serde::{Deserialize, Serialize};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// `token` when it is a valid Command block token (ASCII letters, digits and `-`), which every
/// implementation of [`block_script`] embeds in shell code: anything else could end the quoting
/// around it (ADR-0016). Checked here, once, for every OS.
fn block_token(token: &str) -> io::Result<&str> {
    if !token.is_empty()
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    {
        Ok(token)
    } else {
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a Command block token is ASCII letters, digits and '-'",
        ))
    }
}

/// The shell a Terminal runs, chosen from the OS allowlist (ADR-0016).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShellKind {
    #[default]
    Default,
    Zsh,
    Bash,
    #[serde(rename = "powershell")]
    PowerShell,
    Pwsh,
}

/// An installed shell that the current OS supports for Terminals.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AvailableShell {
    pub kind: ShellKind,
    pub label: String,
    pub is_default: bool,
}

/// How to start the interactive shell of a Terminal: plain data the caller turns into a PTY
/// command, so this crate needs no PTY library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellLaunch {
    /// What the Terminal shows as its shell: `zsh`, `bash`, `PowerShell` or `pwsh`.
    pub name: String,
    pub program: std::ffi::OsString,
    pub args: Vec<std::ffi::OsString>,
    pub env: Vec<(String, String)>,
}

/// A running shell, as [`close_session`] needs to see it.
pub trait ShellProcess {
    /// Collects the shell's exit status if it already ended, so a dead shell stops counting as
    /// alive (on Unix a zombie leader keeps its group looking alive).
    fn reap(&mut self);
    /// Ends the shell process itself.
    fn kill(&mut self);
}

/// The installed shells this OS supports for Terminals (the ADR-0016 allowlist: zsh and bash on
/// macOS and Linux, Windows PowerShell and `pwsh` on Windows).
pub fn available_shells() -> Vec<AvailableShell> {
    imp::available_shells()
}

/// Whether `shell` is in this OS's Terminal allowlist (ADR-0016).
pub fn is_shell_supported(shell: ShellKind) -> bool {
    imp::is_shell_supported(shell)
}

/// How to start a Terminal's shell. With `blocks`, the chosen shell (the user's login shell for
/// `ShellKind::Default`) set up to mark Command blocks, reading the `init_file` that
/// [`create_shell_init_file`] made where the shell needs one; without, the user's own shell as it
/// is. `load_user_config` says whether the user's own startup files load too.
pub fn shell_launch(
    blocks: bool,
    init_file: Option<&Path>,
    shell: ShellKind,
    load_user_config: bool,
) -> ShellLaunch {
    imp::shell_launch(blocks, init_file, shell, load_user_config)
}

/// What to type into the shell to run `command` as a Command block marked by `token`: the command
/// runs at the top level of the live shell exactly as typed (its `cd` and variables stay), between
/// a start and an end marker, and a syntax error fails the block instead of leaving the shell
/// waiting for more input. A `token` other than ASCII letters, digits and `-` is refused before
/// any shell code is built.
pub fn block_script(token: &str, command: &str) -> io::Result<String> {
    imp::block_script(block_token(token)?, command)
}

/// POSIX shell Command block wrapper, shared across all host OSes so managed SSH Terminals
/// connecting to remote POSIX shells work identically from macOS, Linux, and Windows.
pub fn posix_block_script(token: &str, command: &str) -> io::Result<String> {
    let token = block_token(token)?;
    let units = ansi_c_units(command);
    let length: usize = units.iter().map(String::len).sum();
    let (prelude, command) = if length + 3 <= POSIX_BLOCK_LINE_LIMIT - POSIX_BLOCK_WRAPPER_LENGTH {
        (String::new(), format!("$'{}'", units.concat()))
    } else {
        let mut prelude = String::new();
        let mut chunk = String::new();
        let mut first = true;
        let mut flush = |chunk: &mut String, prelude: &mut String| {
            let operator = if first { "=" } else { "+=" };
            first = false;
            prelude.push_str(&format!("\x15 _oxide_cmd{operator}$'{chunk}'\n"));
            chunk.clear();
        };
        for unit in &units {
            if chunk.len() + unit.len() > POSIX_BLOCK_CHUNK {
                flush(&mut chunk, &mut prelude);
            }
            chunk.push_str(unit);
        }
        flush(&mut chunk, &mut prelude);
        (prelude, "\"$_oxide_cmd\"".to_string())
    };
    Ok(format!(
        "{prelude}\x15 _oxide_token='{token}'; _oxide_exit=; [ -n \"${{BASH_VERSION-}}\" ] && {{ _ox_h=$(builtin history 1 2>/dev/null); case \"$_ox_h\" in *\"_oxide_token=\"*|*\"_oxide_cmd=\"*) builtin history -d \"${{_ox_h%%[^0-9 ]*}}\" 2>/dev/null || true;; esac; unset _ox_h; }}; {{ _oxide_rearm; }} 2>/dev/null; builtin printf '\\033]633;Oxide;%s;start\\007' \"$_oxide_token\"; eval -- {command}; _oxide_exit=$?; builtin printf '\\033]633;Oxide;%s;end;%s;%s\\007' \"$_oxide_token\" \"$_oxide_exit\" \"$PWD\"; _oxide_token=; _oxide_cmd=; {{ _oxide_rearm; }} 2>/dev/null\n",
    ))
}

pub(crate) const POSIX_BLOCK_LINE_LIMIT: usize = 900;
const POSIX_BLOCK_WRAPPER_LENGTH: usize = 580;
const POSIX_BLOCK_CHUNK: usize = 512;

fn ansi_c_units(text: &str) -> Vec<String> {
    text.chars()
        .map(|character| match character {
            '\\' => "\\\\".to_string(),
            '\'' => "\\'".to_string(),
            '\n' => "\\n".to_string(),
            '\r' => "\\r".to_string(),
            '\t' => "\\t".to_string(),
            '!' => "\\041".to_string(),
            c if c.is_ascii_control() => format!("\\{:03o}", c as u32),
            c => c.to_string(),
        })
        .collect()
}

/// Non-invasive ephemeral POSIX shell integration hook injected into a managed SSH Terminal's
/// PTY on session start. Never modifies remote user dotfiles; every line starts with a space so
/// `hist_ignore_space` / `HISTCONTROL=ignorespace` omits it from shell history, and stays under
/// the canonical 1024-byte PTY line limit.
pub fn posix_remote_shell_hook() -> &'static str {
    concat!(
        " [ -n \"${BASH_VERSION-}\" ] && { case \":${HISTCONTROL-}:\" in *:ignorespace:*|*:ignoreboth:*) ;; *) HISTCONTROL=\"${HISTCONTROL:+$HISTCONTROL:}ignorespace\";; esac; export HISTCONTROL; _ox_h=$(builtin history 1 2>/dev/null); case \"$_ox_h\" in *HISTCONTROL*) builtin history -d \"${_ox_h%%[^0-9 ]*}\" 2>/dev/null || true;; esac; unset _ox_h; }; [ -n \"${ZSH_VERSION-}\" ] && setopt hist_ignore_space 2>/dev/null || true\n",
        " _oxide_tty=$(tty 2>/dev/null || true); _oxide_tty=${_oxide_tty#/dev/}; printf '\\033]633;Oxide;ssh-info;%s;%s\\007' \"$$\" \"$_oxide_tty\"; unset _oxide_tty\n",
        " if [ -n \"${ZSH_VERSION-}\" ]; then setopt hist_ignore_space 2>/dev/null; unsetopt prompt_cr prompt_sp 2>/dev/null; _oxide_precmd() { local _s=$?; emulate -L zsh; if [[ -n ${_oxide_token-} ]]; then builtin printf '\\033]633;Oxide;%s;end;%s;%s\\007' \"$_oxide_token\" \"${_oxide_exit:-$_s}\" \"$PWD\"; _oxide_token=; else builtin printf '\\033]633;Oxide;prompt;%s\\007' \"$PWD\"; fi; }; _oxide_quiet_prompt() { PROMPT= RPROMPT= PS2=; }; _oxide_rearm() { emulate -L zsh; setopt hist_ignore_space 2>/dev/null; precmd_functions=(_oxide_precmd ${precmd_functions:#(_oxide_precmd|_oxide_quiet_prompt)} _oxide_quiet_prompt); _oxide_quiet_prompt; }; _oxide_rearm\n",
        " elif [ -n \"${BASH_VERSION-}\" ]; then _oxide_prompt_command() { local _s=$?; if [ -n \"${_oxide_token-}\" ]; then builtin printf '\\033]633;Oxide;%s;end;%s;%s\\007' \"$_oxide_token\" \"${_oxide_exit:-$_s}\" \"$PWD\"; _oxide_token=; else builtin printf '\\033]633;Oxide;prompt;%s\\007' \"$PWD\"; fi; }; _oxide_quiet_prompt() { PS1= PS2=; }; _oxide_rearm() { case \":${HISTCONTROL-}:\" in *:ignorespace:*|*:ignoreboth:*) ;; *) HISTCONTROL=\"${HISTCONTROL:+$HISTCONTROL:}ignorespace\";; esac; export HISTCONTROL; PROMPT_COMMAND=\"_oxide_prompt_command; _oxide_quiet_prompt\"; _oxide_quiet_prompt; }; _oxide_rearm\n",
        " else _oxide_rearm() { :; }; _oxide_ps1() { _s=$?; if [ -n \"${_oxide_token-}\" ]; then printf '\\033]633;Oxide;%s;end;%s;%s\\007' \"$_oxide_token\" \"${_oxide_exit:-$_s}\" \"$PWD\"; _oxide_token=; else printf '\\033]633;Oxide;prompt;%s\\007' \"$PWD\"; fi; }; PS1='$(_oxide_ps1)' PS2=; fi; stty isig echo 2>/dev/null || true\n",
    )
}

/// A script that asks the shell itself for the completions of `line` at `cursor` and prints them
/// in a marker tagged `token`, or `None` when the shell cannot (the caller then completes paths
/// and commands without evaluating anything). Only PowerShell can.
pub fn completion_script(token: u32, line: &str, cursor: usize) -> Option<String> {
    imp::completion_script(token, line, cursor)
}

/// Creates what the shell of block Terminal `id` reads at startup, in Oxide's private `home` and
/// not the shared temp directory, where any local account could plant or read it. `None` when
/// the shell needs no file.
pub fn create_shell_init_file(
    home: &Path,
    id: u32,
    shell: ShellKind,
    load_user_config: bool,
) -> io::Result<Option<PathBuf>> {
    imp::create_shell_init_file(home, id, shell, load_user_config)
}

/// The process group (Unix) or Job Object root PID (Windows) to supervise for `shell_pid`.
pub fn session_group(shell_pid: u32, master: &dyn MasterPty) -> Option<i32> {
    imp::session_group(shell_pid, master)
}

/// Writes `input` to the shell. Ctrl+C (0x03) goes through the PTY like any key, so the running
/// program gets it the way its OS delivers it, or as the raw key when it reads keys itself (and may
/// want a second press to quit).
pub fn write_input(
    writer: &mut dyn Write,
    input: &[u8],
    shell_pid: u32,
    master: &dyn MasterPty,
) -> io::Result<()> {
    imp::write_input(writer, input, shell_pid, master)
}

/// Force-stops whatever command runs in the foreground of the shell without ending the shell
/// itself, so it emits its block end marker and returns to its prompt.
pub fn force_interrupt_foreground(shell_pid: u32, master: &dyn MasterPty) -> io::Result<()> {
    imp::force_interrupt_foreground(shell_pid, master)
}

/// The names of the programs a command still runs in the Terminals of the shells `shell_pids`
/// (a server, an editor, a build), sorted and without duplicates; empty when every shell waits at
/// its prompt. On Unix that is the terminal's foreground job, so background jobs and the helpers a
/// prompt starts do not count; on Windows every descendant of the shell does. Closing a Terminal ends them, so the app asks first.
/// Starts `ps` on Unix and reads the process table on Windows, once for all the shells, so call
/// it off the UI thread.
pub fn running_programs(shell_pids: &[u32]) -> Vec<String> {
    let mut names = imp::running_programs(shell_pids);
    names.sort_unstable();
    names.dedup();
    names
}

/// Ends a shell and everything it started, giving its group `grace` to stop the way
/// [`crate::process::terminate_group`] does.
pub fn close_session(group: Option<i32>, grace: Duration, shell: &mut dyn ShellProcess) {
    imp::close_session(group, grace, shell);
}

/// Ends what is left of a shell's session once the shell ended: on Unix, anything that moved to
/// its own process group but stayed in the session. Nothing outlives a Windows Job Object.
pub fn clean_up_session(group: Option<i32>) {
    imp::clean_up_session(group);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_block_wrapper_refuses_a_token_that_could_break_out_of_it() {
        for token in ["", "a'b", "a;b", "a\"b", "a b", "$(x)"] {
            assert!(block_script(token, "echo hi").is_err(), "{token:?}");
            assert!(posix_block_script(token, "echo hi").is_err(), "{token:?}");
        }
        assert!(block_script("ok-Token-1", "echo hi").is_ok());
        assert!(posix_block_script("ok-Token-1", "echo hi").is_ok());
    }

    #[test]
    fn posix_remote_shell_hook_lines_stay_under_tty_limit_and_ignore_history() {
        let hook = posix_remote_shell_hook();
        assert!(hook.ends_with('\n'));
        for line in hook.lines() {
            assert!(
                line.starts_with(' '),
                "every hook line must start with space for hist_ignore_space: {line:?}"
            );
            assert!(
                line.len() < 900,
                "hook line exceeds canonical PTY line limit: {} bytes",
                line.len()
            );
        }
        assert!(hook.contains("633;Oxide;ssh-info;"));
        assert!(hook.contains("633;Oxide;prompt;"));
        assert!(hook.contains("633;Oxide;%s;end;%s;%s"));
    }

    #[cfg(unix)]
    #[test]
    fn posix_hook_and_block_script_do_not_pollute_bash_history() {
        use std::io::Write as _;
        use std::process::Stdio;

        let block = posix_block_script("blk-1", "echo ran_ok").expect("block script");
        let block_line = block.trim_start_matches('\x15');
        let script = format!(
            "set -o history\n{}echo user_cmd\n{block_line}builtin history\n",
            posix_remote_shell_hook()
        );
        let mut child = crate::command::os_command("bash")
            .env("HISTFILE", "/dev/null")
            .env("HISTCONTROL", "ignoredups")
            .args(["--norc", "--noprofile", "-i"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn bash");
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(script.as_bytes())
            .expect("write script");
        let out = child.wait_with_output().expect("bash output");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("ran_ok"), "block did not run: {stdout:?}");
        assert!(stdout.contains("user_cmd"), "user cmd missing: {stdout:?}");
        assert!(
            !stdout.contains("_oxide_token"),
            "bash history leaked _oxide_token: {stdout:?}"
        );
        assert!(
            !stdout.contains("_oxide_rearm"),
            "bash history leaked _oxide_rearm: {stdout:?}"
        );
        assert!(
            !stdout.contains("HISTCONTROL="),
            "bash history leaked HISTCONTROL: {stdout:?}"
        );
    }
}
