//! Uploading dropped or pasted files to the SSH session.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{AsyncApp, Context, Focusable as _, Window};
use oxide_core::{LockExt as _, SshUploadItem, SshUploadProgress, diag};

use super::TerminalSessionView;
use super::clipboard::{
    format_clipboard_image_path_for_pty, format_dropped_paths_text, merge_composer_dropped_text,
};
use super::input::set_command_line;
use crate::model::SshUploadStatusSnapshot;
use oxide_ui::bridge::CoreGlobal;

impl TerminalSessionView {
    pub(crate) fn start_ssh_upload(
        &mut self,
        items: Vec<SshUploadItem>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() {
            return;
        }
        if self.model.ssh_upload.is_some() {
            for item in items {
                if item.remove_after && item.path.exists() {
                    diag::best_effort(
                        "terminal.ssh_upload: remove temp file",
                        std::fs::remove_file(&item.path),
                    );
                }
            }
            self.model.ssh_upload_error =
                Some("Wait for the current SSH upload to finish or cancel it first.".into());
            cx.notify();
            return;
        }
        let managed_connection_key = self
            .model
            .ssh
            .as_ref()
            .map(|ssh| ssh.connection_key.clone());
        let ssh_command = self.model.running_command.clone();
        let core = CoreGlobal::read(cx).core.clone();
        let is_clipboard_image = items.len() == 1 && items[0].remove_after;
        let window_handle = window.window_handle();
        let file_count = items.len();
        let first_file_name = items[0]
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("file")
            .to_string();
        let cancel_ui = self.model.begin_ssh_upload(file_count, first_file_name);
        let cancel_bg = cancel_ui.clone();

        let latest_progress: Arc<std::sync::Mutex<Option<SshUploadProgress>>> =
            Arc::new(std::sync::Mutex::new(None));
        let progress_bg = Arc::clone(&latest_progress);
        let progress_ui = Arc::clone(&latest_progress);
        let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_bg = Arc::clone(&done);
        let done_ui = Arc::clone(&done);

        let bg_task = cx.background_executor().spawn(async move {
            let res = if let Some(connection_key) = managed_connection_key {
                core.upload_ssh_files_sftp(&connection_key, &items, &cancel_bg, |progress| {
                    *progress_bg.lock_recover() = Some(progress);
                })
            } else {
                core.upload_ssh_files(&ssh_command, &items, &cancel_bg, |progress| {
                    *progress_bg.lock_recover() = Some(progress);
                })
            };
            done_bg.store(true, std::sync::atomic::Ordering::Release);
            res
        });

        let task = cx.spawn(async move |this, cx: &mut AsyncApp| {
            while !done_ui.load(std::sync::atomic::Ordering::Acquire) {
                cx.background_executor()
                    .timer(Duration::from_millis(25))
                    .await;
                let snapshot = progress_ui.lock_recover().clone();
                if let Some(progress) = snapshot {
                    let _updated = this.update(cx, |this, cx| {
                        if this.model.set_ssh_upload_progress(progress) {
                            this.apply_effects(cx);
                            cx.notify();
                        }
                    });
                }
            }
            let res = bg_task.await;
            let _updated = this.update(cx, |this, cx| {
                this.model.finish_ssh_upload();
                this.apply_effects(cx);
                if cancel_ui.is_cancelled()
                    || (this.model.ssh.is_none() && this.model.ssh_session.is_none())
                {
                    cx.notify();
                    return;
                }
                match res {
                    Ok(remote_paths) => {
                        let pathbufs: Vec<PathBuf> =
                            remote_paths.into_iter().map(PathBuf::from).collect();
                        let pty_active =
                            this.model.running || this.model.fullscreen_parser_active();
                        if pty_active && is_clipboard_image && pathbufs.len() == 1 {
                            let text = format_clipboard_image_path_for_pty(&pathbufs[0], false);
                            this.paste_to_pty(&text, cx);
                        } else if pty_active {
                            if let Some(text) = format_dropped_paths_text(&pathbufs, false) {
                                this.paste_to_pty(&text, cx);
                            }
                        } else if let Some(text) = format_dropped_paths_text(&pathbufs, false) {
                            let composer = this.composer.clone();
                            let _updated = window_handle.update(cx, |_, window, cx| {
                                let current = composer.read(cx).value().to_string();
                                let next = merge_composer_dropped_text(&current, &text);
                                composer.update(cx, |input, cx| {
                                    set_command_line(input, next, window, cx);
                                });
                                composer.read(cx).focus_handle(cx).focus(window, cx);
                            });
                        }
                    }
                    Err(err) => {
                        this.model.ssh_upload_error = Some(err.to_string());
                    }
                }
                cx.notify();
            });
        });

        self._ssh_upload_task = Some(task);
        self.apply_effects(cx);
        if self.model.running || self.model.fullscreen_parser_active() {
            self.focus_handle.focus(window, cx);
        }
        cx.notify();
    }

    pub fn cancel_ssh_upload(&mut self, cx: &mut Context<Self>) {
        self.model.cancel_ssh_upload();
        self.apply_effects(cx);
        cx.notify();
    }

    pub fn ssh_upload_snapshot(&self) -> Option<SshUploadStatusSnapshot> {
        self.model.ssh_upload_snapshot()
    }

    pub fn ssh_upload_error(&self) -> Option<&str> {
        self.model.ssh_upload_error.as_deref()
    }

    pub(super) fn dismiss_ssh_upload_error(&mut self, cx: &mut Context<Self>) {
        self.model.ssh_upload_error = None;
        cx.notify();
    }
}
