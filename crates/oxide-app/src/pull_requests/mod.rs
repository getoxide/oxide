//! Native GitHub Pull Requests right-dock surface and review/checks/merge logic.

use std::time::Duration;

use crate::storage::{UiStorage, keys};

mod card_status;
pub mod logic;
pub mod surface;

/// Default duration (in seconds) a newly merged PR remains visible in the list.
pub const DEFAULT_MERGED_PR_LINGER_SECS: u64 = 5;

/// Supported linger durations (in seconds) exposed in Settings -> GitHub.
pub const MERGED_PR_LINGER_OPTIONS: &[u64] = &[0, 3, 5, 10, 15, 30];

/// Reads the configured merged-PR linger duration in seconds, falling back to [`DEFAULT_MERGED_PR_LINGER_SECS`].
pub fn merged_pr_linger_secs(storage: &UiStorage) -> u64 {
    storage
        .read::<u64>(keys::MERGED_PR_LINGER_SECS)
        .filter(|secs| MERGED_PR_LINGER_OPTIONS.contains(secs))
        .unwrap_or(DEFAULT_MERGED_PR_LINGER_SECS)
}

/// Returns the configured merged-PR linger [`Duration`].
pub fn merged_pr_linger_duration(storage: &UiStorage) -> Duration {
    Duration::from_secs(merged_pr_linger_secs(storage))
}

/// Persists the merged-PR linger duration in seconds if it is one of [`MERGED_PR_LINGER_OPTIONS`].
pub fn set_merged_pr_linger_secs(storage: &UiStorage, secs: u64) {
    let valid = if MERGED_PR_LINGER_OPTIONS.contains(&secs) {
        secs
    } else {
        DEFAULT_MERGED_PR_LINGER_SECS
    };
    storage.write(keys::MERGED_PR_LINGER_SECS, &valid);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn merged_pr_linger_defaults_and_validates_values() {
        let storage = UiStorage::in_memory();
        assert_eq!(
            merged_pr_linger_secs(&storage),
            DEFAULT_MERGED_PR_LINGER_SECS
        );
        assert_eq!(
            merged_pr_linger_duration(&storage),
            Duration::from_secs(DEFAULT_MERGED_PR_LINGER_SECS)
        );

        for &opt in &[0_u64, 10, 30] {
            set_merged_pr_linger_secs(&storage, opt);
            assert_eq!(merged_pr_linger_secs(&storage), opt);
        }

        storage.write(keys::MERGED_PR_LINGER_SECS, &999_u64);
        assert_eq!(
            merged_pr_linger_secs(&storage),
            DEFAULT_MERGED_PR_LINGER_SECS
        );
    }
}
