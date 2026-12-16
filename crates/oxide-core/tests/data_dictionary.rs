#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]
//! `docs/data.md` must describe every migration and every column of `oxide.db`.
//!
//! Adding a migration or a column fails this test until the data dictionary names it
//! (see "Keeping it current" in `docs/data.md`).

use oxide_core::{Core, MIGRATIONS};
use rusqlite::Connection;

const DATA_DOC: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/data.md"));

#[test]
fn every_migration_is_listed_in_the_data_dictionary() {
    let missing: Vec<String> = (1..=MIGRATIONS.len())
        .map(|version| format!("`user_version` {version}"))
        .filter(|marker| !DATA_DOC.contains(marker))
        .collect();
    assert!(
        missing.is_empty(),
        "docs/data.md has no row for migration(s) {missing:?}: add one line per migration"
    );
}

#[test]
fn every_column_of_oxide_db_is_listed_in_the_data_dictionary() {
    let tmp = tempfile::tempdir().unwrap();
    drop(Core::open(tmp.path()).unwrap());
    let db = Connection::open(tmp.path().join("oxide.db")).unwrap();
    let tables: Vec<String> = db
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert!(!tables.is_empty());

    let mut missing = Vec::new();
    for table in tables {
        let columns: Vec<String> = db
            .prepare("SELECT name FROM pragma_table_info(?1)")
            .unwrap()
            .query_map([&table], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        for column in columns {
            let marker = format!("`{table}.{column}`");
            if !DATA_DOC.contains(&marker) {
                missing.push(marker);
            }
        }
    }
    assert!(
        missing.is_empty(),
        "docs/data.md does not describe {missing:?}: add one row per column"
    );
}

#[test]
fn every_app_state_key_core_knows_is_listed_in_the_data_dictionary() {
    for key in [
        "terminal_settings",
        "project_scan_roots",
        "selection",
        "ssh_hosts",
    ] {
        assert!(
            DATA_DOC.contains(&format!("`app_state.{key}`")),
            "docs/data.md has no row for app_state key {key}"
        );
    }
}
