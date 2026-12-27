//! What listens on the machine and what runs in Oxide's Terminals (ADR-0034).

use crate::memory::{Owner, Ownership, owner};
use oxide_platform::{ListeningPort, ProcessRow};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// A running program and the TCP ports it listens on, lowest first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalProgram {
    pub pid: u32,
    pub name: String,
    pub ports: Vec<u16>,
    /// Whether it is a Terminal's shell, listed because it listens itself; never stopped.
    pub shell: bool,
}

/// The programs running in one Terminal besides its shell.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TerminalPrograms {
    pub terminal_id: u32,
    pub programs: Vec<LocalProgram>,
}

/// The two sections of the Footer's Local servers list.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LocalServers {
    /// Each Terminal that runs something, by Terminal id.
    pub terminals: Vec<TerminalPrograms>,
    /// The programs started outside Oxide that listen on a port, by port.
    pub others: Vec<LocalProgram>,
}

/// The address a local server's port is reached at.
pub fn local_server_url(port: u16) -> String {
    format!("http://localhost:{port}")
}

/// The process `pid` when it is a program of the Terminal whose shell is `shell_pid`: it belongs
/// to the Terminal, as for Memory, and is not the shell. `own` is Oxide's process.
pub(crate) fn program_of(
    table: &[ProcessRow],
    pid: u32,
    own: u32,
    shell_pid: u32,
) -> Option<&ProcessRow> {
    let rows: HashMap<u32, &ProcessRow> = table.iter().map(|row| (row.pid, row)).collect();
    // The one Terminal asked about; its id is only a marker here.
    let terminal_of = HashMap::from([(shell_pid, 0)]);
    let row = rows.get(&pid).copied()?;
    let in_terminal = owner(row, &rows, own, &terminal_of) == Some(Owner::Terminal(0));
    (pid != shell_pid && in_terminal).then_some(row)
}

/// Splits the processes of `table` and the ports they listen on into the Terminals of `shells`,
/// given as (Terminal id, shell pid), and everything outside Oxide (the process `own`). A process
/// belongs to a Terminal as for Memory; the rest of Oxide's own tree is in neither section.
pub(crate) fn collect(ports: &[ListeningPort], ownership: &Ownership) -> LocalServers {
    let table = ownership.table;
    let terminal_of = &ownership.terminal_of;
    let mut listening: HashMap<u32, BTreeSet<u16>> = HashMap::new();
    for port in ports {
        listening.entry(port.pid).or_default().insert(port.port);
    }

    let mut terminals: BTreeMap<u32, Vec<LocalProgram>> = BTreeMap::new();
    let mut others = Vec::new();
    for row in table {
        let ports: Vec<u16> = listening
            .get(&row.pid)
            .into_iter()
            .flatten()
            .copied()
            .collect();
        let program = LocalProgram {
            pid: row.pid,
            name: row.name.clone(),
            ports,
            shell: terminal_of.contains_key(&row.pid),
        };
        match ownership.get(row.pid) {
            // The shell is the Terminal, not a program in it, unless it listens itself.
            Some(Owner::Terminal(id)) if !program.shell || !program.ports.is_empty() => {
                terminals.entry(id).or_default().push(program);
            }
            None if !program.ports.is_empty() => others.push(program),
            _ => {}
        }
    }

    // By port, and the workers of one server, which share its port, are one entry.
    others.sort_by(|a, b| a.ports.cmp(&b.ports).then(a.pid.cmp(&b.pid)));
    let mut listed = HashSet::new();
    others.retain_mut(|program| {
        program
            .ports
            .retain(|&port| listed.insert((program.name.clone(), port)));
        !program.ports.is_empty()
    });

    LocalServers {
        terminals: terminals
            .into_iter()
            .map(|(terminal_id, mut programs)| {
                programs.sort_by_key(|program| program.pid);
                TerminalPrograms {
                    terminal_id,
                    programs,
                }
            })
            .collect(),
        others,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OXIDE: u32 = 100;
    /// Terminal 1's shell is 200, Terminal 2's is 300, each leading its own session.
    const SHELLS: [(u32, u32); 2] = [(1, 200), (2, 300)];

    fn process(pid: u32, parent: u32, session: u32, name: &str) -> ProcessRow {
        ProcessRow {
            pid,
            parent,
            session: Some(session),
            group: Some(pid),
            name: name.to_string(),
            memory: 1,
        }
    }

    /// Oxide and the two shells, then `others`.
    fn table(others: &[ProcessRow]) -> Vec<ProcessRow> {
        let mut rows = vec![
            process(OXIDE, 1, 90, "oxide"),
            process(200, OXIDE, 200, "zsh"),
            process(300, OXIDE, 300, "zsh"),
        ];
        rows.extend_from_slice(others);
        rows
    }

    fn servers(others: &[ProcessRow], ports: &[(u32, u16)]) -> LocalServers {
        let rows = table(others);
        let ports: Vec<ListeningPort> = ports
            .iter()
            .map(|&(pid, port)| ListeningPort { pid, port })
            .collect();
        let ownership = Ownership::new(&rows, OXIDE, &SHELLS);
        collect(&ports, &ownership)
    }

    fn program(pid: u32, name: &str, ports: &[u16]) -> LocalProgram {
        LocalProgram {
            pid,
            name: name.to_string(),
            ports: ports.to_vec(),
            shell: false,
        }
    }

    #[test]
    fn programs_are_grouped_by_terminal_with_the_ports_they_listen_on() {
        let found = servers(
            &[
                process(301, 300, 300, "node"),
                process(201, 200, 200, "python3"),
            ],
            &[(301, 5173), (201, 8123), (301, 3000)],
        );

        assert_eq!(
            found.terminals,
            vec![
                TerminalPrograms {
                    terminal_id: 1,
                    programs: vec![program(201, "python3", &[8123])],
                },
                TerminalPrograms {
                    terminal_id: 2,
                    programs: vec![program(301, "node", &[3000, 5173])],
                },
            ]
        );
        assert!(found.others.is_empty());
    }

    #[test]
    fn a_background_job_and_a_program_without_a_port_are_listed_and_not_counted() {
        let found = servers(
            &[
                // A background job: its own group, adopted by init, still in the session.
                process(210, 1, 200, "sleep"),
                process(211, 200, 200, "cargo"),
            ],
            &[],
        );

        assert_eq!(
            found.terminals,
            vec![TerminalPrograms {
                terminal_id: 1,
                programs: vec![program(210, "sleep", &[]), program(211, "cargo", &[])],
            }]
        );
    }

    #[test]
    fn a_shell_is_listed_only_while_it_listens_itself() {
        // `exec python3 -m http.server` leaves the server in the shell's process.
        let found = servers(&[], &[(200, 8000)]);

        assert_eq!(
            found.terminals,
            vec![TerminalPrograms {
                terminal_id: 1,
                programs: vec![LocalProgram {
                    shell: true,
                    ..program(200, "zsh", &[8000])
                }],
            }]
        );
    }

    #[test]
    fn a_server_started_outside_oxide_is_listed_under_other_only() {
        let found = servers(
            &[
                process(400, 1, 400, "postgres"),
                process(401, 1, 401, "Code"),
                process(500, 1, 500, "docker"),
            ],
            &[(500, 8080), (400, 5432)],
        );

        assert!(found.terminals.is_empty());
        // Ordered by port; what listens on none is not told apart from the rest of the system.
        assert_eq!(
            found.others,
            vec![
                program(400, "postgres", &[5432]),
                program(500, "docker", &[8080])
            ]
        );
    }

    #[test]
    fn oxides_own_processes_outside_any_terminal_are_in_neither_section() {
        let found = servers(
            &[process(150, OXIDE, 90, "rust-analyzer")],
            &[(150, 9257), (OXIDE, 9000)],
        );

        assert_eq!(found, LocalServers::default());
    }

    #[test]
    fn workers_that_share_a_port_are_one_entry() {
        // Forked workers of one server, and a server of the same port number on another address.
        let found = servers(
            &[
                process(201, 200, 200, "gunicorn"),
                process(400, 1, 400, "nginx"),
                process(401, 400, 400, "nginx"),
            ],
            &[(201, 8080), (400, 8080), (401, 8080), (401, 8081)],
        );

        assert_eq!(
            found.others,
            vec![
                program(400, "nginx", &[8080]),
                program(401, "nginx", &[8081])
            ]
        );
    }

    #[test]
    fn memory_and_local_servers_share_ownership() {
        let rows = table(&[
            process(201, 200, 200, "python3"),
            process(400, 1, 400, "postgres"),
            process(500, 501, 500, "cycle-a"),
            process(501, 500, 501, "cycle-b"),
        ]);
        let ports = vec![
            ListeningPort {
                pid: 201,
                port: 8123,
            },
            ListeningPort {
                pid: 400,
                port: 5432,
            },
        ];
        let ownership = Ownership::new(&rows, OXIDE, &SHELLS);
        let memory = crate::memory::attribute(&ownership);
        let found = collect(&ports, &ownership);

        assert_eq!(memory.oxide, 1);
        assert_eq!(
            memory.terminals,
            vec![
                crate::memory::TerminalMemory {
                    terminal_id: 1,
                    bytes: 2,
                },
                crate::memory::TerminalMemory {
                    terminal_id: 2,
                    bytes: 1,
                },
            ]
        );
        assert_eq!(
            found.terminals,
            vec![TerminalPrograms {
                terminal_id: 1,
                programs: vec![program(201, "python3", &[8123])],
            }]
        );
        assert_eq!(found.others, vec![program(400, "postgres", &[5432])]);
    }

    #[test]
    fn a_port_whose_process_is_not_in_the_table_is_left_out() {
        assert_eq!(servers(&[], &[(999, 1234)]), LocalServers::default());
    }
}
