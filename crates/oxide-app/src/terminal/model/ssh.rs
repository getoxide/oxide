//! The SSH session a command opened, and the files being uploaded to it.

use std::time::Instant;

use oxide_core::{SshUploadCancel, SshUploadProgress};

use super::{Effect, TerminalModel};

#[derive(Debug, Clone)]
pub struct ActiveSshSession {
    pub(in crate::terminal) target: String,
    pub(in crate::terminal) title: Option<String>,
    pub(in crate::terminal) started_at: Instant,
    pub(in crate::terminal) user_interacted: bool,
    pub(in crate::terminal) used_alt_screen: bool,
}

pub struct ActiveSshUpload {
    pub(in crate::terminal) cancel: SshUploadCancel,
    pub(in crate::terminal) progress: Option<SshUploadProgress>,
    file_count: usize,
    first_file_name: String,
}

/// Snapshot of an in-flight SSH file upload for titlebar status and popover rendering.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshUploadStatusSnapshot {
    pub tab_id: u32,
    pub file_name: String,
    pub file_index: usize,
    pub file_count: usize,
    pub bytes_sent: u64,
    pub total_bytes: u64,
}

impl TerminalModel {
    pub(in crate::terminal) fn mark_ssh_user_interacted(&mut self) {
        if let Some(ssh) = &mut self.ssh_session {
            ssh.user_interacted = true;
        }
    }

    /// Starts tracking an upload of `file_count` files. Returns the token that cancels it.
    pub(in crate::terminal) fn begin_ssh_upload(
        &mut self,
        file_count: usize,
        first_file_name: String,
    ) -> SshUploadCancel {
        let cancel = SshUploadCancel::new();
        self.ssh_upload = Some(ActiveSshUpload {
            cancel: cancel.clone(),
            progress: None,
            file_count,
            first_file_name,
        });
        self.ssh_upload_error = None;
        self.emit(Effect::SshUploadChanged);
        cancel
    }

    /// `false` when there is no upload any more.
    pub(in crate::terminal) fn set_ssh_upload_progress(
        &mut self,
        progress: SshUploadProgress,
    ) -> bool {
        let Some(upload) = &mut self.ssh_upload else {
            return false;
        };
        upload.progress = Some(progress);
        self.emit(Effect::SshUploadChanged);
        true
    }

    pub(in crate::terminal) fn finish_ssh_upload(&mut self) {
        self.ssh_upload = None;
        self.emit(Effect::SshUploadChanged);
    }

    fn take_ssh_upload(&mut self) {
        if let Some(upload) = self.ssh_upload.take() {
            upload.cancel.cancel();
            self.emit(Effect::SshUploadCancelled);
            self.emit(Effect::SshUploadChanged);
        }
    }

    /// Cancels the upload and forgets the last one's error, when the session they belong to ends.
    pub(in crate::terminal) fn cancel_active_ssh_upload(&mut self) {
        self.take_ssh_upload();
        self.ssh_upload_error = None;
    }

    /// The user cancelled the upload.
    pub(in crate::terminal) fn cancel_ssh_upload(&mut self) {
        self.take_ssh_upload();
    }

    pub(in crate::terminal) fn ssh_upload_snapshot(&self) -> Option<SshUploadStatusSnapshot> {
        let upload = self.ssh_upload.as_ref()?;
        let (file_name, file_index, file_count, bytes_sent, total_bytes) = match &upload.progress {
            Some(p) => (
                p.file_name.clone(),
                p.file_index + 1,
                p.file_count,
                p.bytes_sent,
                p.total_bytes,
            ),
            None => (upload.first_file_name.clone(), 1, upload.file_count, 0, 0),
        };
        Some(SshUploadStatusSnapshot {
            tab_id: self.tab_id,
            file_name,
            file_index,
            file_count,
            bytes_sent,
            total_bytes,
        })
    }
}
