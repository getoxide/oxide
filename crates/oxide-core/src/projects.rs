//! Projects: the folders Oxide knows, how they are found, created and trusted, and their
//! persisted records.

use crate::files::relative_forward_slash_path;
use crate::{Core, Error, LockExt as _, Result, db, diag, discovery, github, place, project_setup};
use rusqlite::Connection;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Explicit workspace trust state for a Project (ADR-0016).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum ProjectTrustState {
    Undecided,
    Restricted,
    Trusted,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProjectSummary {
    pub id: u32,
    pub name: String,
    pub path: String,
    /// Left out of the New Terminal picker and groups no Terminal; stays hidden across rescans.
    pub hidden: bool,
    /// The folder no longer exists; the record and its data are kept.
    pub missing: bool,
    /// When one of its Terminals was last opened or selected (an ISO 8601 UTC time, which sorts
    /// as text); `None` while never used.
    pub last_used: Option<String>,
}

/// The columns [`parse_project_row`] reads, in order.
const PROJECT_COLUMNS: &str = "id, name, path, hidden, last_used_at";

type ProjectRow = (u32, String, String, bool, Option<String>);

fn parse_project_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRow> {
    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
}

fn build_project_summary((id, name, path, hidden, last_used): ProjectRow) -> ProjectSummary {
    ProjectSummary {
        id,
        name,
        missing: !Path::new(&path).exists(),
        path,
        hidden,
        last_used,
    }
}

impl Core {
    /// Shows the Project's folder in Finder.
    pub fn reveal_in_finder(&self, project_id: u32) -> Result<()> {
        let path = self.checkout_path(project_id)?;
        self.system()
            .reveal_in_finder(dunce::simplified(Path::new(&path)));
        Ok(())
    }

    /// Default folders scanned for Git repositories (the user's home folder).
    pub fn default_project_scan_roots(&self) -> Vec<String> {
        discovery::default_roots(&self.user_home)
            .into_iter()
            .map(|p| dunce::simplified(&p).to_string_lossy().into_owned())
            .collect()
    }

    /// Folders scanned by [`Core::rescan_projects`]. Defaults to the user's home folder when
    /// no custom roots have been saved.
    pub fn project_scan_roots(&self) -> Result<Vec<String>> {
        use rusqlite::OptionalExtension as _;
        let db = self.db.lock_recover();
        let stored: Option<String> = db
            .query_row(
                "SELECT value FROM app_state WHERE key = 'project_scan_roots'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = stored else {
            return Ok(self.default_project_scan_roots());
        };
        Ok(serde_json::from_str::<Vec<String>>(&raw)
            .unwrap_or_else(|_| self.default_project_scan_roots()))
    }

    /// Validates, deduplicates, and persists the folders scanned by [`Core::rescan_projects`].
    pub fn set_project_scan_roots(&self, roots: Vec<String>) -> Result<Vec<String>> {
        let mut normalized = Vec::with_capacity(roots.len());
        for root in roots {
            let trimmed = root.trim();
            if trimmed.is_empty() {
                continue;
            }
            let owned = trimmed.to_string();
            if !normalized.contains(&owned) {
                normalized.push(owned);
            }
        }
        let encoded = serde_json::to_string(&normalized).map_err(|error| Error::Io {
            path: self.home.clone(),
            source: std::io::Error::other(format!("encode project scan roots: {error}")),
        })?;
        let db = self.db.lock_recover();
        db.execute(
            "INSERT INTO app_state (key, value) VALUES ('project_scan_roots', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [encoded],
        )?;
        Ok(normalized)
    }

    /// Registers the Git repository a projectless Terminal is in as a Project (showing it again
    /// if it was hidden); the Terminal joins it at once. Fails for an unknown Terminal or one
    /// that is in a Project or in no repository.
    pub fn add_terminal_project(&self, terminal_id: u32) -> Result<ProjectSummary> {
        let place = self.terminal_place(terminal_id)?;
        let Some(repository) = place.repository else {
            return Err(Error::Terminal(format!(
                "terminal {terminal_id} is not in a Git repository outside the Projects"
            )));
        };
        self.add_project(&repository)
    }

    /// Reads the Projects that group Terminals again and works out every Terminal's place.
    fn refresh_places(&self) -> Result<()> {
        // Read under the database lock; the folders are resolved after it is released.
        let rows = known_project_rows(&self.db.lock_recover())?;
        *self.known_projects.lock_recover() = Arc::new(known_projects(rows));
        let sessions: Vec<_> = self.terminals.lock_recover().values().cloned().collect();
        for session in sessions {
            session.place.refresh();
        }
        Ok(())
    }

    /// Runs a command that changes the Project's files, serialized per checkout.
    pub fn checkout_path(&self, project_id: u32) -> Result<String> {
        let db = self.db.lock_recover();
        Ok(db.query_row(
            "SELECT path FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )?)
    }

    /// All Projects known to Oxide, hidden and missing ones included, most
    /// recently added first.
    pub fn list_projects(&self) -> Result<Vec<ProjectSummary>> {
        let rows: Vec<ProjectRow> = {
            let db = self.db.lock_recover();
            let mut stmt = db.prepare(&format!(
                "SELECT {PROJECT_COLUMNS} FROM projects ORDER BY id DESC"
            ))?;
            let rows = stmt.query_map([], parse_project_row)?;
            rows.collect::<std::result::Result<_, _>>()?
        };
        Ok(rows.into_iter().map(build_project_summary).collect())
    }

    /// Scans configured folders (defaulting to the user home) for Git repositories, records new
    /// ones as Projects (keyed by canonical path) and returns all Projects.
    /// Existing records, hidden or missing, are left untouched.
    pub fn rescan_projects(&self) -> Result<Vec<ProjectSummary>> {
        let roots: Vec<PathBuf> = self
            .project_scan_roots()?
            .into_iter()
            .map(|r| self.expand_home(r.trim()))
            .collect();
        let found = discovery::find_repositories(&roots);
        {
            let db = self.db.lock_recover();
            let tx = db::write_transaction(&db)?;
            for path in &found {
                let simplified = dunce::simplified(path);
                let name = simplified
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| simplified.to_string_lossy().into_owned());
                tx.execute(
                    "INSERT OR IGNORE INTO projects (name, path) VALUES (?1, ?2)",
                    (name, simplified.to_string_lossy()),
                )?;
            }
            tx.commit()?;
        }
        self.refresh_places()?;
        self.list_projects()
    }

    /// Registers a folder discovered automatically (e.g. from a Terminal's working directory)
    /// without unhiding it if the user previously hid it, then refreshes Terminal places.
    pub fn discover_project(&self, path: &str) -> Result<Vec<ProjectSummary>> {
        let expanded = self.expand_home(path.trim());
        let canonical = expanded.canonicalize().map_err(|source| Error::Io {
            path: expanded.clone(),
            source,
        })?;
        if !canonical.is_dir() {
            return Err(Error::InvalidPath(format!(
                "{} is not a folder",
                canonical.display()
            )));
        }
        let simplified = dunce::simplified(&canonical);
        let name = simplified
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| simplified.to_string_lossy().into_owned());
        {
            let db = self.db.lock_recover();
            db.execute(
                "INSERT OR IGNORE INTO projects (name, path) VALUES (?1, ?2)",
                (name, simplified.to_string_lossy()),
            )?;
        }
        self.refresh_places()?;
        self.list_projects()
    }

    /// Registers an existing folder as a Project (showing it again if it was hidden).
    /// Opening the same folder twice yields the same Project.
    pub fn add_project(&self, path: &str) -> Result<ProjectSummary> {
        let expanded = self.expand_home(path.trim());
        let canonical = expanded.canonicalize().map_err(|source| Error::Io {
            path: expanded.clone(),
            source,
        })?;
        if !canonical.is_dir() {
            return Err(Error::InvalidPath(format!(
                "{} is not a folder",
                canonical.display()
            )));
        }
        let simplified = dunce::simplified(&canonical);
        let name = simplified
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| simplified.to_string_lossy().into_owned());
        let path = simplified.to_string_lossy();
        let id = {
            let db = self.db.lock_recover();
            db.execute(
                "INSERT OR IGNORE INTO projects (name, path) VALUES (?1, ?2)",
                (&name, &path),
            )?;
            db.execute("UPDATE projects SET hidden = 0 WHERE path = ?1", [&path])?;
            db.query_row("SELECT id FROM projects WHERE path = ?1", [&path], |r| {
                r.get::<_, u32>(0)
            })?
        };
        self.refresh_places()?;
        self.project(id)
    }

    /// Creates `parent/name` with `git init` and registers it as a Project.
    /// Newly created empty folders start trusted.
    pub fn create_project(&self, parent: &str, name: &str) -> Result<ProjectSummary> {
        let dest = project_setup::create(&self.expand_home(parent.trim()), name)?;
        let project = self.add_created_project(&dest)?;
        self.set_project_trusted(project.id, true)?;
        Ok(project)
    }

    /// Clones a Git URL into `parent/<repository name>` and registers it as a Project.
    pub fn clone_project(&self, url: &str, parent: &str) -> Result<ProjectSummary> {
        let dest = project_setup::clone_url(&self.expand_home(parent.trim()), url)?;
        self.add_created_project(&dest)
    }

    /// Clones one of the user's GitHub repositories (`owner/name`) into `parent/name`
    /// through `gh` and registers it as a Project.
    pub fn clone_github_repository(
        &self,
        name_with_owner: &str,
        parent: &str,
    ) -> Result<ProjectSummary> {
        let dest =
            project_setup::github_clone_target(&self.expand_home(parent.trim()), name_with_owner)?;
        github::clone_repository(&self.gh, name_with_owner, &dest)?;
        self.add_created_project(&dest)
    }

    /// Registers a folder Oxide itself created or cloned: the user chose its content, so it
    /// counts as acted upon from the start.
    fn add_created_project(&self, dest: &Path) -> Result<ProjectSummary> {
        let project = self.add_project(&dest.to_string_lossy())?;
        self.mark_project_acted_upon(project.id)?;
        Ok(project)
    }

    /// Records that one of the Project's Terminals was opened or selected just now, which moves
    /// it to the top of the New Terminal picker. Fails for an unknown Project id.
    pub fn mark_project_used(&self, project_id: u32) -> Result<ProjectSummary> {
        let changed = {
            let db = self.db.lock_recover();
            db.execute(
                "UPDATE projects SET last_used_at = strftime('%Y-%m-%dT%H:%M:%fZ', 'now')
                 WHERE id = ?1",
                [project_id],
            )?
        };
        if changed == 0 {
            // Like every other lookup of an unknown Project id.
            return Err(rusqlite::Error::QueryReturnedNoRows.into());
        }
        self.project(project_id)
    }

    /// The Project the version that kept Terminals per Project last had selected, if it still
    /// exists; read once, when that version's saved session is converted. Only the Project of
    /// the stored pair is read; a value Oxide never wrote reads as none.
    pub fn previous_selection(&self) -> Result<Option<u32>> {
        use rusqlite::OptionalExtension as _;
        let db = self.db.lock_recover();
        let stored: Option<String> = db
            .query_row(
                "SELECT value FROM app_state WHERE key = 'selection'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        let Some((project_id, _)) =
            stored.and_then(|value| serde_json::from_str::<(u32, Option<u32>)>(&value).ok())
        else {
            return Ok(None);
        };
        let known: Option<u32> = db
            .query_row("SELECT id FROM projects WHERE id = ?1", [project_id], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(known)
    }

    /// Records that the user did something in the Project (a prompt, a terminal command, Pull or
    /// Push), which lets Oxide fetch its remote on its own from then on.
    pub fn mark_project_acted_upon(&self, project_id: u32) -> Result<()> {
        let db = self.db.lock_recover();
        db.execute(
            "UPDATE projects SET acted_upon = 1 WHERE id = ?1 AND acted_upon = 0",
            [project_id],
        )?;
        Ok(())
    }

    /// Whether the user has acted in the Project, so that automatic fetch is on.
    pub fn project_acted_upon(&self, project_id: u32) -> Result<bool> {
        let db = self.db.lock_recover();
        Ok(db.query_row(
            "SELECT acted_upon FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )?)
    }

    /// Explicit workspace trust state for language servers on this Project.
    pub fn project_trust_state(&self, project_id: u32) -> Result<ProjectTrustState> {
        let db = self.db.lock_recover();
        let trusted: Option<i64> = db.query_row(
            "SELECT trusted FROM projects WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )?;
        Ok(match trusted {
            Some(1) => ProjectTrustState::Trusted,
            Some(0) => ProjectTrustState::Restricted,
            _ => ProjectTrustState::Undecided,
        })
    }

    /// Whether the Project has been explicitly trusted by the user.
    pub fn project_trusted(&self, project_id: u32) -> Result<bool> {
        Ok(self.project_trust_state(project_id)? == ProjectTrustState::Trusted)
    }

    /// Persists the user's explicit workspace trust decision for the Project.
    pub fn set_project_trusted(&self, project_id: u32, trusted: bool) -> Result<ProjectTrustState> {
        let value: i64 = i64::from(trusted);
        let changed = {
            let db = self.db.lock_recover();
            db.execute(
                "UPDATE projects SET trusted = ?2 WHERE id = ?1",
                rusqlite::params![project_id, value],
            )?
        };
        if changed == 0 {
            return Err(rusqlite::Error::QueryReturnedNoRows.into());
        }
        Ok(if trusted {
            ProjectTrustState::Trusted
        } else {
            ProjectTrustState::Restricted
        })
    }

    fn project(&self, id: u32) -> Result<ProjectSummary> {
        let row = {
            let db = self.db.lock_recover();
            db.query_row(
                &format!("SELECT {PROJECT_COLUMNS} FROM projects WHERE id = ?1"),
                [id],
                parse_project_row,
            )?
        };
        Ok(build_project_summary(row))
    }

    pub fn project_for_resolved_path(&self, full: &Path) -> Option<(u32, String)> {
        let projects = Arc::clone(&self.known_projects.lock_recover());
        projects
            .iter()
            .filter(|project| full.starts_with(&project.root))
            .max_by_key(|project| project.root.components().count())
            .and_then(|project| {
                relative_forward_slash_path(&project.root, full).map(|rel| (project.id, rel))
            })
    }

    fn expand_home(&self, root: &str) -> PathBuf {
        expand_home_for(&self.user_home, root)
    }
}

fn expand_home_for(user_home: &Path, root: &str) -> PathBuf {
    match root.strip_prefix('~') {
        Some("") => user_home.to_path_buf(),
        Some(rest) if rest.starts_with('/') || rest.starts_with('\\') => user_home.join(&rest[1..]),
        _ => PathBuf::from(root),
    }
}

/// Strips legacy Windows `\\?\` verbatim prefixes from `projects.path`, merging into any
/// existing simplified row so existing databases get clean paths for Explorer, Git, and LSPs.
pub(crate) fn normalize_verbatim_project_paths(db: &Connection) {
    let Ok(mut stmt) = db.prepare("SELECT id, path FROM projects WHERE substr(path, 1, 4) = ?1")
    else {
        return;
    };
    let Ok(rows) = stmt.query_map([r"\\?\"], |r| {
        Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?))
    }) else {
        return;
    };
    let candidates: Vec<(u32, String)> = rows.flatten().collect();
    drop(stmt);
    for (id, raw) in candidates {
        let simplified = dunce::simplified(Path::new(&raw))
            .to_string_lossy()
            .into_owned();
        if simplified == raw {
            continue;
        }
        let existing_id: Option<u32> = db
            .query_row(
                "SELECT id FROM projects WHERE path = ?1",
                [&simplified],
                |r| r.get(0),
            )
            .ok();
        if let Some(target_id) = existing_id {
            diag::best_effort(
                "merge verbatim project metadata",
                db.execute(
                    "UPDATE projects
                     SET acted_upon = MAX(acted_upon, (SELECT acted_upon FROM projects WHERE id = ?2)),
                         last_used_at = COALESCE(
                             MAX(last_used_at, (SELECT last_used_at FROM projects WHERE id = ?2)),
                             last_used_at,
                             (SELECT last_used_at FROM projects WHERE id = ?2)
                         ),
                         trusted = COALESCE(trusted, (SELECT trusted FROM projects WHERE id = ?2))
                     WHERE id = ?1",
                    (target_id, id),
                ),
            );
            diag::best_effort(
                "delete duplicate verbatim project",
                db.execute("DELETE FROM projects WHERE id = ?1", [id]),
            );
        } else {
            diag::best_effort(
                "normalize verbatim project path",
                db.execute(
                    "UPDATE projects SET path = ?1 WHERE id = ?2",
                    (simplified, id),
                ),
            );
        }
    }
}

/// The id and stored folder of every non-hidden Project.
pub(crate) fn known_project_rows(db: &Connection) -> Result<Vec<(u32, String)>> {
    let mut stmt = db.prepare("SELECT id, path FROM projects WHERE hidden = 0")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, u32>(0)?, r.get::<_, String>(1)?)))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// The Projects among `rows` whose folder still exists, with their canonical folder. Touches
/// the file system, so it runs without the database lock.
pub(crate) fn known_projects(rows: Vec<(u32, String)>) -> Vec<place::KnownProject> {
    rows.into_iter()
        .filter_map(|(id, path)| {
            let root = Path::new(&path).canonicalize().ok()?;
            Some(place::KnownProject { id, root })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_home_handles_forward_and_backslash_separators() {
        let home = Path::new("/Users/ada");
        assert_eq!(expand_home_for(home, "~"), home);
        assert_eq!(expand_home_for(home, "~/Projects"), home.join("Projects"));
        assert_eq!(expand_home_for(home, r"~\Projects"), home.join("Projects"));
        assert_eq!(
            expand_home_for(home, "~other/Projects"),
            PathBuf::from("~other/Projects")
        );
    }

    #[cfg(windows)]
    #[test]
    fn normalize_verbatim_project_paths_strips_prefix_and_merges_duplicates() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE projects (
                id INTEGER PRIMARY KEY,
                name TEXT NOT NULL,
                path TEXT NOT NULL UNIQUE,
                hidden INTEGER NOT NULL DEFAULT 0,
                acted_upon INTEGER NOT NULL DEFAULT 0,
                last_used_at TEXT,
                trusted INTEGER
            );",
        )
        .unwrap();

        db.execute(
            "INSERT INTO projects (id, name, path, acted_upon, last_used_at, trusted)
             VALUES (1, 'oxide', ?1, 1, '2026-01-02T00:00:00.000Z', 1)",
            [r"\\?\C:\Users\ada\Documents\oxide"],
        )
        .unwrap();
        db.execute(
            "INSERT INTO projects (id, name, path, acted_upon, last_used_at, trusted)
             VALUES (2, 'dup', ?1, 1, '2026-01-03T00:00:00.000Z', 1)",
            [r"\\?\C:\Users\ada\Documents\dup"],
        )
        .unwrap();
        db.execute(
            "INSERT INTO projects (id, name, path, acted_upon, last_used_at, trusted)
             VALUES (3, 'dup', ?1, 0, NULL, NULL)",
            [r"C:\Users\ada\Documents\dup"],
        )
        .unwrap();

        normalize_verbatim_project_paths(&db);

        type NormalizedRow = (u32, String, i64, Option<String>, Option<i64>);
        let mut stmt = db
            .prepare("SELECT id, path, acted_upon, last_used_at, trusted FROM projects ORDER BY id")
            .unwrap();
        let rows: Vec<NormalizedRow> = stmt
            .query_map([], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
            })
            .unwrap()
            .map(|r| r.unwrap())
            .collect();

        assert_eq!(
            rows,
            vec![
                (
                    1,
                    r"C:\Users\ada\Documents\oxide".to_string(),
                    1,
                    Some("2026-01-02T00:00:00.000Z".to_string()),
                    Some(1),
                ),
                (
                    3,
                    r"C:\Users\ada\Documents\dup".to_string(),
                    1,
                    Some("2026-01-03T00:00:00.000Z".to_string()),
                    Some(1),
                ),
            ]
        );
    }
}
