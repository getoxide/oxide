//! The folders Oxide scans for Projects.

use gpui_kit::component::{Icon, h_flex};
use gpui_kit::{
    Context, IntoElement as _, ParentElement as _, PathPromptOptions, Styled as _, Window, div,
    rems,
};
use oxide_core::ProjectSummary;
use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::{CoreGlobal, run_core};
use oxide_ui::theme::OxideTheme;

use super::page::Drawn;
use super::{ProjectsChangedCallback, SettingsView};
use crate::components::{
    ButtonKind, ButtonText, button, controls, error_text, label, note_text, row,
};

#[derive(Default)]
pub(super) struct ProjectsPage {
    folders: Vec<String>,
    loading: bool,
    scanning: bool,
    status: Option<String>,
    error: Option<String>,
    pub(super) on_changed: Option<ProjectsChangedCallback>,
}

impl SettingsView {
    pub(super) fn load_scan_folders(&mut self, cx: &mut Context<Self>) {
        self.projects.loading = true;
        self.projects.error = None;
        run_core(
            cx,
            |core| core.project_scan_roots(),
            |this, folders, cx| {
                this.projects.loading = false;
                match folders {
                    Ok(folders) => this.projects.folders = folders,
                    Err(error) => this.projects.error = Some(error.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn start_scan(&mut self, scanning: bool, cx: &mut Context<Self>) {
        self.projects.scanning = scanning;
        self.projects.status = None;
        self.projects.error = None;
        cx.notify();
    }

    fn scanned(&mut self, projects: Vec<ProjectSummary>, cx: &mut Context<Self>) {
        self.projects.status = Some(match projects.len() {
            1 => "Found 1 Project.".to_string(),
            count => format!("Found {count} Projects."),
        });
        if let Some(on_changed) = &self.projects.on_changed {
            on_changed(projects, cx);
        }
    }

    fn save_scan_folders(&mut self, next: Vec<String>, scan: bool, cx: &mut Context<Self>) {
        self.start_scan(scan, cx);
        run_core(
            cx,
            move |core| {
                let saved = core.set_project_scan_roots(next)?;
                let projects = if scan {
                    Some(core.rescan_projects()?)
                } else {
                    None
                };
                Ok::<_, oxide_core::Error>((saved, projects))
            },
            |this, saved, cx| {
                this.projects.scanning = false;
                match saved {
                    Ok((folders, projects)) => {
                        this.projects.folders = folders;
                        if let Some(projects) = projects {
                            this.scanned(projects, cx);
                        }
                    }
                    Err(error) => this.projects.error = Some(error.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn scan_again(&mut self, cx: &mut Context<Self>) {
        if self.projects.scanning {
            return;
        }
        self.start_scan(true, cx);
        run_core(
            cx,
            |core| core.rescan_projects(),
            |this, projects, cx| {
                this.projects.scanning = false;
                match projects {
                    Ok(projects) => this.scanned(projects, cx),
                    Err(error) => this.projects.error = Some(error.to_string()),
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn reset_scan_folders(&mut self, cx: &mut Context<Self>) {
        let defaults = CoreGlobal::read(cx).core.default_project_scan_roots();
        self.save_scan_folders(defaults, true, cx);
    }

    fn add_scan_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let chosen = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Select a folder to scan for Git repositories".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = chosen.await else {
                return;
            };
            let Some(path) = paths.into_iter().next() else {
                return;
            };
            let path = path.to_string_lossy().into_owned();
            // The window may have closed while the dialog was open.
            let _updated = this.update(cx, |this, cx| {
                let mut next = this.projects.folders.clone();
                if !next.contains(&path) {
                    next.push(path);
                }
                this.save_scan_folders(next, true, cx);
            });
        })
        .detach();
    }

    pub(super) fn draw_scan_folders(
        &mut self,
        drawn: &mut Vec<Drawn>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let p = OxideTheme::read(cx).palette;
        if self.projects.folders.is_empty() {
            let text = if self.projects.loading {
                "Loading the folders…"
            } else {
                "No folders to scan. Add one to find your Git repositories."
            };
            drawn.push(Drawn::Row(note_text(p, text).into_any_element()));
        }
        for (index, folder) in self.projects.folders.clone().into_iter().enumerate() {
            let name = h_flex()
                .flex_1()
                .min_w(rems(13.0))
                .gap(rems(0.5))
                .child(
                    Icon::new(LucideIcon::Folder)
                        .size(rems(0.875))
                        .flex_shrink_0()
                        .text_color(p.text_muted),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_size(rems(0.8125))
                        .text_color(p.text)
                        .truncate()
                        .child(folder.clone()),
                );
            let remove = button(
                p,
                ("settings-remove-scan-root", index),
                ButtonText::named("Remove", format!("Remove {folder}")),
                ButtonKind::Normal,
                false,
                Self::click(cx, move |this, _, cx| {
                    let next = this
                        .projects
                        .folders
                        .iter()
                        .filter(|listed| **listed != folder)
                        .cloned()
                        .collect();
                    this.save_scan_folders(next, false, cx);
                }),
                window,
                cx,
            );
            drawn.push(Drawn::Row(row(name, controls().child(remove))));
        }

        let scanning = self.projects.scanning;
        let actions = controls()
            .child(button(
                p,
                "settings-add-scan-root",
                "Add folder…",
                ButtonKind::Primary,
                false,
                Self::click(cx, |this, window, cx| this.add_scan_folder(window, cx)),
                window,
                cx,
            ))
            .child(button(
                p,
                "settings-rescan-projects",
                if scanning {
                    "Scanning…"
                } else {
                    "Scan again"
                },
                ButtonKind::Normal,
                scanning,
                Self::click(cx, |this, _, cx| this.scan_again(cx)),
                window,
                cx,
            ))
            .child(button(
                p,
                "settings-reset-scan-roots",
                "Use default folders",
                ButtonKind::Normal,
                scanning,
                Self::click(cx, |this, _, cx| this.reset_scan_folders(cx)),
                window,
                cx,
            ));
        let text = label(p, "Folders to scan")
            .child(note_text(
                p,
                "Your home folder by default, without system and cache folders. Add others, such as one on another drive.",
            ))
            .children(
                self.projects
                    .status
                    .clone()
                    .map(|status| note_text(p, status)),
            )
            .children(self.projects.error.clone().map(|error| error_text(p, error)));
        drawn.push(Drawn::Row(row(text, actions)));
    }
}
