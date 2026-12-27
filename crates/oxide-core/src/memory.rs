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

/// The process ownership for one footer reading. Each pid is resolved once, and chains that meet
/// a pid already on the current chain have no owner.
pub(crate) struct Ownership<'a> {
    pub(crate) table: &'a [ProcessRow],
    rows: HashMap<u32, &'a ProcessRow>,
    own: u32,
    pub(crate) terminal_of: HashMap<u32, u32>,
    resolved: HashMap<u32, Option<Owner>>,
    visited: Vec<u32>,
}

impl<'a> Ownership<'a> {
    pub(crate) fn new(table: &'a [ProcessRow], own: u32, shells: &[(u32, u32)]) -> Self {
        let rows = table.iter().map(|row| (row.pid, row)).collect();
        let terminal_of = shells
            .iter()
            .filter_map(|&(id, pid)| (pid != 0).then_some((pid, id)))
            .collect();
        let mut ownership = Self {
            table,
            rows,
            own,
            terminal_of,
            resolved: HashMap::new(),
            visited: Vec::new(),
        };
        for row in table {
            let pid = row.pid;
            if ownership.resolved.contains_key(&pid) {
                continue;
            }
            ownership.visited.clear();
            let mut current = pid;
            let owner = loop {
                if let Some(owner) = ownership.resolved.get(&current) {
                    break *owner;
                }
                if ownership.visited.contains(&current) {
                    break None;
                }
                let Some(row) = ownership.rows.get(&current).copied() else {
                    break None;
                };
                ownership.visited.push(current);
                let terminal = ownership.terminal_of.get(&current).copied().or_else(|| {
                    row.session
                        .and_then(|session| ownership.terminal_of.get(&session).copied())
                });
                if let Some(terminal) = terminal {
                    break Some(Owner::Terminal(terminal));
                }
                if current == ownership.own {
                    break Some(Owner::Oxide);
                }
                current = row.parent;
            };
            for &pid in &ownership.visited {
                ownership.resolved.insert(pid, owner);
            }
        }
        ownership
    }

    pub(crate) fn get(&self, pid: u32) -> Option<Owner> {
        self.resolved.get(&pid).copied().flatten()
    }
}

/// Splits one footer reading into Oxide and the Terminals of `shells`. A process belongs to a
/// Terminal when it descends from the Terminal's shell or sits in the shell's session (Unix);
/// anything else under Oxide is Oxide itself, and the rest of the table counts for nothing.
pub(crate) fn attribute(ownership: &Ownership) -> MemoryUsage {
    let mut bytes: HashMap<u32, u64> = ownership.terminal_of.values().map(|&id| (id, 0)).collect();
    let mut oxide = 0_u64;

    for row in ownership.table {
        match ownership.get(row.pid) {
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
        let rows = table(extra);
        let ownership = Ownership::new(&rows, OXIDE, &[(1, 200), (2, 300)]);
        attribute(&ownership)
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

        let ownership = Ownership::new(&rows, OXIDE, &[(1, 200), (2, 300)]);
        let usage = attribute(&ownership);

        assert_eq!(of(&usage, 1), 17);
        assert_eq!(of(&usage, 2), 20);
    }

    #[test]
    fn parents_that_loop_are_followed_once() {
        let usage = usage(&[process(500, 501, 500, 9), process(501, 500, 500, 9)]);

        assert_eq!(usage.total(), 130);
    }

    #[test]
    fn pid_reuse_cycles_and_their_descendants_have_no_owner() {
        let rows = table(&[
            process(500, 501, 500, 9),
            process(501, 500, 500, 9),
            process(502, 500, 502, 7),
            process(201, 200, 200, 7),
        ]);
        let ownership = Ownership::new(&rows, OXIDE, &[(1, 200), (2, 300)]);
        let usage = attribute(&ownership);

        assert_eq!(of(&usage, 1), 17);
        assert_eq!(of(&usage, 2), 20);
        assert_eq!(usage.oxide, 100);
        assert_eq!(usage.total(), 137);
    }

    #[test]
    fn shell_pid_zero_never_claims_session_zero_processes() {
        let rows = table(&[process(700, 1, 0, 999_999)]);
        let ownership = Ownership::new(&rows, OXIDE, &[(1, 200), (2, 300), (3, 0)]);
        let usage = attribute(&ownership);

        assert_eq!(of(&usage, 3), 0);
        assert_eq!(usage.terminals.len(), 2);
        assert_eq!(usage.oxide, 100);
        assert_eq!(usage.total(), 130);
    }
}
