//! The freedesktop.org Trash layout (Trash specification 1.0) as plain file operations: an item
//! moves into `files/` and a `.trashinfo` record in `info/` says where it came from. The Linux
//! implementation picks the Trash and the recorded path; the layout itself is the same text on
//! every OS, so every OS tests it.

use crate::fs::TrashLocation;
use std::ffi::OsString;
use std::io::{self, Write as _};
use std::path::Path;

/// Moves `item` into the Trash folder `trash` (created, private, when missing), recording
/// `recorded_path` (already percent-encoded) and `deletion_date` (`YYYY-MM-DDThh:mm:ss`). The
/// record is written first, with an exclusive create, so two trashings never share a name; if the
/// move fails the record is removed and the item stays where it was.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "used by the Linux implementation; tested on every OS"
    )
)]
pub(crate) fn trash_into(
    trash: &Path,
    item: &Path,
    recorded_path: &str,
    deletion_date: &str,
) -> io::Result<TrashLocation> {
    let files = trash.join("files");
    let info = trash.join("info");
    crate::fs::create_private_dir_all(&files)?;
    crate::fs::create_private_dir_all(&info)?;
    let name = item.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "This item has no name to trash.",
        )
    })?;
    for attempt in 0..10_000_u32 {
        let mut candidate = name.to_os_string();
        if attempt > 0 {
            candidate.push(format!(".{attempt}"));
        }
        let target = files.join(&candidate);
        if std::fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        let mut record_name = OsString::from(&candidate);
        record_name.push(".trashinfo");
        let record = info.join(record_name);
        let mut file = match crate::fs::create_new_private_file(&record) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        };
        let moved = write!(
            file,
            "[Trash Info]\nPath={recorded_path}\nDeletionDate={deletion_date}\n"
        )
        .and_then(|()| file.sync_all())
        .and_then(|()| std::fs::rename(item, &target));
        if let Err(error) = moved {
            crate::diag::best_effort("remove the Trash record", std::fs::remove_file(&record));
            return Err(error);
        }
        return Ok(TrashLocation {
            item: target,
            info: Some(record),
        });
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "The Trash holds too many items with this name.",
    ))
}

/// Percent-encodes a path for a `.trashinfo` record, as URLs encode a path: `/` and the
/// unreserved characters stay, every other byte becomes `%XX`.
#[cfg_attr(
    not(target_os = "linux"),
    allow(
        dead_code,
        reason = "used by the Linux implementation; tested on every OS"
    )
)]
pub(crate) fn encode_path(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    for &byte in bytes {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'/' | b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{encode_path, trash_into};

    #[test]
    fn an_item_moves_into_files_with_a_record_of_where_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join("Trash");
        let item = dir.path().join("notes.txt");
        std::fs::write(&item, "synthetic").unwrap();

        let location =
            trash_into(&trash, &item, "/home/me/notes.txt", "2026-12-10T09:30:00").unwrap();

        assert!(!item.exists());
        assert_eq!(location.item, trash.join("files").join("notes.txt"));
        assert_eq!(
            std::fs::read_to_string(&location.item).unwrap(),
            "synthetic"
        );
        let record = location.info.unwrap();
        assert_eq!(record, trash.join("info").join("notes.txt.trashinfo"));
        assert_eq!(
            std::fs::read_to_string(record).unwrap(),
            "[Trash Info]\nPath=/home/me/notes.txt\nDeletionDate=2026-12-10T09:30:00\n"
        );
    }

    #[test]
    fn a_second_item_with_the_same_name_gets_its_own_slot() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join("Trash");
        for content in ["first", "second"] {
            let item = dir.path().join("a.txt");
            std::fs::write(&item, content).unwrap();
            trash_into(&trash, &item, "/a.txt", "2026-12-10T09:30:00").unwrap();
        }
        let files = trash.join("files");
        assert_eq!(
            std::fs::read_to_string(files.join("a.txt")).unwrap(),
            "first"
        );
        assert_eq!(
            std::fs::read_to_string(files.join("a.txt.1")).unwrap(),
            "second"
        );
        assert!(trash.join("info").join("a.txt.1.trashinfo").exists());
    }

    #[test]
    fn a_failed_move_leaves_no_record_and_the_item_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let trash = dir.path().join("Trash");
        let missing = dir.path().join("gone.txt");

        assert!(trash_into(&trash, &missing, "/gone.txt", "2026-12-10T09:30:00").is_err());
        assert_eq!(std::fs::read_dir(trash.join("info")).unwrap().count(), 0);
    }

    #[test]
    fn paths_are_percent_encoded_except_slashes_and_unreserved_bytes() {
        assert_eq!(
            encode_path("/home/me/a b/è%.txt".as_bytes()),
            "/home/me/a%20b/%C3%A8%25.txt"
        );
    }
}
