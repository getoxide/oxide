//! What the window says about updates: the words the titlebar Update button and the Updates
//! section share, so both read the same while an update downloads, installs or fails.

use oxide_core::{InstallChannel, UpdateOperation};

/// The progress of an install, as both the titlebar button and the Updates section write it;
/// `None` when nothing is downloading or installing.
pub fn progress_label(operation: UpdateOperation) -> Option<String> {
    match operation {
        UpdateOperation::Downloading {
            downloaded,
            total: Some(total),
        } if total > 0 => {
            let percent = downloaded.saturating_mul(100) / total;
            Some(format!("Downloading… {}%", percent.min(100)))
        }
        UpdateOperation::Downloading { .. } => Some("Downloading…".to_string()),
        UpdateOperation::Installing => Some("Installing…".to_string()),
        UpdateOperation::Idle | UpdateOperation::Installed { .. } => None,
    }
}

/// How a Package install updates: the package-manager command and the one sentence that
/// explains it. `None` for installs Oxide updates itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackageInstall {
    pub command: &'static str,
    pub sentence: &'static str,
}

pub fn package_install(channel: InstallChannel) -> Option<PackageInstall> {
    match channel {
        InstallChannel::Apt => Some(PackageInstall {
            command: "sudo apt update && sudo apt upgrade",
            sentence: "This Oxide was installed with APT, so APT updates it: run this command in a Terminal",
        }),
        InstallChannel::Dnf => Some(PackageInstall {
            command: "sudo dnf upgrade",
            sentence: "This Oxide was installed with DNF, so DNF updates it: run this command in a Terminal",
        }),
        InstallChannel::InApp | InstallChannel::Development => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downloading_reads_the_same_with_or_without_a_size() {
        assert_eq!(
            progress_label(UpdateOperation::Downloading {
                downloaded: 0,
                total: None
            })
            .as_deref(),
            Some("Downloading…")
        );
        assert_eq!(
            progress_label(UpdateOperation::Downloading {
                downloaded: 42,
                total: Some(100)
            })
            .as_deref(),
            Some("Downloading… 42%")
        );
        assert_eq!(
            progress_label(UpdateOperation::Installing).as_deref(),
            Some("Installing…")
        );
        assert_eq!(progress_label(UpdateOperation::Idle), None);
        assert_eq!(
            progress_label(UpdateOperation::Installed { staged: false }),
            None
        );
    }

    #[test]
    fn a_package_install_names_its_command_in_one_sentence() {
        let apt = package_install(InstallChannel::Apt).expect("apt");
        assert_eq!(apt.command, "sudo apt update && sudo apt upgrade");
        let dnf = package_install(InstallChannel::Dnf).expect("dnf");
        assert_eq!(dnf.command, "sudo dnf upgrade");
        for install in [apt, dnf] {
            assert_eq!(install.sentence.matches(". ").count(), 0, "one sentence");
        }
        assert_eq!(package_install(InstallChannel::InApp), None);
        assert_eq!(package_install(InstallChannel::Development), None);
    }
}
