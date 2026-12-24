//! The privacy-safe rolling file log and the global panic hook.
//!
//! Oxide keeps a small log the user can share when something breaks, so the log must never
//! carry secrets (ADR-0016): every message is redacted before it is queued — URL credentials,
//! token and secret patterns, and the user's home directory prefix — and is capped to one
//! sanitized line.
//!
//! The shape keeps the cost off the calling threads:
//!
//! - [`log`] filters by level, redacts, and `try_send`s into a bounded channel of
//!   [`CHANNEL_CAPACITY`] records. A full or dead channel never blocks the caller; dropped
//!   records are counted and the writer reports the count once it catches up.
//! - One background thread owns the file. It batches the queued records and flushes when the
//!   queue drains, on `ERROR`, on an explicit [`flush`], and on [`shutdown`]; there is no
//!   per-line `fsync`.
//! - The family is capped at [`MAX_FILES`] files of [`MAX_FILE_BYTES`] each (`oxide.log` plus
//!   `oxide.1.log` .. `oxide.4.log`): [`MAX_FILE_BYTES`] * [`MAX_FILES`] on disk at most.
//!
//! [`install_panic_hook`] turns a panic into a `FATAL` line (thread, location, redacted
//! message) delivered synchronously, with a direct write to the file when the writer cannot be
//! reached, and then runs the hook that was installed before it.
//!
//! The level defaults to `INFO`; the optional `OXIDE_LOG` environment variable selects `off`,
//! `error`, `warn`, `info` or `debug`.

use crate::diag::{self, SenderExt};
use crate::sync::LockExt;
use crossbeam_channel::{Receiver, Sender, TrySendError, bounded, select};
use std::any::Any;
use std::fs::{File, OpenOptions};
use std::io::{self, Write};
use std::panic::PanicHookInfo;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

/// The largest one log file grows to before it is rotated.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// The whole family size: `oxide.log` plus `oxide.1.log` .. `oxide.4.log`.
pub const MAX_FILES: usize = 5;

/// How many records the channel holds before [`log`] starts dropping and counting.
const CHANNEL_CAPACITY: usize = 512;
/// The room for [`Control`] messages; [`flush`] waits for each answer, so one slot suffices.
const CONTROL_CAPACITY: usize = 4;
/// One message never grows past this many UTF-8 bytes on disk.
const MAX_MESSAGE_BYTES: usize = 4 * 1024;
/// The active file's name; the rotated ones are `oxide.1.log` .. `oxide.4.log`.
const ACTIVE_LOG: &str = "oxide.log";
/// What replaces every secret value.
const REDACTED: &str = "[redacted]";
/// How long [`flush`] and the panic hook wait for the writer before giving up on it.
const ACK_TIMEOUT: Duration = Duration::from_secs(2);
/// How long the panic hook waits for the channel to take the `FATAL` record.
const FATAL_DELIVERY_TIMEOUT: Duration = Duration::from_secs(1);
/// Token prefixes whose value is a secret; the prefix stays, the value is replaced.
const TOKEN_PREFIXES: [&str; 8] = [
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "ghr_",
    "github_pat_",
    "sk-",
    "xoxb-",
];
/// The `Bearer` scheme: the scheme stays, the token after it is replaced.
const BEARER_PREFIX: &str = "Bearer ";
/// `key=value` secrets: the key stays, the value is replaced.
const PAIR_KEYS: [&str; 5] = ["token=", "password=", "secret=", "api_key=", "apikey="];

/// How severe a record is. Declared from most to least severe, so `level <= threshold` means
/// "log this": [`Level::Error`] is below every other variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
}

impl Level {
    fn label(self) -> &'static str {
        match self {
            Level::Error => "ERROR",
            Level::Warn => "WARN",
            Level::Info => "INFO",
            Level::Debug => "DEBUG",
        }
    }

    fn from_name(name: &str) -> Option<Level> {
        match name {
            "error" => Some(Level::Error),
            "warn" => Some(Level::Warn),
            "info" => Some(Level::Info),
            "debug" => Some(Level::Debug),
            _ => None,
        }
    }
}

/// One queued record. The message is already redacted and single-line; [`Record::Fatal`]
/// carries the panic hook's parts so the writer formats them like every other line.
enum Record {
    Entry {
        level: Level,
        target: String,
        message: String,
    },
    Fatal {
        thread: String,
        location: String,
        message: String,
    },
}

/// What the writer thread does beyond writing: answer a [`flush`] or stop for [`shutdown`].
enum Control {
    Flush(std::sync::mpsc::Sender<()>),
    Shutdown,
}

/// The state [`init`] publishes once for the process.
struct Global {
    /// `None` means `OXIDE_LOG=off`: nothing is logged at all.
    level: Option<Level>,
    home_dir: PathBuf,
    log_dir: PathBuf,
    data_tx: Sender<Record>,
    ctl_tx: Sender<Control>,
    dropped: Arc<AtomicU64>,
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// Set by [`shutdown`], so later calls skip a writer that is already gone.
    stopped: AtomicBool,
}

static GLOBAL: OnceLock<Global> = OnceLock::new();

/// Starts the logging for this process: creates `log_dir` privately, opens `oxide.log` for
/// appending (rotating only when it is full) and spawns the writer thread. Idempotent — a second
/// call is a no-op — and never panics: a failure to start logging is returned, the app keeps
/// running without a file log.
///
/// `version` names the build in the first line; `home_dir` is what [`redact`] replaces with `~`.
pub fn init(log_dir: &Path, version: &str, home_dir: &Path) -> io::Result<()> {
    if GLOBAL.get().is_some() {
        return Ok(());
    }
    let level = level_from_env();
    let (data_tx, data_rx) = bounded(CHANNEL_CAPACITY);
    let (ctl_tx, ctl_rx) = bounded(CONTROL_CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    let writer = Writer::new(log_dir, data_rx, ctl_rx, Arc::clone(&dropped))?;
    let handle = std::thread::Builder::new()
        .name("oxide-log".to_owned())
        .spawn(move || writer.run())?;
    let boot = Record::Entry {
        level: Level::Info,
        target: "boot".to_owned(),
        message: format!(
            "oxide {version} log started (level {})",
            level.map(Level::label).unwrap_or("off")
        ),
    };
    diag::best_effort("queue the boot record", data_tx.try_send(boot));
    let global = Global {
        level,
        home_dir: home_dir.to_path_buf(),
        log_dir: log_dir.to_path_buf(),
        data_tx,
        ctl_tx,
        dropped,
        writer: Mutex::new(Some(handle)),
        stopped: AtomicBool::new(false),
    };
    if let Err(stale) = GLOBAL.set(global) {
        // Another thread won the race; dropping its senders ends its writer on its own.
        drop(stale);
    }
    Ok(())
}

/// Installs the panic hook: a panicking thread logs a `FATAL` line (thread name, `file:line`,
/// redacted message), flushes it to disk synchronously — writing straight to the file when the
/// writer thread cannot be reached — and then runs the hook that was installed before it.
/// Idempotent: a second call does nothing.
pub fn install_panic_hook() {
    static INSTALLED: AtomicBool = AtomicBool::new(false);
    if INSTALLED
        .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
        .is_err()
    {
        return;
    }
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        report_panic(info);
        previous(info);
    }));
}

/// Queues `message` from `target` at `level`, unless the level is below the process threshold.
/// Never blocks: a full channel drops the record and counts it for the writer to report.
pub fn log(level: Level, target: &str, message: &str) {
    let Some(global) = GLOBAL.get() else {
        return;
    };
    if global.stopped.load(Ordering::Relaxed) {
        return;
    }
    let Some(threshold) = global.level else {
        return;
    };
    if level > threshold {
        return;
    }
    let record = Record::Entry {
        level,
        target: target.to_owned(),
        message: redact(message, Some(global.home_dir.as_path())),
    };
    match global.data_tx.try_send(record) {
        Ok(()) => {}
        Err(TrySendError::Full(_)) => {
            global.dropped.fetch_add(1, Ordering::Relaxed);
        }
        // The writer is gone (after [`shutdown`]): there is nowhere left to write.
        Err(TrySendError::Disconnected(_)) => {}
    }
}

/// [`log`] at [`Level::Error`].
pub fn error(target: &str, message: &str) {
    log(Level::Error, target, message);
}

/// [`log`] at [`Level::Warn`].
pub fn warn(target: &str, message: &str) {
    log(Level::Warn, target, message);
}

/// [`log`] at [`Level::Info`].
pub fn info(target: &str, message: &str) {
    log(Level::Info, target, message);
}

/// [`log`] at [`Level::Debug`].
pub fn debug(target: &str, message: &str) {
    log(Level::Debug, target, message);
}

/// Waits until the writer has flushed everything queued so far. A barrier the panic hook and
/// [`shutdown`] rely on; it gives up after [`ACK_TIMEOUT`] rather than hang the caller.
pub fn flush() {
    let Some(global) = GLOBAL.get() else {
        return;
    };
    if global.stopped.load(Ordering::Relaxed) {
        return;
    }
    let (ack, replied) = std::sync::mpsc::channel();
    global.ctl_tx.tell(Control::Flush(ack));
    diag::best_effort("wait for the log flush", replied.recv_timeout(ACK_TIMEOUT));
}

/// Stops the writer: it drains what is queued, flushes once more and ends; this call then joins
/// it. Later [`log`] calls are no-ops and a panic still reaches the file through the hook's
/// direct-write fallback.
pub fn shutdown() {
    let Some(global) = GLOBAL.get() else {
        return;
    };
    if global.stopped.swap(true, Ordering::Relaxed) {
        return;
    }
    global.ctl_tx.tell(Control::Shutdown);
    if let Some(handle) = global.writer.lock_recover().take() {
        diag::joined("log writer", handle.join());
    }
}

/// `text` with everything private removed: URL credentials, token and secret values, the
/// `home_dir` prefix (both `/` and `\` separators), control characters (so one message stays
/// one line) and the length, capped at [`MAX_MESSAGE_BYTES`] UTF-8 bytes on a character
/// boundary. Pure, so every rule is testable without a logger running.
pub fn redact(text: &str, home_dir: Option<&Path>) -> String {
    let text = redact_url_credentials(text);
    let text = redact_secrets(&text);
    let text = match home_dir {
        Some(home) => replace_home(&text, home),
        None => text,
    };
    let text = single_line(&text);
    cap_bytes(&text, MAX_MESSAGE_BYTES)
}

/// The level this process logs at: `OXIDE_LOG` selects `off`, `error`, `warn`, `info` or
/// `debug`; unset, empty or unrecognized leaves the default `INFO`.
fn level_from_env() -> Option<Level> {
    setting_from_value(std::env::var("OXIDE_LOG").ok().as_deref())
}

/// [`level_from_env`] split so the mapping is testable without touching the environment.
fn setting_from_value(value: Option<&str>) -> Option<Level> {
    let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) else {
        return Some(Level::Info);
    };
    if value.eq_ignore_ascii_case("off") {
        return None;
    }
    Level::from_name(&value.to_ascii_lowercase()).or(Some(Level::Info))
}

/// The panic hook's body: one `FATAL` line, delivered synchronously, then nothing else — the
/// hook that ran before keeps whatever output it had.
fn report_panic(info: &PanicHookInfo<'_>) {
    let location = match info.location() {
        Some(location) => format!("{}:{}", location.file(), location.line()),
        None => "<unknown location>".to_owned(),
    };
    let thread = std::thread::current()
        .name()
        .map(str::to_owned)
        .unwrap_or_else(|| "<unnamed>".to_owned());
    let message = payload_message(info.payload());
    let redacted = redact(
        &message,
        GLOBAL.get().map(|global| global.home_dir.as_path()),
    );
    deliver_fatal(&thread, &location, &redacted);
}

/// The panic payload as text: `&str` and `String` are the messages `panic!` produces; anything
/// else has no message to show.
fn payload_message(payload: &(dyn Any + Send)) -> String {
    if let Some(text) = payload.downcast_ref::<&str>() {
        (*text).to_owned()
    } else if let Some(text) = payload.downcast_ref::<String>() {
        text.clone()
    } else {
        "non-string panic payload".to_owned()
    }
}

/// Hands the `FATAL` record to the writer and waits for the flush; when the writer cannot take
/// or flush it, the line is appended to the file directly.
fn deliver_fatal(thread: &str, location: &str, message: &str) {
    let line = fatal_line(&timestamp_utc(), thread, location, message);
    let Some(global) = GLOBAL.get() else {
        // Logging never started: the hook that runs after this one is the only record.
        return;
    };
    let record = Record::Fatal {
        thread: thread.to_owned(),
        location: location.to_owned(),
        message: message.to_owned(),
    };
    let delivered = global
        .data_tx
        .send_timeout(record, FATAL_DELIVERY_TIMEOUT)
        .is_ok();
    let flushed = if delivered {
        let (ack, replied) = std::sync::mpsc::channel();
        global.ctl_tx.tell(Control::Flush(ack));
        replied.recv_timeout(ACK_TIMEOUT).is_ok()
    } else {
        false
    };
    if !flushed {
        // The writer did not take it (gone, hung or full): the file is the last resort. The
        // line may appear twice if the writer wakes up late; a crash outranks a duplicate.
        let path = global.log_dir.join(ACTIVE_LOG);
        diag::best_effort(
            "append the panic line directly",
            append_direct(&path, &line).map(drop),
        );
    }
}

/// Appends one line to the active log without going through the writer (the panic fallback).
/// The file already exists with private permissions; a file created here inherits the private
/// directory's ACLs (`0700` keeps it owner-only on Unix).
fn append_direct(path: &Path, line: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().append(true).create(true).open(path)?;
    file.write_all(line.as_bytes())?;
    file.flush()
}

/// The writer thread's state: the log family in `dir`, the two channels and the drop counter
/// shared with [`log`].
struct Writer {
    dir: PathBuf,
    dropped: Arc<AtomicU64>,
    data_rx: Receiver<Record>,
    ctl_rx: Receiver<Control>,
    file: Option<File>,
    size: u64,
}

impl Writer {
    fn new(
        dir: &Path,
        data_rx: Receiver<Record>,
        ctl_rx: Receiver<Control>,
        dropped: Arc<AtomicU64>,
    ) -> io::Result<Writer> {
        crate::fs::create_private_dir_all(dir)?;
        let active = dir.join(ACTIVE_LOG);
        let file = open_active_private(&active)?;
        let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        Ok(Writer {
            dir: dir.to_path_buf(),
            dropped,
            data_rx,
            ctl_rx,
            file: Some(file),
            size,
        })
    }

    /// The thread loop: write records in batches, answer flushes, and on `Shutdown` deliver
    /// what is already queued, flush once more and end.
    fn run(self) {
        let Self {
            mut file,
            mut size,
            dir,
            dropped,
            data_rx,
            ctl_rx,
        } = self;
        loop {
            select! {
                recv(&data_rx) -> received => {
                    let record = match received {
                        Ok(record) => record,
                        // Every sender is gone: nothing can ever arrive again.
                        Err(_) => break,
                    };
                    let mut error = record.is_error();
                    write_record(&mut file, &mut size, &dir, &record);
                    // Batch: take everything already queued, then flush when the queue is empty.
                    while let Ok(next) = data_rx.try_recv() {
                        error |= next.is_error();
                        write_record(&mut file, &mut size, &dir, &next);
                    }
                    if error || data_rx.is_empty() {
                        report_dropped(&mut file, &mut size, &dir, &dropped);
                        flush_file(&mut file);
                    }
                }
                recv(&ctl_rx) -> received => {
                    match received {
                        Ok(Control::Flush(ack)) => {
                            drain_and_flush(&mut file, &mut size, &dir, &dropped, &data_rx);
                            diag::best_effort("answer the log flush", ack.send(()));
                        }
                        Ok(Control::Shutdown) => {
                            drain_and_flush(&mut file, &mut size, &dir, &dropped, &data_rx);
                            break;
                        }
                        Err(_) => break,
                    }
                }
            }
        }
    }
}

impl Record {
    fn is_error(&self) -> bool {
        matches!(
            self,
            Record::Entry {
                level: Level::Error,
                ..
            }
        )
    }
}

/// Opens the active log for appending; the first time it exists, [`crate::fs::create_private_file`]
/// gives it the private permissions before the append handle takes over.
fn open_active_private(path: &Path) -> io::Result<File> {
    if !path.exists() {
        crate::fs::create_private_file(path)?;
    }
    OpenOptions::new().append(true).open(path)
}

/// Formats and appends one record, rotating first when the file is full. A failed write is
/// reported on stderr and the record is lost: the log never stops the app over a disk problem.
fn write_record(file: &mut Option<File>, size: &mut u64, dir: &Path, record: &Record) {
    let line = match record {
        Record::Entry {
            level,
            target,
            message,
        } => format_line(*level, target, message),
        Record::Fatal {
            thread,
            location,
            message,
        } => fatal_line(&timestamp_utc(), thread, location, message),
    };
    if let Err(error) = write_line(file, size, dir, &line) {
        diag::best_effort("write the log line", Err::<(), _>(error));
    }
}

fn write_line(file: &mut Option<File>, size: &mut u64, dir: &Path, line: &str) -> io::Result<()> {
    if file.is_none() {
        *file = Some(open_active_private(&dir.join(ACTIVE_LOG))?);
    }
    if *size >= MAX_FILE_BYTES {
        rotate(file, size, dir)?;
    }
    if let Some(file) = file.as_mut() {
        file.write_all(line.as_bytes())?;
        *size += line.len() as u64;
    }
    Ok(())
}

/// Moves the family one slot older (`oxide.log` -> `oxide.1.log` -> ... ) and opens a fresh
/// active file; the oldest slot is removed first so the family stays at [`MAX_FILES`]. A rename
/// that fails is reported and skipped: a stuck generation must not stop the logging.
fn rotate(file: &mut Option<File>, size: &mut u64, dir: &Path) -> io::Result<()> {
    *file = None;
    *size = 0;
    let active = dir.join(ACTIVE_LOG);
    if let Err(error) = std::fs::remove_file(rotated_log(dir, MAX_FILES - 1))
        && error.kind() != io::ErrorKind::NotFound
    {
        diag::best_effort("remove the oldest log", Err::<(), _>(error));
    }
    for index in (1..MAX_FILES - 1).rev() {
        let from = rotated_log(dir, index);
        if from.exists()
            && let Err(error) = std::fs::rename(&from, rotated_log(dir, index + 1))
        {
            diag::best_effort("shift a log generation", Err::<(), _>(error));
        }
    }
    if active.exists()
        && let Err(error) = std::fs::rename(&active, rotated_log(dir, 1))
    {
        diag::best_effort("rotate the log", Err::<(), _>(error));
    }
    *file = Some(open_active_private(&active)?);
    Ok(())
}

fn rotated_log(dir: &Path, index: usize) -> PathBuf {
    dir.join(format!("oxide.{index}.log"))
}

/// Writes the drop report once the writer has caught up, so the user learns what the bounded
/// channel could not hold.
fn report_dropped(file: &mut Option<File>, size: &mut u64, dir: &Path, dropped: &AtomicU64) {
    let dropped = dropped.swap(0, Ordering::Relaxed);
    if dropped == 0 {
        return;
    }
    let line = format_line(
        Level::Warn,
        "log",
        &format!("{dropped} log records were dropped because the channel was full"),
    );
    if let Err(error) = write_line(file, size, dir, &line) {
        diag::best_effort("write the log line", Err::<(), _>(error));
    }
}

fn flush_file(file: &mut Option<File>) {
    if let Some(file) = file.as_mut() {
        diag::best_effort("flush the log file", file.flush());
    }
}

/// Delivers every record already queued and syncs the file, so whoever waits on the writer learns
/// only once the log holds everything sent before them.
fn drain_and_flush(
    file: &mut Option<File>,
    size: &mut u64,
    dir: &Path,
    dropped: &AtomicU64,
    data_rx: &Receiver<Record>,
) {
    while let Ok(record) = data_rx.try_recv() {
        write_record(file, size, dir, &record);
    }
    report_dropped(file, size, dir, dropped);
    flush_file(file);
}

fn format_line(level: Level, target: &str, message: &str) -> String {
    format!(
        "{} {:<5} {target}: {message}\n",
        timestamp_utc(),
        level.label()
    )
}

fn fatal_line(timestamp: &str, thread: &str, location: &str, message: &str) -> String {
    format!("{timestamp} FATAL {thread} at {location}: {message}\n")
}

/// The current UTC time as `YYYY-MM-DDTHH:MM:SSZ`, computed from the Unix epoch without a
/// date crate (the log has no new dependencies).
fn timestamp_utc() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let (year, month, day) = civil_from_days(i64::try_from(secs / 86_400).unwrap_or(0));
    let second_of_day = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        second_of_day / 3600,
        (second_of_day % 3600) / 60,
        second_of_day % 60
    )
}

/// Days since 1970-01-01 to a Gregorian calendar date (Howard Hinnant's `civil_from_days`;
/// the era starts in March, so January and February roll the year over).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        shifted - 146_096
    } / 146_097;
    let day_of_era = shifted - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let shifted_month = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * shifted_month + 2) / 5 + 1) as u32;
    let month = if shifted_month < 10 {
        shifted_month + 3
    } else {
        shifted_month - 9
    } as u32;
    (year + u32::from(month <= 2) as i64, month, day)
}

/// Removes the userinfo (`user:password@`) from every `scheme://userinfo@host` URL in `text`.
/// The same rule Core applies to Git and `gh` errors; this crate sits below Core, so the rule
/// lives here too.
fn redact_url_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let authority_start = at + 3;
        out.push_str(&rest[..authority_start]);
        rest = &rest[authority_start..];
        // The authority ends at the path, query, fragment, whitespace or a quote.
        let end = rest
            .find(|c: char| {
                c.is_whitespace() || matches!(c, '/' | '?' | '#' | '\'' | '"' | '<' | '>')
            })
            .unwrap_or(rest.len());
        if let Some(last_at) = rest[..end].rfind('@') {
            rest = &rest[last_at + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// Replaces every secret value with [`REDACTED`], keeping the prefix or key that marks it, and
/// only where the match starts at a word boundary (so `task-manager` is not a `sk-` token).
fn redact_secrets(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    let mut boundary = true;
    while let Some(ch) = rest.chars().next() {
        if boundary && let Some((consumed, keep)) = secret_at(rest) {
            out.push_str(&rest[..keep]);
            out.push_str(REDACTED);
            rest = &rest[consumed..];
            boundary = true;
            continue;
        }
        out.push(ch);
        boundary = !ch.is_ascii_alphanumeric();
        rest = &rest[ch.len_utf8()..];
    }
    out
}

/// If a secret starts at the beginning of `rest`: how many bytes to replace (prefix and value)
/// and how many prefix bytes to keep. An empty value is not a secret, so it never matches.
fn secret_at(rest: &str) -> Option<(usize, usize)> {
    for prefix in TOKEN_PREFIXES {
        if let Some(value) = rest.strip_prefix(prefix) {
            let end = value
                .char_indices()
                .find(|(_, c)| !matches!(c, 'a'..='z' | 'A'..='Z' | '0'..='9' | '-' | '_'))
                .map_or(value.len(), |(index, _)| index);
            if end > 0 {
                return Some((prefix.len() + end, prefix.len()));
            }
        }
    }
    if let Some(value) = rest.strip_prefix(BEARER_PREFIX) {
        let end = value
            .char_indices()
            .find(|(_, c)| {
                !(c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '=' | '+' | '/'))
            })
            .map_or(value.len(), |(index, _)| index);
        if end > 0 {
            return Some((BEARER_PREFIX.len() + end, BEARER_PREFIX.len()));
        }
    }
    for key in PAIR_KEYS {
        if let Some(value) = rest.strip_prefix(key) {
            // A quoted value runs to its closing quote; a bare one to the next delimiter.
            let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''));
            let end = match quote {
                Some(quote) => value
                    .char_indices()
                    .skip(1)
                    .find(|(_, c)| *c == quote)
                    .map_or(value.len(), |(index, _)| index + 1),
                None => value
                    .char_indices()
                    .find(|(_, c)| {
                        c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | '&' | '`')
                    })
                    .map_or(value.len(), |(index, _)| index),
            };
            if end > 0 {
                return Some((key.len() + end, key.len()));
            }
        }
    }
    None
}

/// Replaces every occurrence of `home` with `~`, treating `/` and `\` as the same separator and
/// ASCII letters as equal ignoring case, so both path spellings are caught. A home made only of
/// separators or dots (like `/`) would match everywhere and is left alone.
fn replace_home(text: &str, home: &Path) -> String {
    let pattern: Vec<char> = home.as_os_str().to_string_lossy().chars().collect();
    if pattern.is_empty() || pattern.iter().all(|c| matches!(c, '/' | '\\' | '.')) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(ch) = rest.chars().next() {
        if let Some(consumed) = match_at(rest, &pattern) {
            out.push('~');
            rest = &rest[consumed..];
        } else {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

/// The length in bytes of `pattern` matched at the start of `text`, with `/` and `\` equal and
/// ASCII case-insensitive; `None` when it does not match.
fn match_at(text: &str, pattern: &[char]) -> Option<usize> {
    let mut offset = 0;
    for expected in pattern {
        let actual = text[offset..].chars().next()?;
        if !same_path_char(actual, *expected) {
            return None;
        }
        offset += actual.len_utf8();
    }
    Some(offset)
}

fn same_path_char(a: char, b: char) -> bool {
    if a == b {
        return true;
    }
    let separator = |c: char| c == '/' || c == '\\';
    if separator(a) && separator(b) {
        return true;
    }
    a.is_ascii() && b.is_ascii() && a.eq_ignore_ascii_case(&b)
}

/// Control characters become spaces, so one message stays one line.
fn single_line(text: &str) -> String {
    if !text.chars().any(|c| c.is_control()) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        out.push(if ch.is_control() { ' ' } else { ch });
    }
    out
}

/// Truncates to at most `max_bytes` on a character boundary, ending with an ellipsis that fits
/// inside the cap.
fn cap_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes - "…".len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(max_bytes);
    out.push_str(&text[..end]);
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::sync::mpsc as std_mpsc;

    fn read_file(path: &Path) -> String {
        let mut text = String::new();
        File::open(path)
            .and_then(|mut file| file.read_to_string(&mut text))
            .expect("read the log file");
        text
    }

    fn read_all(dir: &Path) -> String {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("read the log directory")
            .filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().into_owned()))
            .collect();
        names.sort();
        let mut text = String::new();
        for name in names {
            text.push_str(&read_file(&dir.join(name)));
        }
        text
    }

    fn entry(level: Level, target: &str, message: &str) -> Record {
        Record::Entry {
            level,
            target: target.to_owned(),
            message: message.to_owned(),
        }
    }

    /// A writer on the real loop, fed through its channels, so the batching, flushing and
    /// shutdown behaviour is the one that ships.
    struct Harness {
        dir: tempfile::TempDir,
        data_tx: Sender<Record>,
        ctl_tx: Sender<Control>,
        dropped: Arc<AtomicU64>,
        joiner: Option<std::thread::JoinHandle<()>>,
    }

    impl Harness {
        fn new() -> Harness {
            Harness::with_capacity(CHANNEL_CAPACITY)
        }

        fn with_capacity(capacity: usize) -> Harness {
            let dir = tempfile::tempdir().expect("temp dir");
            let (data_tx, data_rx) = bounded(capacity);
            let (ctl_tx, ctl_rx) = bounded(CONTROL_CAPACITY);
            let dropped = Arc::new(AtomicU64::new(0));
            let writer =
                Writer::new(dir.path(), data_rx, ctl_rx, Arc::clone(&dropped)).expect("writer");
            let joiner = std::thread::spawn(move || writer.run());
            Harness {
                dir,
                data_tx,
                ctl_tx,
                dropped,
                joiner: Some(joiner),
            }
        }

        fn path(&self) -> PathBuf {
            self.dir.path().join(ACTIVE_LOG)
        }

        fn send(&self, record: Record) {
            self.data_tx.send(record).expect("send the record");
        }

        fn flush_and_wait(&self) {
            let (ack, replied) = std_mpsc::channel();
            self.ctl_tx
                .send(Control::Flush(ack))
                .expect("send the flush");
            replied.recv().expect("the flush answer");
        }

        fn shutdown_and_wait(&mut self) {
            // Taking the joiner first makes the second call (the `Drop` one, when the test
            // already shut down) a no-op instead of a send to a dead writer.
            let Some(joiner) = self.joiner.take() else {
                return;
            };
            self.ctl_tx.send(Control::Shutdown).expect("send shutdown");
            diag::joined("test writer", joiner.join());
        }
    }

    impl Drop for Harness {
        fn drop(&mut self) {
            self.shutdown_and_wait();
        }
    }

    #[test]
    fn redact_removes_url_credentials() {
        assert_eq!(
            redact(
                "fatal: unable to access 'https://user:s3cret-token@host/repo.git/': 403",
                None
            ),
            "fatal: unable to access 'https://host/repo.git/': 403"
        );
        assert_eq!(
            redact("a https://u:p@one/x then git://v:q@two:9418/y", None),
            "a https://one/x then git://two:9418/y"
        );
    }

    #[test]
    fn redact_leaves_credential_free_urls_alone() {
        for text in [
            "https://host/path/with@sign",
            "git@host:owner/repo.git",
            "https://host/repo.git",
        ] {
            assert_eq!(redact(text, None), text);
        }
    }

    #[test]
    fn redact_replaces_token_values_and_keeps_the_prefix() {
        for prefix in [
            "ghp_",
            "gho_",
            "ghs_",
            "ghu_",
            "ghr_",
            "github_pat_",
            "sk-",
            "xoxb-",
        ] {
            assert_eq!(
                redact(&format!("{prefix}ABC123-def_end"), None),
                format!("{prefix}[redacted]")
            );
        }
    }

    #[test]
    fn redact_does_not_touch_a_word_that_only_ends_with_a_prefix() {
        assert_eq!(
            redact("task-manager and risk-analysis", None),
            "task-manager and risk-analysis"
        );
    }

    #[test]
    fn redact_replaces_bearer_tokens() {
        assert_eq!(
            redact("authorization: Bearer eyJhbGci.eyJzdWIi.sig done", None),
            "authorization: Bearer [redacted] done"
        );
    }

    #[test]
    fn redact_replaces_key_value_secrets() {
        assert_eq!(redact("token=abc123 more", None), "token=[redacted] more");
        assert_eq!(redact("apikey=abc123", None), "apikey=[redacted]");
        assert_eq!(
            redact("password=\"my secret\" end", None),
            "password=[redacted] end"
        );
        assert_eq!(
            redact("https://host/path?token=abc&x=1", None),
            "https://host/path?token=[redacted]&x=1"
        );
    }

    #[test]
    fn redact_replaces_the_home_prefix_with_both_separators() {
        assert_eq!(
            redact("at C:/Users/alice/x", Some(Path::new("C:\\Users\\alice"))),
            "at ~/x"
        );
        assert_eq!(
            redact(
                "open C:\\Users\\alice\\file",
                Some(Path::new("C:/Users/alice"))
            ),
            "open ~\\file"
        );
        assert_eq!(
            redact("in /home/alice/notes", Some(Path::new("/home/alice"))),
            "in ~/notes"
        );
    }

    #[test]
    fn redact_keeps_multibyte_text_intact() {
        assert_eq!(redact("è https://u:p@host/é", None), "è https://host/é");
    }

    #[test]
    fn redact_folds_control_characters_into_one_line() {
        assert_eq!(
            redact("first\tline\nsecond\r\nthird", None),
            "first line second  third"
        );
    }

    #[test]
    fn redact_caps_at_four_kib_on_a_character_boundary() {
        let capped = redact(&"x".repeat(5000), None);
        assert_eq!(capped.len(), MAX_MESSAGE_BYTES);
        assert!(capped.ends_with('…'));

        let multibyte = redact(&"é".repeat(3000), None);
        assert!(multibyte.len() <= MAX_MESSAGE_BYTES);
        assert!(multibyte.ends_with('…'));
    }

    #[test]
    fn civil_from_days_matches_known_dates() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(1), (1970, 1, 2));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(civil_from_days(19_783), (2024, 3, 1));
    }

    #[test]
    fn timestamp_utc_has_the_utc_shape() {
        let stamp = timestamp_utc();
        assert_eq!(stamp.len(), 20);
        assert!(stamp.ends_with('Z'));
        assert_eq!(&stamp[4..5], "-");
    }

    #[test]
    fn rotation_keeps_at_most_five_files() {
        let dir = tempfile::tempdir().expect("temp dir");
        let mut file = Some(open_active_private(&dir.path().join(ACTIVE_LOG)).expect("open"));
        let mut size: u64;
        let line = format_line(Level::Info, "test", "x");
        // Pretend the file is full before every write: each write rotates first, so after
        // MAX_FILES writes the family must hold exactly MAX_FILES files, oldest dropped.
        for _ in 0..MAX_FILES {
            size = MAX_FILE_BYTES;
            write_line(&mut file, &mut size, dir.path(), &line).expect("write");
        }
        let mut names: Vec<String> = std::fs::read_dir(dir.path())
            .expect("read dir")
            .filter_map(|entry| Some(entry.ok()?.file_name().to_string_lossy().into_owned()))
            .collect();
        names.sort();
        assert_eq!(names.len(), MAX_FILES);
        assert!(names.contains(&ACTIVE_LOG.to_owned()));
        assert!(names.contains(&"oxide.4.log".to_owned()));
        assert!(!names.contains(&"oxide.5.log".to_owned()));
        // The active file is the newest: it holds the last line, the others the earlier ones.
        assert_eq!(read_file(&dir.path().join(ACTIVE_LOG)), line);
    }

    #[test]
    fn levels_filter_by_threshold() {
        assert_eq!(setting_from_value(None), Some(Level::Info));
        assert_eq!(setting_from_value(Some("")), Some(Level::Info));
        assert_eq!(setting_from_value(Some("off")), None);
        assert_eq!(setting_from_value(Some(" OFF ")), None);
        assert_eq!(setting_from_value(Some("debug")), Some(Level::Debug));
        assert_eq!(setting_from_value(Some("ERROR")), Some(Level::Error));
        assert_eq!(setting_from_value(Some("nonsense")), Some(Level::Info));
        // Error is the most severe: it passes every threshold, Debug only the lowest.
        assert!(Level::Error <= Level::Error);
        assert!(Level::Error <= Level::Debug);
        assert!(Level::Debug > Level::Info);
    }

    #[test]
    fn dropped_records_are_counted_and_reported() {
        let harness = Harness::with_capacity(1);
        harness.send(entry(Level::Info, "test", "first"));
        harness.dropped.fetch_add(3, Ordering::Relaxed);
        harness.send(entry(Level::Info, "test", "second"));
        harness.flush_and_wait();
        let text = read_all(harness.dir.path());
        assert!(text.contains("first"), "{text}");
        assert!(text.contains("second"), "{text}");
        assert!(
            text.contains("3 log records were dropped because the channel was full"),
            "{text}"
        );
        assert_eq!(harness.dropped.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn fatal_line_names_thread_location_and_message() {
        let line = fatal_line("2026-01-02T03:04:05Z", "worker", "src/main.rs:42", "boom");
        assert_eq!(
            line,
            "2026-01-02T03:04:05Z FATAL worker at src/main.rs:42: boom\n"
        );
    }

    #[test]
    fn payload_message_extracts_strings_and_rejects_the_rest() {
        assert_eq!(payload_message(&"boom"), "boom");
        assert_eq!(payload_message(&String::from("boom")), "boom");
        assert_eq!(payload_message(&42u8), "non-string panic payload");
    }

    #[test]
    fn shutdown_flushes_what_is_queued() {
        let mut harness = Harness::new();
        harness.send(entry(Level::Info, "test", "last words"));
        harness.shutdown_and_wait();
        let text = read_file(&harness.path());
        assert!(text.contains("INFO"), "{text}");
        assert!(text.contains("test: last words"), "{text}");
    }

    #[test]
    fn flush_is_a_barrier_and_error_records_flush_too() {
        let harness = Harness::new();
        harness.send(entry(Level::Error, "test", "failed"));
        harness.flush_and_wait();
        let text = read_file(&harness.path());
        assert!(text.contains("ERROR test: failed"), "{text}");
    }

    #[test]
    fn a_flush_answers_only_once_every_record_queued_before_it_is_on_disk() {
        let harness = Harness::new();
        for index in 0..8 {
            harness.send(entry(Level::Info, "test", &format!("queued {index}")));
        }
        harness.flush_and_wait();
        let text = read_file(&harness.path());
        for index in 0..8 {
            assert!(
                text.contains(&format!("queued {index}")),
                "record {index} is missing after the flush answered: {text}"
            );
        }
    }
}
