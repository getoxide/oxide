//! What a Terminal's sidebar row says about the work in it (ADR-0029). An agent CLI tells Oxide
//! through OSC 7501, the Program Status Protocol; any other command is read from its exit status.
//! Nothing is inferred from what is on screen.

use std::collections::BTreeMap;

/// The state a Terminal's row shows. No status means there is nothing to tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalStatus {
    Working,
    /// The program waits for an answer: an approval, a question, a sign-in.
    NeedsInput,
    Done,
    Failed,
}

impl TerminalStatus {
    /// Whether it only has to be seen once: looking at the Terminal removes it.
    pub fn is_alert(self) -> bool {
        self != Self::Working
    }

    /// What a command that ended with `exit_code` leaves behind. 130 is the user's own Ctrl+C.
    pub fn of_exit(exit_code: i32) -> Option<Self> {
        match exit_code {
            0 => Some(Self::Done),
            130 => None,
            _ => Some(Self::Failed),
        }
    }

    /// The one a folded group shows for all its Terminals: what most wants the user first.
    pub fn most_urgent(statuses: impl IntoIterator<Item = Self>) -> Option<Self> {
        statuses.into_iter().max_by_key(|status| match status {
            Self::Done => 0,
            Self::Working => 1,
            Self::NeedsInput => 2,
            Self::Failed => 3,
        })
    }
}

/// The answer to the `7501;?` query: agent CLIs report only after a positive one.
pub(super) const QUERY_REPLY: &[u8] =
    b"\x1b]7501;?:states=idle,working,done,blocked,error:kinds=permission,question,auth\x1b\\";

/// Ordered by which wins when a program keeps several records.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum State {
    Idle,
    Done,
    Error,
    Working,
    Blocked,
}

/// One `state=<state>[:key=value]*` report.
#[derive(Debug)]
pub(super) struct Report {
    /// `None` for `clear`, which withdraws a record.
    state: Option<State>,
    id: String,
}

impl Report {
    /// Reads the part after `7501;`; anything malformed is ignored.
    pub(super) fn parse(body: &[u8]) -> Option<Self> {
        let body = std::str::from_utf8(body).ok()?;
        let field = |name: &str| body.split(':').find_map(|f| f.strip_prefix(name));
        let state = match field("state=")? {
            "idle" => Some(State::Idle),
            "working" => Some(State::Working),
            "blocked" => Some(State::Blocked),
            "done" => Some(State::Done),
            "error" => Some(State::Error),
            "clear" => None,
            _ => return None,
        };
        let id = field("id=").unwrap_or_default().chars().take(128).collect();
        Some(Self { state, id })
    }
}

/// The most records kept: the program's output is untrusted.
const MAX_RECORDS: usize = 64;

/// The reports of the command now running.
#[derive(Default)]
pub(super) struct Reports {
    /// By `id`, the empty one being the program itself.
    records: BTreeMap<String, State>,
    heard: bool,
    /// A `working` was reported and the turn has not ended.
    turn_open: bool,
    status: Option<TerminalStatus>,
}

impl Reports {
    /// Whether the program reports at all: then its reports, not its running, say what it does.
    pub(super) fn heard(&self) -> bool {
        self.heard
    }

    /// Whether a turn is under way: `working` was reported and nothing ended it yet.
    pub(super) fn turn_open(&self) -> bool {
        self.turn_open
    }

    pub(super) fn status(&self) -> Option<TerminalStatus> {
        self.status
    }

    pub(super) fn apply(&mut self, report: Report) {
        self.heard = true;
        match report.state {
            Some(state) => {
                if self.records.len() < MAX_RECORDS || self.records.contains_key(&report.id) {
                    self.records.insert(report.id, state);
                }
            }
            None if report.id.is_empty() => self.records.clear(),
            None => {
                self.records.remove(&report.id);
            }
        }
        let state = self.records.values().max().copied();
        self.status = match state {
            Some(State::Working) => Some(TerminalStatus::Working),
            Some(State::Blocked) => Some(TerminalStatus::NeedsInput),
            Some(State::Done) => Some(TerminalStatus::Done),
            Some(State::Error) => Some(TerminalStatus::Failed),
            // Some programs end a turn with `idle` alone; idle with no turn behind it says nothing.
            Some(State::Idle) | None if self.turn_open => Some(TerminalStatus::Done),
            Some(State::Idle) | None => self
                .status
                .filter(|s| matches!(s, TerminalStatus::Done | TerminalStatus::Failed)),
        };
        match state {
            Some(State::Working) => self.turn_open = true,
            Some(State::Blocked) => {}
            _ => self.turn_open = false,
        }
    }
}
