//! The runtime file of live process-group ids (`~/.oxide/processes.json`), so a crashed Oxide's
//! orphans can be killed on the next launch. The same code runs on every OS; what differs (how a
//! leader is recognised, Job Objects) is in `process`.

use crate::ProcessIdentity;
use crate::diag;
use crate::process::{
    attach_running_to_job, leader_runs, process_alive, process_identity, release_job,
    terminate_group,
};
use crate::sync::LockExt as _;
use serde::{Deserialize, Serialize};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// How long a process group gets between SIGTERM and SIGKILL.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(2);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Entry {
    pgid: i32,
    /// The executable the group leader was started from, as given to the spawn call.
    executable: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<ProcessIdentity>,
    /// The Oxide process that started the group. A record whose owner still runs belongs to a
    /// live Oxide (another copy on the same folder) and is never stale. `0` for files written
    /// before owners were recorded, which therefore count as left by a dead run.
    #[serde(default)]
    owner: u32,
}

impl Entry {
    /// Whether the Oxide that recorded this group is another process that still runs.
    fn owned_by_other_live_process(&self) -> bool {
        self.owner != std::process::id() && i32::try_from(self.owner).is_ok_and(process_alive)
    }
}

/// The runtime file of live process-group ids.
///
/// Opening it loads what a previous run left behind as *stale*, except the groups of another Oxide
/// that is still running: those are neither reaped nor dropped from the file; [`reap_stale`](Self::reap_stale)
/// kills the stale groups whose leader still runs the expected executable. Writes are
/// best-effort: failing to record a group must never stop a shell from starting.
pub struct ProcessRegistry {
    path: PathBuf,
    state: Mutex<RegistryState>,
}

#[derive(Default)]
struct RegistryState {
    live: Vec<Entry>,
    stale: Vec<Entry>,
    /// The stale entries this run has dealt with: no longer written to the file.
    reaped: Vec<Entry>,
}

impl ProcessRegistry {
    pub fn open(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let stale = read_entries(&path)
            .into_iter()
            .filter(|e| !e.owned_by_other_live_process())
            .collect();
        Self {
            path,
            state: Mutex::new(RegistryState {
                live: Vec::new(),
                stale,
                reaped: Vec::new(),
            }),
        }
    }

    /// Records a live group. `pgid` is the leader's pid.
    pub fn register(&self, pgid: i32, executable: &str) {
        // Windows contains the group in a Job Object; elsewhere both calls do nothing.
        diag::best_effort("attach_running_to_job", attach_running_to_job(pgid as u32));
        let identity = process_identity(pgid);
        let mut state = self.state.lock_recover();
        state.live.retain(|e| e.pgid != pgid);
        state.live.push(Entry {
            pgid,
            executable: executable.to_string(),
            identity,
            owner: std::process::id(),
        });
        self.persist(&state);
    }

    pub fn unregister(&self, pgid: i32) {
        let mut state = self.state.lock_recover();
        state.live.retain(|e| e.pgid != pgid);
        self.persist(&state);
        release_job(pgid);
    }

    /// Kills every group left by a previous run whose leader is still alive and still runs the
    /// recorded executable; a pid the OS has since reused for something else is left alone.
    /// Returns the killed group ids and forgets all stale entries.
    pub fn reap_stale(&self) -> Vec<i32> {
        let mut state = self.state.lock_recover();
        let stale = std::mem::take(&mut state.stale);
        let mut killed = Vec::new();
        for entry in &stale {
            if leader_runs(entry.pgid, &entry.executable, entry.identity.as_ref()) {
                terminate_group(entry.pgid, SHUTDOWN_GRACE, || {});
                killed.push(entry.pgid);
            }
        }
        state.reaped.extend(stale);
        self.persist(&state);
        killed
    }

    fn persist(&self, state: &RegistryState) {
        // The file is shared by every Oxide on this folder, and each process only owns its own
        // records: keep the others', those of a run that died meanwhile included, so the next
        // launch can still reap them. Only what this run reaped is dropped.
        let own = std::process::id();
        let mut entries: Vec<Entry> = read_entries(&self.path)
            .into_iter()
            .filter(|e| e.owner != own && !state.reaped.contains(e))
            .collect();
        entries.extend(state.live.iter().cloned());
        let Ok(json) = serde_json::to_vec(&entries) else {
            return;
        };
        // One temporary file per process, so two Oxides writing at once never mix their bytes.
        let tmp = self.path.with_extension(format!("json.{own}.tmp"));
        if write_private(&tmp, &json).is_ok() {
            diag::best_effort("rename", std::fs::rename(&tmp, &self.path));
        }
    }
}

fn read_entries(path: &Path) -> Vec<Entry> {
    std::fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Writes `bytes` to `path`; a new file is private to the user, like the rest of Oxide's home.
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    crate::fs::create_private_file(path)?.write_all(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reap_stale_forgets_entries_and_unregistered_groups_are_not_stale() {
        let dir = tempfile::tempdir().expect("temp dir");
        let path = dir.path().join("processes.json");
        let registry = ProcessRegistry::open(&path);
        registry.register(4_000_001, "sleep");
        registry.register(4_000_002, "sleep");
        registry.unregister(4_000_001);

        let next = ProcessRegistry::open(&path);
        assert_eq!(next.state.lock_recover().stale.len(), 1);
        next.reap_stale();
        assert!(
            ProcessRegistry::open(&path)
                .state
                .lock_recover()
                .stale
                .is_empty()
        );
    }
}
