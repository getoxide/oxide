//! The interactive shell of a Terminal on Unix: the user's zsh (or bash) with block markers,
//! process groups and sessions for interrupting and cleaning up.

use super::process::terminate_group;
use super::signal::{ignore_gone, session_of, signal_group, signal_process};
use crate::bounded_lines::BoundedLines;
use crate::command::find_in;
use crate::diag;
use crate::{AvailableShell, ShellKind, ShellLaunch, ShellProcess};
use portable_pty::MasterPty;
use std::ffi::{OsStr, OsString};
use std::io::{self, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

/// The `printf` format of a block's end marker: its token, exit code and folder. See the marker
/// contract in `oxide_platform::terminal` (`crates/oxide-platform/src/terminal.rs`).
macro_rules! end_marker {
    () => {
        r"'\033]633;Oxide;%s;end;%s;%s\007'"
    };
}

/// The `printf` format of the marker a prompt prints outside a block: the shell's folder. Core
/// types the next line of a Command block only at one of these (`InputGate` in `oxide-core`).
macro_rules! prompt_marker {
    () => {
        r"'\033]633;Oxide;prompt;%s\007'"
    };
}

const BLOCK_PROMPT: &str = concat!(
    r#"$(_oxide_prompt_status=$?; if [ -n "${_oxide_token-}" ]; then builtin printf "#,
    end_marker!(),
    r#" "$_oxide_token" "${_oxide_exit:-$_oxide_prompt_status}" "$PWD"; fi)"#
);

/// The suffix of the `ZDOTDIR` a zsh block terminal starts with; any other init file is bash's.
const ZSH_INIT_SUFFIX: &str = ".zsh";

/// What every zsh block terminal's `.zshrc` ends with: the hook that marks the end of a block the
/// wrapper could not finish (Ctrl+C), and empty prompts, as a block shows only what its command
/// prints. `_oxide_rearm` puts both back first and last in `precmd_functions` after user files,
/// themes or commands replaced them; it runs here, after `.zlogin` and around every block.
/// `emulate -L zsh` keeps a user's `nounset` (or any other option) out of them.
macro_rules! zsh_block_hooks {
    () => {
        concat!(
            r#"# The output of a block ends where the block ends: no reverse-video % for a missing newline.
setopt hist_ignore_space
unsetopt prompt_cr prompt_sp
_oxide_precmd() {
  local _oxide_status=$?
  emulate -L zsh
  if [[ -n ${_oxide_token-} ]]; then
    builtin printf "#,
            end_marker!(),
            r#" "$_oxide_token" "${_oxide_exit:-$_oxide_status}" "$PWD"
    _oxide_token=
  else
    builtin printf "#,
            prompt_marker!(),
            r#" "$PWD"
  fi
}
_oxide_quiet_prompt() {
  PROMPT= RPROMPT= PS2=
}
_oxide_rearm() {
  emulate -L zsh
  precmd_functions=(_oxide_precmd ${precmd_functions:#(_oxide_precmd|_oxide_quiet_prompt)} _oxide_quiet_prompt)
  _oxide_quiet_prompt
}
_oxide_rearm
"#
        )
    };
}

/// Each startup file zsh reads from the block terminal's `ZDOTDIR` runs the user's own file of
/// that name (from their `ZDOTDIR`, else the home), so aliases, `PATH` and plugins load as in
/// their own terminal. `.zshrc` then adds the hook that marks the end of a block, and `.zlogin`
/// (the last file of a login shell) hands `ZDOTDIR` back to the user.
const ZSH_STARTUP_FILES: [(&str, &str); 4] = [
    (
        ".zshenv",
        r#"_oxide_zdotdir=$ZDOTDIR
OXIDE_USER_ZDOTDIR=${OXIDE_USER_ZDOTDIR:-$HOME}
if [[ -f "$OXIDE_USER_ZDOTDIR/.zshenv" ]]; then
  ZDOTDIR=$OXIDE_USER_ZDOTDIR
  builtin source "$OXIDE_USER_ZDOTDIR/.zshenv"
  OXIDE_USER_ZDOTDIR=$ZDOTDIR
fi
ZDOTDIR=$_oxide_zdotdir
"#,
    ),
    (
        ".zprofile",
        r#"if [[ -f "$OXIDE_USER_ZDOTDIR/.zprofile" ]]; then
  ZDOTDIR=$OXIDE_USER_ZDOTDIR
  builtin source "$OXIDE_USER_ZDOTDIR/.zprofile"
  ZDOTDIR=$_oxide_zdotdir
fi
"#,
    ),
    (
        ".zshrc",
        concat!(
            r#"[[ $HISTFILE == "$_oxide_zdotdir/.zsh_history" ]] && HISTFILE="$OXIDE_USER_ZDOTDIR/.zsh_history"
if [[ -f "$OXIDE_USER_ZDOTDIR/.zshrc" ]]; then
  ZDOTDIR=$OXIDE_USER_ZDOTDIR
  builtin source "$OXIDE_USER_ZDOTDIR/.zshrc"
  ZDOTDIR=$_oxide_zdotdir
fi
"#,
            zsh_block_hooks!()
        ),
    ),
    (
        ".zlogin",
        r#"if [[ -f "$OXIDE_USER_ZDOTDIR/.zlogin" ]]; then
  ZDOTDIR=$OXIDE_USER_ZDOTDIR
  builtin source "$OXIDE_USER_ZDOTDIR/.zlogin"
fi
_oxide_rearm
export ZDOTDIR=$OXIDE_USER_ZDOTDIR
unset _oxide_zdotdir OXIDE_USER_ZDOTDIR
"#,
    ),
];

const ZSH_CLEAN_STARTUP_FILES: [(&str, &str); 2] = [
    (".zshrc", zsh_block_hooks!()),
    (".zlogin", "unset ZDOTDIR\n"),
];

const BASH_USER_CONFIG_INIT: &str = r#"if [ -f "$HOME/.bash_profile" ]; then
  . "$HOME/.bash_profile"
elif [ -f "$HOME/.bash_login" ]; then
  . "$HOME/.bash_login"
elif [ -f "$HOME/.profile" ]; then
  . "$HOME/.profile"
fi
if [ -f "$HOME/.bashrc" ]; then
  . "$HOME/.bashrc"
fi
"#;

const BASH_BLOCK_HOOKS: &str = concat!(
    r#"case ":${HISTCONTROL-}:" in
  *:ignorespace:*|*:ignoreboth:*) ;;
  *) HISTCONTROL="${HISTCONTROL:+$HISTCONTROL:}ignorespace" ;;
esac
export HISTCONTROL
_oxide_prompt_command() {
  local _oxide_prompt_status=$?
  if [ -n "${_oxide_token-}" ]; then
    builtin printf "#,
    end_marker!(),
    r#" "$_oxide_token" "${_oxide_exit:-$_oxide_prompt_status}" "$PWD"
    _oxide_token=
  else
    builtin printf "#,
    prompt_marker!(),
    r#" "$PWD"
  fi
}
_oxide_quiet_prompt() {
  PS1= PS2=
}
_oxide_rearm() {
  if [[ "$(declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
    local _oxide_filtered=() _oxide_entry
    for _oxide_entry in "${PROMPT_COMMAND[@]}"; do
      if [[ "$_oxide_entry" != _oxide_prompt_command && "$_oxide_entry" != _oxide_quiet_prompt ]]; then
        _oxide_filtered+=("$_oxide_entry")
      fi
    done
    PROMPT_COMMAND=(_oxide_prompt_command "${_oxide_filtered[@]}" _oxide_quiet_prompt)
  else
    local _oxide_pc="${PROMPT_COMMAND-}"
    while [[ "$_oxide_pc" == *[[:space:]\;] ]]; do _oxide_pc="${_oxide_pc%?}"; done
    case "$_oxide_pc" in
      "_oxide_prompt_command; "*"_oxide_quiet_prompt") PROMPT_COMMAND="$_oxide_pc" ;;
      *) PROMPT_COMMAND="_oxide_prompt_command; ${_oxide_pc:+$_oxide_pc; }_oxide_quiet_prompt" ;;
    esac
  fi
  _oxide_quiet_prompt
}
_oxide_rearm
stty isig echo
trap ':' INT
"#
);

fn resolve_unix_shell(name: &str, fallbacks: &[&str]) -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("PATH")
        && let Some(found) = find_in(&path, OsStr::new(name), None)
        && found.is_file()
    {
        return Some(found);
    }
    fallbacks
        .iter()
        .map(PathBuf::from)
        .find(|candidate| candidate.is_file())
}

fn resolve_zsh() -> Option<PathBuf> {
    user_zsh().or_else(|| {
        resolve_unix_shell(
            "zsh",
            &[
                "/bin/zsh",
                "/usr/bin/zsh",
                "/opt/homebrew/bin/zsh",
                "/usr/local/bin/zsh",
            ],
        )
    })
}

fn resolve_bash() -> Option<PathBuf> {
    resolve_unix_shell(
        "bash",
        &[
            "/bin/bash",
            "/usr/bin/bash",
            "/opt/homebrew/bin/bash",
            "/usr/local/bin/bash",
        ],
    )
}

/// The zsh a block terminal runs: the user's login shell when it is zsh (`SHELL`; macOS's
/// default when unset), else `None` and the terminal runs bash.
fn user_zsh() -> Option<PathBuf> {
    let shell = std::env::var_os("SHELL")
        .filter(|shell| !shell.is_empty())
        .map(PathBuf::from)
        .or_else(|| cfg!(target_os = "macos").then(|| PathBuf::from("/bin/zsh")))?;
    (shell.file_name() == Some("zsh".as_ref()) && shell.is_file()).then_some(shell)
}

/// Installed shells supported by Oxide on Unix (ADR-0016 allowlist).
pub fn available_shells() -> Vec<AvailableShell> {
    let mut shells = vec![AvailableShell {
        kind: ShellKind::Default,
        label: "System default".into(),
        is_default: true,
    }];
    if resolve_zsh().is_some() {
        shells.push(AvailableShell {
            kind: ShellKind::Zsh,
            label: "Zsh".into(),
            is_default: false,
        });
    }
    if resolve_bash().is_some() {
        shells.push(AvailableShell {
            kind: ShellKind::Bash,
            label: "Bash".into(),
            is_default: false,
        });
    }
    shells
}

/// Whether `shell` is in Unix's Terminal allowlist (ADR-0016).
pub fn is_shell_supported(shell: ShellKind) -> bool {
    match shell {
        ShellKind::Default => true,
        ShellKind::Zsh => resolve_zsh().is_some(),
        ShellKind::Bash => resolve_bash().is_some(),
        ShellKind::PowerShell | ShellKind::Pwsh => false,
    }
}

fn is_zsh_init(init_file: Option<&Path>) -> bool {
    init_file.is_some_and(|path| {
        path.extension()
            .is_some_and(|extension| extension == &ZSH_INIT_SUFFIX[1..])
    })
}

fn use_zsh(shell: ShellKind, init_file: Option<&Path>) -> bool {
    match shell {
        ShellKind::Zsh => true,
        ShellKind::Bash => false,
        _ => is_zsh_init(init_file) || (init_file.is_none() && user_zsh().is_some()),
    }
}

/// The shell to start. With `blocks`, the chosen shell (or user's login shell for `Default`)
/// reading Oxide's private startup files through `init_file`; without, the user's own shell.
pub fn shell_launch(
    blocks: bool,
    init_file: Option<&Path>,
    shell: ShellKind,
    load_user_config: bool,
) -> ShellLaunch {
    if blocks && use_zsh(shell, init_file) {
        let zsh = resolve_zsh().unwrap_or_else(|| PathBuf::from("/bin/zsh"));
        let mut env = vec![(
            "ZDOTDIR".into(),
            init_file
                .unwrap_or(Path::new(""))
                .to_string_lossy()
                .into_owned(),
        )];
        if load_user_config
            && let Some(user) = std::env::var_os("ZDOTDIR").filter(|dir| !dir.is_empty())
        {
            env.push((
                "OXIDE_USER_ZDOTDIR".into(),
                user.to_string_lossy().into_owned(),
            ));
        }
        return ShellLaunch {
            name: "zsh".into(),
            program: zsh.into(),
            args: vec!["-l".into(), "-i".into()],
            env,
        };
    }
    let program: OsString = if blocks {
        resolve_bash()
            .unwrap_or_else(|| PathBuf::from("/bin/bash"))
            .into()
    } else {
        match shell {
            ShellKind::Zsh => resolve_zsh()
                .unwrap_or_else(|| PathBuf::from("/bin/zsh"))
                .into(),
            ShellKind::Bash => resolve_bash()
                .unwrap_or_else(|| PathBuf::from("/bin/bash"))
                .into(),
            _ => std::env::var_os("SHELL")
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "/bin/sh".into()),
        }
    };
    let mut launch = ShellLaunch {
        name: Path::new(&program)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "sh".into()),
        program,
        args: Vec::new(),
        env: Vec::new(),
    };
    if blocks {
        launch.env.push(("PS1".into(), BLOCK_PROMPT.into()));
        launch.env.push(("PS2".into(), String::new()));
        // Debian and Ubuntu build bash to run /etc/bash.bashrc even with `--rcfile`, and that file
        // resets PS1. The init file puts the block prompt back when user config is disabled.
        launch.env.push(("_OXIDE_PS1".into(), BLOCK_PROMPT.into()));
        launch.args.push("--noprofile".into());
        if let Some(init_file) = init_file {
            launch.args.push("--rcfile".into());
            launch.args.push(init_file.into());
        }
        launch.args.extend(["-m".into(), "-i".into()]);
    }
    launch
}

/// What to type into the shell to run `command` as a block marked by `token`: one line, so a
/// syntax error in `command` is reported by `eval` instead of leaving the shell at a continuation
/// prompt. Ctrl+U first empties the line editor of anything typed or replied before it. The
/// wrapper re-arms the prompt hooks, marks the start, runs the command at the top level of the
/// live shell through `eval`, exactly as typed (its `cd`, variables, aliases and functions stay,
/// and `return` or bash's `local` behave as at the prompt), and marks the end itself; the prompt
/// hook only marks the end of a command that never got back to the wrapper (Ctrl+C). The leading
/// space keeps the wrapper out of the user's history (`hist_ignore_space`, `ignorespace`). The
/// contract has already checked `token`.
///
/// Until the line editor takes over (while startup files run, or between its prompt hook and
/// reading), the terminal reads input a line at a time and cuts a line past its limit (1024 bytes
/// on macOS), end of line included: the block would never run. A long command is therefore first
/// stored in `_oxide_cmd` by lines of at most [`BLOCK_LINE_LIMIT`] bytes, each a complete
/// statement, and the wrapper runs that variable.
pub fn block_script(token: &str, command: &str) -> io::Result<String> {
    let units = ansi_c_units(command);
    let length: usize = units.iter().map(String::len).sum();
    let (prelude, command) = if length + 3 <= BLOCK_LINE_LIMIT - BLOCK_WRAPPER_LENGTH {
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
            if chunk.len() + unit.len() > BLOCK_CHUNK {
                flush(&mut chunk, &mut prelude);
            }
            chunk.push_str(unit);
        }
        flush(&mut chunk, &mut prelude);
        (prelude, "\"$_oxide_cmd\"".to_string())
    };
    Ok(format!(
        concat!(
            "{prelude}\x15 _oxide_token='{token}'; _oxide_exit=; {{ _oxide_rearm; }} 2>/dev/null; builtin printf '\\033]633;Oxide;%s;start\\007' \"$_oxide_token\"; eval -- {command}; _oxide_exit=$?; builtin printf ",
            end_marker!(),
            " \"$_oxide_token\" \"$_oxide_exit\" \"$PWD\"; _oxide_token=; _oxide_cmd=; {{ _oxide_rearm; }} 2>/dev/null\n"
        ),
        prelude = prelude,
        token = token,
        command = command,
    ))
}

/// The longest line `block_script` types, end of line included: under the 1024 bytes a terminal
/// holds per line before the line editor reads input.
const BLOCK_LINE_LIMIT: usize = 900;
/// The wrapper's own length around the command, with a token as long as a UUID.
const BLOCK_WRAPPER_LENGTH: usize = 400;
/// At most this many bytes of quoted command per `_oxide_cmd` line.
const BLOCK_CHUNK: usize = 512;

/// `text` as the pieces of one `$'...'` word (without its quotes), which bash and zsh both read
/// back unchanged, with every line break and ASCII control character escaped so the word stays
/// on one line. `!` is escaped too: bash before 4.4 (macOS's /bin/bash) expands history inside
/// `$'...'` once a quote precedes it. A piece is one character, so the word can be split between
/// any two pieces.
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

/// A script that asks the shell itself for completions, or `None` when the shell cannot (the
/// caller then completes paths and commands without evaluating anything).
pub fn completion_script(_token: u32, _line: &str, _cursor: usize) -> Option<String> {
    None
}

/// Creates what the block terminal's shell reads at startup, in Oxide's private home and not the
/// shared temp directory: any local account could otherwise plant or read a file there. For zsh
/// it is a `ZDOTDIR` folder of startup files, for bash one rc file.
pub fn create_shell_init_file(
    home: &Path,
    id: u32,
    shell: ShellKind,
    load_user_config: bool,
) -> io::Result<Option<PathBuf>> {
    static NEXT_INIT_FILE: AtomicU32 = AtomicU32::new(0);

    let dir = home.join("terminal");
    super::fs::create_private_dir_all(&dir)?;
    let ssh_dir = home.join("ssh");
    super::fs::create_private_dir_all(&ssh_dir)?;
    let stem = format!(
        "oxide-terminal-{}-{id}-{}",
        std::process::id(),
        NEXT_INIT_FILE.fetch_add(1, Ordering::Relaxed)
    );
    let wants_zsh = match shell {
        ShellKind::Zsh => true,
        ShellKind::Bash => false,
        _ => user_zsh().is_some(),
    };
    if wants_zsh {
        let zdotdir = dir.join(format!("{stem}{ZSH_INIT_SUFFIX}"));
        let files: &[(&str, &str)] = if load_user_config {
            &ZSH_STARTUP_FILES
        } else {
            &ZSH_CLEAN_STARTUP_FILES
        };
        let ssh_wrapper = zsh_ssh_wrapper(&ssh_dir);
        create_zsh_startup_files(&zdotdir, files, ssh_wrapper.as_deref())?;
        return Ok(Some(zdotdir));
    }
    let path = dir.join(format!("{stem}.bashrc"));
    let mut file = super::fs::create_new_private_file(&path)?;
    if load_user_config {
        file.write_all(BASH_USER_CONFIG_INIT.as_bytes())?;
        file.write_all(b"unset _OXIDE_PS1\n")?;
    } else {
        file.write_all(b"PS1=$_OXIDE_PS1\nPS2=\nunset _OXIDE_PS1 PROMPT_COMMAND\n")?;
    }
    file.write_all(BASH_BLOCK_HOOKS.as_bytes())?;
    if let Some(ssh_wrapper) = bash_ssh_wrapper(&ssh_dir) {
        file.write_all(ssh_wrapper.as_bytes())?;
    }
    Ok(Some(path))
}

/// Returns the private socket directory path if it is valid UTF-8 and leaves room for OpenSSH's
/// 40-character `%C` hash within the 104-byte Unix domain socket `sun_path` limit on macOS.
fn ssh_control_dir_for_shell(ssh_dir: &Path) -> Option<String> {
    let text = ssh_dir.to_str()?;
    // `<dir>/%C` + NUL = len + 42 bytes; keep within 104 bytes.
    if text.len() + 42 > 104 {
        return None;
    }
    Some(text.replace('\'', "'\\''"))
}

fn zsh_ssh_wrapper(ssh_dir: &Path) -> Option<String> {
    let dir = ssh_control_dir_for_shell(ssh_dir)?;
    Some(format!(
        r#"if (( ! $+aliases[ssh] && ! $+functions[ssh] )); then
  function ssh {{
    emulate -L zsh
    local _oxide_cm_dir='{dir}'
    local _oxide_arg _oxide_prev= _oxide_skip=0
    if (( $# == 0 )); then
      _oxide_skip=1
    fi
    for _oxide_arg in "$@"; do
      if [[ $_oxide_prev == -o ]]; then
        case "$_oxide_arg" in
          [Cc]ontrol[Mm]aster*|[Cc]ontrol[Pp]ath*) _oxide_skip=1 ;;
        esac
        _oxide_prev=
        continue
      fi
      case "$_oxide_arg" in
        --) break ;;
        -V|-G|-Q*|-O|-O*|-S|-S*|-W|-W*) _oxide_skip=1; break ;;
        -o) _oxide_prev=-o ;;
        -o[Cc]ontrol[Mm]aster*|-o[Cc]ontrol[Pp]ath*) _oxide_skip=1; break ;;
      esac
    done
    if (( ! _oxide_skip )) && [[ -d $_oxide_cm_dir ]]; then
      command ssh -o ControlMaster=auto -o "ControlPath=$_oxide_cm_dir/%C" "$@"
    else
      command ssh "$@"
    fi
  }}
fi
"#
    ))
}

fn bash_ssh_wrapper(ssh_dir: &Path) -> Option<String> {
    let dir = ssh_control_dir_for_shell(ssh_dir)?;
    Some(format!(
        r#"if ! alias ssh >/dev/null 2>&1 && ! declare -F ssh >/dev/null 2>&1; then
  function ssh {{
    local _oxide_cm_dir='{dir}'
    local _oxide_arg _oxide_prev="" _oxide_skip=0
    if [ "$#" -eq 0 ]; then
      _oxide_skip=1
    elif [ "$#" -gt 0 ]; then
      for _oxide_arg in "$@"; do
        if [ "$_oxide_prev" = "-o" ]; then
          case "$_oxide_arg" in
            [Cc]ontrol[Mm]aster*|[Cc]ontrol[Pp]ath*) _oxide_skip=1 ;;
          esac
          _oxide_prev=""
          continue
        fi
        case "$_oxide_arg" in
          --) break ;;
          -V|-G|-Q*|-O|-O*|-S|-S*|-W|-W*) _oxide_skip=1; break ;;
          -o) _oxide_prev="-o" ;;
          -o[Cc]ontrol[Mm]aster*|-o[Cc]ontrol[Pp]ath*) _oxide_skip=1; break ;;
        esac
      done
    fi
    if [ "$_oxide_skip" -eq 0 ] && [ -d "$_oxide_cm_dir" ]; then
      command ssh -o ControlMaster=auto -o "ControlPath=$_oxide_cm_dir/%C" "$@"
    else
      command ssh "$@"
    fi
  }}
fi
"#
    ))
}

fn create_zsh_startup_files(
    zdotdir: &Path,
    files: &[(&str, &str)],
    ssh_wrapper: Option<&str>,
) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    // Not recursive: a folder that already exists is refused rather than trusted.
    std::fs::DirBuilder::new().mode(0o700).create(zdotdir)?;
    for (name, content) in files {
        let mut file = super::fs::create_new_private_file(&zdotdir.join(name))?;
        file.write_all(content.as_bytes())?;
        if *name == ".zshrc"
            && let Some(wrapper) = ssh_wrapper
        {
            file.write_all(wrapper.as_bytes())?;
        }
    }
    Ok(())
}

/// The process group to supervise for a shell: the PTY child leads its session and its group,
/// so its session/group ID is `shell_pid`. `None` where the OS has no groups.
pub fn session_group(shell_pid: u32, _master: &dyn MasterPty) -> Option<i32> {
    Some(shell_pid as i32)
}

/// Writes `input` to the shell. Ctrl+C (0x03) goes through the PTY like any key, so the line
/// discipline turns it into SIGINT for the foreground program, or hands it to a program that
/// reads raw keys (and may want a second press to quit). Only when the shell itself is in the
/// foreground does it interrupt the processes of the shell's session instead; a Ctrl+C that
/// interrupts nothing there is written through too.
pub fn write_input(
    writer: &mut dyn Write,
    input: &[u8],
    shell_pid: u32,
    master: &dyn MasterPty,
) -> io::Result<()> {
    let shell_pid = shell_pid as i32;
    let mut start = 0;
    for (index, byte) in input.iter().enumerate() {
        if *byte != 0x03 {
            continue;
        }
        writer.write_all(&input[start..index])?;
        let shell_in_foreground = master.process_group_leader() == Some(shell_pid);
        if !(shell_in_foreground && interrupt_session_processes(shell_pid)) {
            writer.write_all(&input[index..=index])?;
        }
        start = index + 1;
    }
    writer.write_all(&input[start..])?;
    writer.flush()
}

/// Force-stops whatever foreground command is running in the shell without killing the
/// interactive shell itself, so the shell can emit its block end marker and return to the prompt.
pub fn force_interrupt_foreground(shell_pid: u32, master: &dyn MasterPty) -> io::Result<()> {
    let shell_pid = shell_pid as i32;
    if shell_pid < 2 {
        return Ok(());
    }
    let mut killed = false;
    if let Some(fg_pgid) = master.process_group_leader()
        && fg_pgid != shell_pid
        && fg_pgid >= 2
        && signal_group(fg_pgid, libc::SIGKILL).is_ok()
    {
        killed = true;
    }
    if let Ok(output) = crate::command::os_command("ps")
        .args(["-A", "-o", "pid="])
        .output()
    {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let Ok(pid) = line.trim().parse::<i32>() else {
                continue;
            };
            if pid != shell_pid
                && session_of(pid) == Some(shell_pid)
                && signal_process(pid, libc::SIGKILL).is_ok()
            {
                killed = true;
            }
        }
    }
    if !killed {
        diag::best_effort(
            "signal_process",
            ignore_gone(signal_process(shell_pid, libc::SIGINT)),
        );
    }
    Ok(())
}

/// Ends a shell and everything it started. Interactive shells ignore SIGTERM but hang up on
/// SIGHUP, so the group gets that first; the shell is reaped on every poll so a zombie leader does
/// not keep the group looking alive.
pub fn close_session(group: Option<i32>, grace: Duration, shell: &mut dyn ShellProcess) {
    let Some(group) = group else { return };
    diag::best_effort(
        "signal_group",
        ignore_gone(signal_group(group, libc::SIGHUP)),
    );
    terminate_group(group, grace, || shell.reap());
    clean_up_session(Some(group));
}

/// Ends what is left of a shell's session: anything that moved to its own process group but
/// stayed in the session.
pub fn clean_up_session(group: Option<i32>) {
    let Some(session_id) = group else { return };
    if let Ok(output) = crate::command::os_command("ps")
        .args(["-A", "-o", "pid="])
        .output()
    {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            if let Ok(pid) = line.trim().parse::<i32>()
                && session_of(pid) == Some(session_id)
            {
                diag::best_effort(
                    "signal_process",
                    ignore_gone(signal_process(pid, libc::SIGKILL)),
                );
            }
        }
    }
    diag::best_effort(
        "signal_group",
        ignore_gone(signal_group(session_id, libc::SIGKILL)),
    );
}

/// The programs of the foreground job of each shell in `shell_pids`: each PTY child leads its
/// session (its session id is the shell's pid), and while a command runs the terminal's
/// foreground process group is that command's, not the shell's. Background helpers a prompt
/// starts (`gitstatusd`, a prompt's `git`) are never in the foreground group, so an idle shell
/// with a busy prompt counts as idle. Reads the process table once, through a bounded `ps`.
pub fn running_programs(shell_pids: &[u32]) -> Vec<String> {
    let sessions: Vec<i32> = shell_pids
        .iter()
        .map(|&pid| pid as i32)
        .filter(|&pid| pid >= 2)
        .collect();
    if sessions.is_empty() {
        return Vec::new();
    }
    let mut command = crate::command::os_command("ps");
    command
        .args(["-A", "-o", "pid=,pgid=,tpgid=,comm="])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let Ok(mut child) = command.spawn() else {
        return Vec::new();
    };
    let Some(stdout) = child.stdout.take() else {
        diag::best_effort("ps wait", child.wait());
        return Vec::new();
    };
    let programs = BoundedLines::new(BufReader::new(stdout), PS_LINE_CAP)
        .take(PS_MAX_LINES)
        .map_while(Result::ok)
        .filter_map(|line| {
            let row = PsRow::parse(&line)?;
            let session = session_of(row.pid)?;
            (sessions.contains(&session) && row.in_foreground_job(session))
                .then(|| program_name(row.command))
        })
        .collect();
    // A table past the cap was not read to its end: stop `ps` instead of waiting on its pipe.
    diag::best_effort("ps kill", child.kill());
    diag::best_effort("ps wait", child.wait());
    programs
}

/// The longest `ps` line read: a pid and an executable path.
pub(crate) const PS_LINE_CAP: usize = 4096;
/// The most processes read from `ps`, far above what a desktop runs.
pub(crate) const PS_MAX_LINES: usize = 65_536;

/// One line of `ps -o pid=,pgid=,tpgid=,comm=`.
struct PsRow<'a> {
    pid: i32,
    pgid: i32,
    /// The foreground process group of the process's controlling terminal (0 or -1 without one).
    tpgid: i32,
    command: &'a str,
}

impl<'a> PsRow<'a> {
    fn parse(line: &'a str) -> Option<Self> {
        let mut rest = line.trim_start();
        let mut number = || -> Option<i32> {
            let (value, tail) = rest.split_once(char::is_whitespace)?;
            rest = tail.trim_start();
            value.parse().ok()
        };
        let (pid, pgid, tpgid) = (number()?, number()?, number()?);
        Some(Self {
            pid,
            pgid,
            tpgid,
            command: rest.trim_end(),
        })
    }

    /// Whether the process is in its terminal's foreground job and that job is not the shell's
    /// own group, which the shell (the leader of `session`) leads.
    fn in_foreground_job(&self, session: i32) -> bool {
        self.tpgid > 1 && self.pgid == self.tpgid && self.pgid != session
    }
}

/// The bare name of a `ps` command column: macOS prints the full path, Linux the name.
pub(crate) fn program_name(command: &str) -> String {
    let name = command.rsplit('/').next().unwrap_or(command);
    // A login shell's `comm` starts with a dash (`-zsh`).
    name.trim_start_matches('-').to_string()
}

fn interrupt_session_processes(session_id: i32) -> bool {
    let Ok(output) = crate::command::os_command("ps")
        .args(["-A", "-o", "pid="])
        .output()
    else {
        return false;
    };
    let mut interrupted = false;
    for line in String::from_utf8_lossy(&output.stdout).lines() {
        let Ok(pid) = line.trim().parse::<i32>() else {
            continue;
        };
        if pid != session_id && session_of(pid) == Some(session_id) {
            interrupted |= signal_process(pid, libc::SIGTERM).is_ok();
        }
    }
    interrupted
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_program_name_drops_its_folder_and_login_dash() {
        assert_eq!(program_name("/usr/local/bin/node"), "node");
        assert_eq!(program_name("-zsh"), "zsh");
        assert_eq!(program_name("vim"), "vim");
    }

    #[test]
    fn a_ps_row_reads_its_numbers_and_a_command_with_spaces() {
        let row = PsRow::parse("  412   400   400 /Applications/My App.app/x").unwrap();
        assert_eq!((row.pid, row.pgid, row.tpgid), (412, 400, 400));
        assert_eq!(row.command, "/Applications/My App.app/x");
        assert!(row.in_foreground_job(300));
        assert!(!row.in_foreground_job(400), "the shell's own group is idle");
        assert!(PsRow::parse("garbage").is_none());
    }

    #[test]
    fn pids_below_two_are_refused() {
        assert!(running_programs(&[0, 1]).is_empty());
        assert!(running_programs(&[]).is_empty());
    }

    #[test]
    fn a_zsh_block_terminal_is_a_login_shell_reading_private_startup_files() {
        let home = tempfile::tempdir().expect("temporary home");
        let zdotdir = home.path().join(format!("terminal{ZSH_INIT_SUFFIX}"));
        create_zsh_startup_files(&zdotdir, &ZSH_STARTUP_FILES, None).expect("startup files");
        let mode = |path: &Path| {
            std::fs::metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(&zdotdir), 0o700);
        for (name, _) in ZSH_STARTUP_FILES {
            assert_eq!(mode(&zdotdir.join(name)), 0o600, "{name}");
        }
        // A folder that is already there (planted or left over) is never reused.
        assert!(create_zsh_startup_files(&zdotdir, &ZSH_STARTUP_FILES, None).is_err());

        let launch = shell_launch(true, Some(&zdotdir), ShellKind::Zsh, true);
        assert_eq!(launch.name, "zsh");
        assert_eq!(launch.args, ["-l", "-i"]);
        assert!(
            launch
                .env
                .contains(&("ZDOTDIR".into(), zdotdir.to_string_lossy().into_owned()))
        );
    }

    #[test]
    fn a_clean_zsh_block_terminal_skips_user_startup_files() {
        let home = tempfile::tempdir().expect("temporary home");
        let zdotdir = create_shell_init_file(home.path(), 1, ShellKind::Zsh, false)
            .expect("init")
            .expect("zdotdir");
        let zshrc = std::fs::read_to_string(zdotdir.join(".zshrc")).expect("zshrc");
        assert!(!zshrc.contains("OXIDE_USER_ZDOTDIR"));
        assert!(zshrc.contains("_oxide_precmd"));
        assert!(zshrc.contains("hist_ignore_space"));
    }

    #[test]
    fn a_bash_block_terminal_reads_its_rc_file_and_loads_user_config_when_enabled() {
        let home = tempfile::tempdir().expect("temporary home");
        let rc = create_shell_init_file(home.path(), 2, ShellKind::Bash, true)
            .expect("init")
            .expect("rcfile");
        let content = std::fs::read_to_string(&rc).expect("read rc");
        assert!(content.contains(".bash_profile"));
        assert!(content.contains(".bash_login"));
        assert!(content.contains(".profile"));
        assert!(content.contains(".bashrc"));
        assert!(content.contains("ignorespace"));
        assert!(content.contains("_oxide_prompt_command"));

        let launch = shell_launch(true, Some(&rc), ShellKind::Bash, true);
        assert_eq!(launch.name, "bash");
        assert!(launch.args.iter().any(|arg| arg == "--rcfile"));
    }

    #[test]
    fn a_clean_bash_block_terminal_skips_user_config_while_keeping_hooks() {
        let home = tempfile::tempdir().expect("temporary home");
        let rc = create_shell_init_file(home.path(), 3, ShellKind::Bash, false)
            .expect("init")
            .expect("rcfile");
        let content = std::fs::read_to_string(&rc).expect("read rc");
        assert!(!content.contains(".bash_profile"));
        assert!(!content.contains(".bashrc"));
        assert!(content.contains("ignorespace"));
        assert!(content.contains("_oxide_prompt_command"));
    }

    /// The user's own startup files run first; whatever they do to the hooks and prompts
    /// (`nounset`, a theme in `precmd_functions`, a `.zlogin` that clears it), the block hooks
    /// come out first and last and the prompts empty.
    #[test]
    fn user_startup_files_cannot_unhook_a_zsh_block_terminal() {
        let Some(zsh) = resolve_zsh() else { return };
        let home = tempfile::tempdir().expect("temporary home");
        let user = home.path().join("user");
        std::fs::create_dir(&user).expect("user zdotdir");
        std::fs::write(
            user.join(".zshrc"),
            "setopt nounset\ntheme() { PROMPT='$ '; }\nprecmd_functions=(theme)\nPROMPT='$ '\n",
        )
        .expect("user zshrc");
        std::fs::write(user.join(".zlogin"), "precmd_functions=()\nPS2='> '\n")
            .expect("user zlogin");
        let zdotdir = create_shell_init_file(home.path(), 4, ShellKind::Zsh, true)
            .expect("init")
            .expect("zdotdir");
        let output = crate::command::resolved_command(&zsh)
            .args(["-l", "-i", "-c"])
            .arg(r#"print -r -- "[${precmd_functions[1]}|${precmd_functions[-1]}|$PROMPT|$PS2]""#)
            .env("ZDOTDIR", &zdotdir)
            .env("OXIDE_USER_ZDOTDIR", &user)
            .env("HOME", home.path())
            .output()
            .expect("run zsh");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("[_oxide_precmd|_oxide_quiet_prompt||]"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    #[test]
    fn user_startup_files_cannot_unhook_a_bash_block_terminal() {
        let Some(bash) = resolve_bash() else { return };
        let home = tempfile::tempdir().expect("temporary home");
        std::fs::write(
            home.path().join(".bashrc"),
            "set -u\nPROMPT_COMMAND='theme=1'\nPS1='$ '\nPS2='> '\n",
        )
        .expect("user bashrc");
        let rc = create_shell_init_file(home.path(), 5, ShellKind::Bash, true)
            .expect("init")
            .expect("rcfile");
        let output = crate::command::resolved_command(&bash)
            .args(["--noprofile", "--rcfile"])
            .arg(&rc)
            .args([
                "-i",
                "-c",
                r#"printf '[%s|%s|%s]' "$PROMPT_COMMAND" "$PS1" "$PS2""#,
            ])
            .env("HOME", home.path())
            .stdin(Stdio::null())
            .output()
            .expect("run bash");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            stdout.contains("[_oxide_prompt_command; theme=1; _oxide_quiet_prompt||]"),
            "{stdout}{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// The wrapper is one line whatever the command holds, and the shell reads the command
    /// back unchanged: quotes, backslashes, line breaks and control characters.
    #[test]
    fn the_block_wrapper_is_one_line_that_runs_the_command_unchanged() {
        let command = "printf '%s|' \"it's\" 'a\\b' \"$(printf 'x\\001y' | od -An -c | tr -s ' ')\"\nprintf 'second line\\n'";
        let script = block_script("tok", command).expect("script");
        assert_eq!(script.matches('\n').count(), 1, "{script}");
        assert!(script.ends_with('\n'));
        for shell in [resolve_zsh(), resolve_bash()].into_iter().flatten() {
            let line = script.strip_prefix('\u{15}').expect("line editor clear");
            let output = crate::command::resolved_command(&shell)
                .arg("-c")
                .arg(line)
                .output()
                .expect("run shell");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                stdout.contains("\x1b]633;Oxide;tok;start\x07it's|a\\b|"),
                "{shell:?}: {stdout:?}"
            );
            assert!(
                stdout.contains("second line\n\x1b]633;Oxide;tok;end;0;"),
                "{shell:?}: {stdout:?}"
            );
        }
    }

    #[test]
    fn unix_allowlist_rejects_windows_shells() {
        assert!(is_shell_supported(ShellKind::Default));
        assert!(!is_shell_supported(ShellKind::PowerShell));
        assert!(!is_shell_supported(ShellKind::Pwsh));
    }

    #[test]
    fn a_long_command_is_typed_in_short_lines_and_runs_unchanged() {
        let lines: Vec<String> = (0..60)
            .map(|line| format!("printf '%s\\n' 'l{line:02}_{}é!'", "x".repeat(30)))
            .collect();
        let command = lines.join("\n");
        let script = block_script("tok", &command).expect("script");
        for line in script.split_inclusive('\n') {
            assert!(
                line.len() <= BLOCK_LINE_LIMIT,
                "{} bytes: {line}",
                line.len()
            );
            assert!(line.starts_with("\u{15} "), "{line}");
        }
        assert!(script.matches('\n').count() > 2, "{script}");
        let expected: String = (0..60)
            .map(|line| format!("l{line:02}_{}é!\n", "x".repeat(30)))
            .collect();
        for shell in [resolve_zsh(), resolve_bash()].into_iter().flatten() {
            let output = crate::command::resolved_command(&shell)
                .arg("-c")
                .arg(script.replace('\u{15}', ""))
                .output()
                .expect("run shell");
            let stdout = String::from_utf8_lossy(&output.stdout);
            assert!(
                stdout.contains(&format!(
                    "\x1b]633;Oxide;tok;start\x07{expected}\x1b]633;Oxide;tok;end;0;"
                )),
                "{shell:?}: {stdout:?}"
            );
        }
    }

    #[test]
    fn the_block_wrapper_stays_out_of_the_shell_history() {
        // Ctrl+U clears the line editor; the line it then reads starts with a space.
        let script = block_script("token", "echo hi").expect("script");
        assert!(script.strip_prefix('\u{15}').unwrap().starts_with(' '));
    }

    #[test]
    fn bash_trailing_semicolon_prompt_command_does_not_cause_syntax_error() {
        let Some(bash) = resolve_bash() else { return };
        let home = tempfile::tempdir().expect("temporary home");
        std::fs::write(
            home.path().join(".bashrc"),
            "PROMPT_COMMAND='history -a;'\n",
        )
        .expect("user bashrc");
        let rc = create_shell_init_file(home.path(), 6, ShellKind::Bash, true)
            .expect("init")
            .expect("rcfile");
        let output = crate::command::resolved_command(&bash)
            .args(["--noprofile", "--rcfile"])
            .arg(&rc)
            .args(["-i", "-c", r#"printf '[%s]' "$PROMPT_COMMAND""#])
            .env("HOME", home.path())
            .stdin(Stdio::null())
            .output()
            .expect("run bash");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            !stderr.contains("syntax error"),
            "unexpected bash syntax error: {stderr}"
        );
        assert!(
            stdout.contains("[_oxide_prompt_command; history -a; _oxide_quiet_prompt]"),
            "{stdout}{stderr}"
        );
    }

    #[test]
    fn bash_array_prompt_command_rearm_does_not_duplicate_oxide_hooks() {
        let Some(bash) = resolve_bash() else { return };
        let home = tempfile::tempdir().expect("temporary home");
        std::fs::write(
            home.path().join(".bashrc"),
            "if [[ ${BASH_VERSINFO[0]} -ge 5 ]]; then PROMPT_COMMAND=(my_hook); else PROMPT_COMMAND='my_hook'; fi\n",
        )
        .expect("user bashrc");
        let rc = create_shell_init_file(home.path(), 7, ShellKind::Bash, true)
            .expect("init")
            .expect("rcfile");
        let output = crate::command::resolved_command(&bash)
            .args(["--noprofile", "--rcfile"])
            .arg(&rc)
            .args([
                "-i",
                "-c",
                r#"_oxide_rearm; _oxide_rearm; printf '[%s]' "${PROMPT_COMMAND[*]}""#,
            ])
            .env("HOME", home.path())
            .stdin(Stdio::null())
            .output()
            .expect("run bash");
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert_eq!(
            stdout.matches("_oxide_prompt_command").count(),
            1,
            "{stdout}"
        );
        assert_eq!(stdout.matches("_oxide_quiet_prompt").count(), 1, "{stdout}");
    }

    #[test]
    fn ssh_control_dir_for_shell_enforces_sun_path_limit_and_escapes_quotes() {
        assert_eq!(
            ssh_control_dir_for_shell(Path::new("/Users/a/.oxide/ssh")).as_deref(),
            Some("/Users/a/.oxide/ssh")
        );
        assert_eq!(
            ssh_control_dir_for_shell(Path::new("/tmp/o'x/ssh")).as_deref(),
            Some("/tmp/o'\\''x/ssh")
        );
        let too_long = format!("/{}/ssh", "a".repeat(70));
        assert!(ssh_control_dir_for_shell(Path::new(&too_long)).is_none());
    }

    #[test]
    fn zsh_and_bash_ssh_wrappers_inject_control_master_and_respect_skips() {
        let short_dir = PathBuf::from(format!("/tmp/ox-cm-{}", std::process::id()));
        if short_dir.exists() {
            std::fs::remove_dir_all(&short_dir).expect("remove stale short dir");
        }
        std::fs::create_dir_all(&short_dir).expect("create short dir");

        let fake_bin = short_dir.join("bin");
        std::fs::create_dir_all(&fake_bin).expect("create fake bin");
        let fake_ssh = fake_bin.join("ssh");
        std::fs::write(&fake_ssh, "#!/bin/sh\nprintf 'ARGS:%s\\n' \"$*\"\n").expect("fake ssh");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&fake_ssh, std::fs::Permissions::from_mode(0o755))
                .expect("chmod fake ssh");
        }

        if let Some(zsh) = resolve_zsh() {
            let zdotdir = create_shell_init_file(&short_dir, 91, ShellKind::Zsh, false)
                .expect("init")
                .expect("zdotdir");
            let cmd = format!(
                "PATH={}:/usr/bin:/bin; ssh matteo@192.168.58.105; ssh -V; ssh -S /tmp/s host; ssh -o ControlMaster=no host",
                fake_bin.display()
            );
            let out = crate::command::resolved_command(&zsh)
                .args(["-l", "-i", "-c", &cmd])
                .env("ZDOTDIR", &zdotdir)
                .env("HOME", &short_dir)
                .stdin(Stdio::null())
                .output()
                .expect("run zsh");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<&str> = stdout.lines().filter(|l| l.starts_with("ARGS:")).collect();
            assert_eq!(
                lines.len(),
                4,
                "stdout={stdout} stderr={}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                lines[0].contains("-o ControlMaster=auto -o ControlPath="),
                "{lines:?}"
            );
            assert!(lines[0].contains("matteo@192.168.58.105"), "{lines:?}");
            assert_eq!(lines[1], "ARGS:-V");
            assert_eq!(lines[2], "ARGS:-S /tmp/s host");
            assert_eq!(lines[3], "ARGS:-o ControlMaster=no host");
        }

        if let Some(bash) = resolve_bash() {
            let rc = create_shell_init_file(&short_dir, 92, ShellKind::Bash, false)
                .expect("init")
                .expect("rcfile");
            let out = crate::command::resolved_command(&bash)
                .args(["--noprofile", "--rcfile"])
                .arg(&rc)
                .args([
                    "-i",
                    "-c",
                    "set -u; ssh matteo@192.168.58.105; ssh -V; ssh -S /tmp/s host; ssh -o ControlMaster=no host",
                ])
                .env("HOME", &short_dir)
                .env("PATH", format!("{}:/usr/bin:/bin", fake_bin.display()))
                .stdin(Stdio::null())
                .output()
                .expect("run bash");
            let stdout = String::from_utf8_lossy(&out.stdout);
            let lines: Vec<&str> = stdout.lines().filter(|l| l.starts_with("ARGS:")).collect();
            assert_eq!(
                lines.len(),
                4,
                "stdout={stdout} stderr={}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(
                lines[0].contains("-o ControlMaster=auto -o ControlPath="),
                "{lines:?}"
            );
            assert!(lines[0].contains("matteo@192.168.58.105"), "{lines:?}");
            assert_eq!(lines[1], "ARGS:-V");
            assert_eq!(lines[2], "ARGS:-S /tmp/s host");
            assert_eq!(lines[3], "ARGS:-o ControlMaster=no host");
        }

        std::fs::remove_dir_all(&short_dir).expect("cleanup short dir");
    }
}
