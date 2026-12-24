//! How much memory Oxide and everything running in it uses, split by Terminal (ADR-0034).

use oxide_platform::ProcessRow;
use std::collections::{HashMap, HashSet};

/// The resident memory of Oxide and of everything under it, in bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryUsage {
    /// Oxide itself and everything under it that is in no Terminal, such as language servers.
    pub oxide: u64,
    /// Each running Terminal with the total of its processes, largest first.
    pub terminals: Vec<TerminalMemory>,
}

/// What the processes of one Terminal use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalMemory {
    pub terminal_id: u32,
    pub bytes: u64,
}

impl MemoryUsage {
    pub fn total(&self) -> u64 {
        self.terminals.iter().fold(self.oxide, |total, terminal| {
            total.saturating_add(terminal.bytes)
        })
    }
}

/// Whose a process is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Owner {
    Terminal(u32),
    /// Under Oxide, in no Terminal.
    Oxide,
}

/// The owner of `row`, or `None` for a process outside Oxide: it belongs to a Terminal when it
/// descends from the Terminal's shell or sits in the shell's session (Unix). `rows` is the table by
/// pid and `terminal_of` the Terminals by shell pid.
pub(crate) fn owner(
    row: &ProcessRow,
    rows: &HashMap<u32, &ProcessRow>,
    own: u32,
    terminal_of: &HashMap<u32, u32>,
) -> Option<Owner> {
    let mut current = Some(row);
    // A pid reused while the table was read could make its parents loop.
    let mut seen = HashSet::new();
    while let Some(process) = current.filter(|process| seen.insert(process.pid)) {
        let terminal = terminal_of.get(&process.pid).or_else(|| {
            process
                .session
                .and_then(|session| terminal_of.get(&session))
        });
        if let Some(&terminal) = terminal {
            return Some(Owner::Terminal(terminal));
        }
        if process.pid == own {
            return Some(Owner::Oxide);
        }
        current = rows.get(&process.parent).copied();
    }
    None
}

/// Splits `table` into Oxide (the process `own`) and the Terminals of `shells`, given as
/// (Terminal id, shell pid). A process belongs to a Terminal when it descends from the Terminal's
/// shell or sits in the shell's session (Unix); anything else under Oxide is Oxide itself, and the
/// rest of the table counts for nothing.
pub(crate) fn attribute(table: &[ProcessRow], own: u32, shells: &[(u32, u32)]) -> MemoryUsage {
    let rows: HashMap<u32, &ProcessRow> = table.iter().map(|row| (row.pid, row)).collect();
    let mut terminal_of: HashMap<u32, u32> = HashMap::new();
    let mut bytes: HashMap<u32, u64> = HashMap::new();
    for &(id, pid) in shells {
        // Shell pid 0 is no shell: it would claim every process of session 0.
        if pid == 0 {
            continue;
        }
        terminal_of.insert(pid, id);
        bytes.insert(id, 0);
    }
    let mut oxide = 0_u64;

    for row in table {
        match owner(row, &rows, own, &terminal_of) {
            Some(Owner::Terminal(terminal)) => {
                let sum = bytes.entry(terminal).or_default();
                *sum = sum.saturating_add(row.memory);
            }
            Some(Owner::Oxide) => oxide = oxide.saturating_add(row.memory),
            None => {}
        }
    }

    let mut terminals: Vec<TerminalMemory> = bytes
        .into_iter()
        .map(|(terminal_id, bytes)| TerminalMemory { terminal_id, bytes })
        .collect();
    terminals.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then(a.terminal_id.cmp(&b.terminal_id))
    });
    MemoryUsage { oxide, terminals }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OXIDE: u32 = 100;

    fn process(pid: u32, parent: u32, session: u32, memory: u64) -> ProcessRow {
        ProcessRow {
            pid,
            parent,
            session: Some(session),
            group: Some(pid),
            name: format!("p{pid}"),
            memory,
        }
    }

    /// Oxide, two Terminals (their shells lead their own sessions) and someone else's process.
    fn table(extra: &[ProcessRow]) -> Vec<ProcessRow> {
        let mut table = vec![
            process(1, 0, 1, 1_000_000),
            process(OXIDE, 1, 90, 100),
            process(200, OXIDE, 200, 10),
            process(300, OXIDE, 300, 20),
            process(900, 1, 900, 5_000_000),
        ];
        table.extend_from_slice(extra);
        table
    }

    fn usage(extra: &[ProcessRow]) -> MemoryUsage {
        attribute(&table(extra), OXIDE, &[(1, 200), (2, 300)])
    }

    fn of(usage: &MemoryUsage, terminal_id: u32) -> u64 {
        usage
            .terminals
            .iter()
            .find(|terminal| terminal.terminal_id == terminal_id)
            .map_or(0, |terminal| terminal.bytes)
    }

    #[test]
    fn a_shell_and_its_descendants_are_one_terminal_and_the_largest_comes_first() {
        let usage = usage(&[process(201, 200, 200, 7), process(202, 201, 200, 3)]);

        assert_eq!(
            usage.terminals,
            vec![
                TerminalMemory {
                    terminal_id: 1,
                    bytes: 20
                },
                TerminalMemory {
                    terminal_id: 2,
                    bytes: 20
                },
            ]
        );
        assert_eq!(usage.oxide, 100);
        assert_eq!(usage.total(), 140);
    }

    #[test]
    fn a_background_job_and_a_reparented_process_stay_with_their_terminal() {
        let usage = usage(&[
            // A background job: its own group, same session.
            process(301, 300, 300, 40),
            // Its parent ended, so init adopted it; it is still in the session.
            process(302, 1, 300, 50),
            // And its child, which started a session of its own.
            process(303, 302, 303, 60),
        ]);

        assert_eq!(of(&usage, 2), 170);
        assert_eq!(usage.terminals[0].terminal_id, 2);
    }

    #[test]
    fn a_descendant_in_a_session_of_its_own_stays_with_its_terminal() {
        let usage = usage(&[process(201, 200, 201, 8)]);

        assert_eq!(of(&usage, 1), 18);
    }

    #[test]
    fn a_daemon_that_left_the_session_and_the_tree_counts_for_nothing() {
        let usage = usage(&[process(400, 1, 400, 1_000)]);

        assert_eq!(usage.total(), 130);
    }

    #[test]
    fn language_servers_and_tools_under_oxide_are_oxide_itself() {
        let usage = usage(&[process(150, OXIDE, 90, 400), process(151, 150, 151, 500)]);

        assert_eq!(usage.oxide, 1_000);
        assert_eq!(usage.total(), 1_030);
    }

    #[test]
    fn without_sessions_descent_alone_attributes() {
        let mut rows = table(&[process(201, 200, 200, 7), process(302, 1, 300, 50)]);
        for row in &mut rows {
            row.session = None;
        }

        let usage = attribute(&rows, OXIDE, &[(1, 200), (2, 300)]);

        assert_eq!(of(&usage, 1), 17);
        assert_eq!(of(&usage, 2), 20);
    }

    #[test]
    fn parents_that_loop_are_followed_once() {
        let usage = usage(&[process(500, 501, 500, 9), process(501, 500, 500, 9)]);

        assert_eq!(usage.total(), 130);
    }

    #[test]
    fn shell_pid_zero_never_claims_session_zero_processes() {
        let rows = table(&[process(700, 1, 0, 999_999)]);
        let usage = attribute(&rows, OXIDE, &[(1, 200), (2, 300), (3, 0)]);

        assert_eq!(of(&usage, 3), 0);
        assert_eq!(usage.terminals.len(), 2);
        assert_eq!(usage.oxide, 100);
        assert_eq!(usage.total(), 130);
    }
}
