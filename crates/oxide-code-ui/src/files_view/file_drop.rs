//! Files dragged from the OS onto the Files view: the folder they would land in, its mark while
//! dragging, and the copy.
//!
//! [`FilesView::drop_dir_at`] is the only place that maps the pointer to a folder, so the folder
//! marked while dragging is always the one the drop goes to.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use gpui_kit::{Bounds, Context, DragMoveEvent, ExternalPaths, Pixels, Point, Task, Window, px};
use oxide_core::{ImportedEntry, Result};
use oxide_ui::bridge::run_core;

use super::FilesView;

/// How long a drag rests on a closed folder before the folder opens.
const OPEN_DELAY: Duration = Duration::from_millis(700);
/// How close to the top or bottom of the tree a drag scrolls it, and how fast. It scrolls only
/// after resting there, so aiming at the first or last row does not move the row away. The speed
/// is per second and every frame steps by the real elapsed time, so resting for a second covers
/// the same distance at 60Hz, 144Hz and 240Hz.
const SCROLL_DELAY: Duration = Duration::from_millis(400);
const SCROLL_EDGE: Pixels = px(24.0);
const SCROLL_SPEED_PER_SEC: f32 = 375.0;
/// One frame is never charged more than this, so a stalled frame cannot jump the scroll.
const MAX_SCROLL_DT: Duration = Duration::from_millis(100);
/// Low-frequency fallback poll while the drag is not scrolling at the edge: not every OS reports
/// a pointer that rests, and none reports to this view that the drag left the window.
const DRAG_POLL_INTERVAL: Duration = Duration::from_millis(16);

/// A drag of files from the OS that is over the Files view.
pub(super) struct FileDrag {
    /// The folder a drop would land in; `""` is the Terminal's folder itself.
    dir: String,
    /// How long the drag has been at the top or bottom edge of the tree.
    at_edge: Duration,
    /// When the edge scroll last stepped; the next step is charged the time since.
    last_tick: Instant,
    /// Whether a frame-driven edge scroll step is already queued.
    scroll_frame_pending: bool,
    _open_folder: Option<Task<()>>,
    _follow: Task<()>,
}

impl FilesView {
    pub(super) fn accepts_files(&self) -> bool {
        self.terminal_id.is_some() && self.folder.is_some() && !self.folder_missing
    }

    /// The folder to mark as the one a drop would land in, while files are dragged over the view.
    pub(super) fn drop_dir(&self, cx: &gpui_kit::App) -> Option<&str> {
        // A drag that left the window ends without an event for this view.
        self.file_drag
            .as_ref()
            .filter(|_| cx.has_active_drag())
            .map(|drag| drag.dir.as_str())
    }

    /// The folder a drop at `position` lands in: a folder's row is that folder, a file's row is
    /// the folder holding it, and everywhere else is the Terminal's folder (`""`).
    fn drop_dir_at(&self, position: Point<Pixels>) -> String {
        let list = self.scroll_handle.0.borrow().base_handle.clone();
        let Some(first_row) = list.bounds_for_item(0) else {
            return String::new();
        };
        let from_top = position.y - first_row.top() - list.offset().y;
        if !list.bounds().contains(&position) || from_top < px(0.0) {
            return String::new();
        }
        let Some(row) = self
            .cached_rows
            .get((from_top / first_row.size.height) as usize)
        else {
            return String::new();
        };
        if row.pending {
            return self.new_file_parent.clone().unwrap_or_default();
        }
        if row.entry.is_dir {
            return row.entry.path.clone();
        }
        row.entry
            .path
            .rsplit_once('/')
            .map(|(parent, _)| parent.to_owned())
            .unwrap_or_default()
    }

    pub(super) fn on_file_drag_move(
        &mut self,
        event: &DragMoveEvent<ExternalPaths>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.bounds.contains(&event.event.position) {
            self.aim_file_drag(event.event.position, window, cx);
        } else if self.file_drag.take().is_some() {
            cx.notify();
        }
    }

    fn aim_file_drag(
        &mut self,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let dir = self.drop_dir_at(position);
        if self.file_drag.as_ref().is_some_and(|drag| drag.dir == dir) {
            return;
        }
        let open_folder = self.open_after_rest(&dir, cx);
        if let Some(drag) = &mut self.file_drag {
            drag.dir = dir;
            drag._open_folder = open_folder;
        } else {
            self.file_drag = Some(FileDrag {
                dir,
                at_edge: Duration::ZERO,
                last_tick: cx.background_executor().now(),
                scroll_frame_pending: false,
                _open_folder: open_folder,
                _follow: Self::follow_while_dragging(window, cx),
            });
        }
        cx.notify();
    }

    fn open_after_rest(&self, dir: &str, cx: &mut Context<Self>) -> Option<Task<()>> {
        if dir.is_empty() || self.expanded.contains(dir) {
            return None;
        }
        let dir = dir.to_owned();
        Some(cx.spawn(async move |weak, cx| {
            cx.background_executor().timer(OPEN_DELAY).await;
            let _updated = weak.update(cx, |this, cx| {
                if this.drop_dir(cx) == Some(dir.as_str()) {
                    this.show_dir(&dir, cx);
                }
            });
        }))
    }

    /// Runs for as long as the drag: not every OS reports a pointer that rests, and none reports
    /// to this view that the drag left the window. While the drag scrolls at the edge, frames do
    /// the stepping and this only catches a drag that left the window or rests away from it.
    fn follow_while_dragging(window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn_in(window, async move |weak, cx| {
            loop {
                cx.background_executor().timer(DRAG_POLL_INTERVAL).await;
                let dragging =
                    weak.update_in(cx, |this, window, cx| this.follow_file_drag(window, cx));
                if !matches!(dragging, Ok(true)) {
                    break;
                }
            }
        })
    }

    /// Keeps the mark on the row under the pointer, also when the tree changes or scrolls below it.
    /// Returns whether the drag is still going.
    fn follow_file_drag(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !cx.has_active_drag() {
            self.file_drag = None;
            cx.notify();
            return false;
        }
        self.scroll_at_edge(window, cx);
        self.aim_file_drag(window.mouse_position(), window, cx);
        true
    }

    fn scroll_at_edge(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // A drag that ended while a frame was queued must not keep stepping or scheduling.
        if !cx.has_active_drag() {
            self.file_drag = None;
            cx.notify();
            return;
        }
        let position = window.mouse_position();
        let list = self.scroll_handle.0.borrow().base_handle.clone();
        let direction = edge_scroll_direction(position, list.bounds());
        let Some(drag) = &mut self.file_drag else {
            return;
        };
        let now = cx.background_executor().now();
        let dt = now.saturating_duration_since(drag.last_tick);
        drag.last_tick = now;
        if direction == 0.0 {
            drag.at_edge = Duration::ZERO;
            return;
        }
        let step = advance_edge_scroll(&mut drag.at_edge, direction, dt);
        if step != px(0.0) {
            let mut offset = list.offset();
            let scrolled = (offset.y + step).clamp(-list.max_offset().y, px(0.0));
            if scrolled == offset.y {
                // At the scroll limit: stop the frame loop. The fallback poll wakes it again if
                // the pointer moves away from the edge and the direction reverses.
                return;
            }
            offset.y = scrolled;
            list.set_offset(offset);
            cx.notify();
        }
        // The next frame steps again while the drag rests at the edge; the fallback poll alone is
        // too coarse to look smooth at 144Hz or 240Hz.
        self.schedule_edge_scroll(window, cx);
    }

    /// Queues one frame-driven edge scroll step, never more than one at a time.
    fn schedule_edge_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(drag) = &mut self.file_drag else {
            return;
        };
        if drag.scroll_frame_pending {
            return;
        }
        drag.scroll_frame_pending = true;
        let view = cx.entity().downgrade();
        window.on_next_frame(move |window, cx| {
            let _updated = view.update(cx, |this, cx| {
                if let Some(drag) = &mut this.file_drag {
                    drag.scroll_frame_pending = false;
                }
                this.scroll_at_edge(window, cx);
            });
        });
    }

    pub(super) fn on_drop_files(
        &mut self,
        files: &ExternalPaths,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.file_drag = None;
        let dir = self.drop_dir_at(window.mouse_position());
        self.import_files(files.paths().to_vec(), dir, cx);
        cx.notify();
    }

    /// Copies `sources` into `dir`, then shows and selects the first copy.
    fn import_files(&mut self, sources: Vec<PathBuf>, dir: String, cx: &mut Context<Self>) {
        let (Some(terminal_id), Some(folder)) = (self.terminal_id, self.folder.clone()) else {
            return;
        };
        self.importing += 1;
        self.import_error = None;
        let place = (folder.clone(), dir.clone());
        run_core(
            cx,
            move |core| {
                let (folder, dir) = place;
                core.import_terminal_entries(terminal_id, &folder, &dir, &sources)
            },
            move |this, result, cx| {
                this.importing -= 1;
                cx.notify();
                // Said even when the Terminal shows another folder by now.
                if let Some(problem) = import_problem(&result) {
                    this.import_error = Some(problem);
                }
                let first_copy = result.ok().and_then(|results| {
                    let copied = results.into_iter().flatten().next()?;
                    Some(copied.path)
                });
                if this.terminal_id == Some(terminal_id)
                    && this.folder.as_deref() == Some(folder.as_str())
                    && let Some(path) = first_copy
                {
                    this.selected_path = Some(path.clone());
                    this.pending_scroll_to = Some(path);
                    this.show_dir(&dir, cx);
                    this.refresh_git_statuses(cx);
                }
            },
        )
        .detach();
    }

    /// Opens `dir` in the tree and lists it again.
    fn show_dir(&mut self, dir: &str, cx: &mut Context<Self>) {
        if !dir.is_empty() && self.expanded.insert(dir.to_owned()) {
            self.rebuild_flattened_rows();
            self.rewatch(cx);
        }
        self.load_dir(dir.to_owned(), cx);
        cx.notify();
    }
}

/// What to tell the user about a drop that was not copied in full.
fn import_problem(result: &Result<Vec<Result<ImportedEntry>>>) -> Option<String> {
    let results = match result {
        Ok(results) => results,
        Err(err) => return Some(err.to_string()),
    };
    let failures: Vec<&oxide_core::Error> = results
        .iter()
        .filter_map(|entry| entry.as_ref().err())
        .collect();
    let skipped: usize = results.iter().flatten().map(|entry| entry.skipped).sum();
    let mut problems = Vec::new();
    match failures.as_slice() {
        [] => {}
        [only] if results.len() == 1 => problems.push(format!("Not copied. {only}")),
        [first, others @ ..] => problems.push(format!(
            "{} of {} items {} not copied. {first}",
            failures.len(),
            results.len(),
            if others.is_empty() { "was" } else { "were" }
        )),
    }
    if skipped > 0 {
        problems.push(format!(
            "Copied without {skipped} {} that cannot be copied here.",
            if skipped == 1 {
                "link or special file"
            } else {
                "links or special files"
            }
        ));
    }
    (!problems.is_empty()).then(|| problems.join(" "))
}

/// Which way the tree should scroll while the pointer rests near an edge: up, down, or neither.
fn edge_scroll_direction(position: Point<Pixels>, list: Bounds<Pixels>) -> f32 {
    if !list.contains(&position) {
        0.0
    } else if position.y < list.top() + SCROLL_EDGE {
        1.0
    } else if position.y > list.bottom() - SCROLL_EDGE {
        -1.0
    } else {
        0.0
    }
}

/// Adds the real elapsed time to the rest at the edge and returns the pixels to scroll once the
/// delay has passed. Clamping `dt` keeps a stalled frame from jumping the scroll; because every
/// frame steps by its own elapsed time, the distance covered in a second is the same at any
/// frame rate.
fn advance_edge_scroll(at_edge: &mut Duration, direction: f32, dt: Duration) -> Pixels {
    if direction == 0.0 {
        *at_edge = Duration::ZERO;
        return px(0.0);
    }
    let dt = dt.min(MAX_SCROLL_DT);
    *at_edge += dt;
    if *at_edge < SCROLL_DELAY {
        return px(0.0);
    }
    px(SCROLL_SPEED_PER_SEC * direction * dt.as_secs_f32())
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::super::tests::open_view;
    use super::*;
    use gpui_kit::{AnyWindowHandle, Entity, FileDropEvent, SharedString, point};

    /// A Files view on a real Terminal in a folder with `assets/inner.txt`, `src/main.rs` (open)
    /// and `readme.md`, and a place outside it to drag files from.
    struct DropFixture {
        _temp: tempfile::TempDir,
        _core: Arc<oxide_core::Core>,
        view: Entity<FilesView>,
        window: AnyWindowHandle,
        folder: PathBuf,
        desktop: PathBuf,
    }

    impl DropFixture {
        fn new(cx: &mut gpui_kit::TestAppContext) -> Self {
            let temp = tempfile::tempdir().expect("tempdir");
            let base = temp.path();
            let folder = base.join("project");
            let desktop = base.join("desktop");
            for dir in [&desktop, &folder.join("assets"), &folder.join("src")] {
                std::fs::create_dir_all(dir).expect("create folder");
            }
            for file in ["assets/inner.txt", "src/main.rs", "readme.md"] {
                std::fs::write(folder.join(file), "").expect("create file");
            }
            let core = Arc::new(oxide_core::Core::open(base.join("home")).expect("open core"));
            let project = core
                .add_project(folder.to_str().expect("utf8 path"))
                .expect("add project");
            let storage = oxide_ui::storage::UiStorage::in_memory();
            cx.update(|cx| {
                crate::test_support::init_app(&core, storage, cx);
            });
            let terminal = core
                .start_block_terminal(Some(project.id))
                .expect("start terminal");
            // The shell can report its folder spelled another way until its first command ends.
            let output = core.subscribe_terminal(terminal.id).expect("subscribe");
            core.run_terminal_block(terminal.id, "echo ready", "ready")
                .expect("run a command");
            let mut seen = String::new();
            while !seen.contains("ready;end;") {
                let chunk = output
                    .recv_timeout(Duration::from_secs(30))
                    .expect("the shell never got ready");
                // ConPTY asks where the cursor is and waits for the answer a terminal gives.
                for _ in chunk.windows(4).filter(|w| *w == b"\x1b[6n") {
                    core.write_terminal(terminal.id, b"\x1b[1;1R")
                        .expect("answer the cursor position");
                }
                seen.push_str(&String::from_utf8_lossy(&chunk));
            }
            let reported = core
                .list_terminal_dir(terminal.id, "")
                .expect("list folder")
                .folder;

            let view = open_view(cx);
            let window = cx.windows()[0];
            view.update(cx, |fv, cx| {
                fv.set_terminal(Some(terminal.id), Some(reported), None, false, cx);
            });
            cx.run_until_parked();
            view.update(cx, |fv, cx| fv.toggle_dir("src".into(), cx));
            cx.run_until_parked();
            let this = Self {
                _temp: temp,
                _core: core,
                view,
                window,
                folder,
                desktop,
            };
            this.frame(cx);
            this
        }

        fn frame(&self, cx: &mut gpui_kit::TestAppContext) {
            use gpui_kit::test::TestWindowExt as _;
            self.window
                .update(cx, |_, window, cx| window.render_frame(cx))
                .expect("render");
        }

        fn bounds(&self, id: &str, cx: &mut gpui_kit::TestAppContext) -> Bounds<Pixels> {
            use gpui_kit::test::TestWindowExt as _;
            let id = SharedString::from(id.to_owned());
            self.window
                .update(cx, |_, window, _| window.find(id).bounds())
                .expect("find")
        }

        fn send(&self, event: FileDropEvent, cx: &mut gpui_kit::TestAppContext) {
            self.window
                .update(cx, |_, window, cx| {
                    window.dispatch_event(gpui_kit::PlatformInput::FileDrop(event), cx);
                })
                .expect("dispatch");
            self.frame(cx);
        }

        fn drag(&self, name: &str, position: Point<Pixels>, cx: &mut gpui_kit::TestAppContext) {
            let paths = ExternalPaths([self.desktop.join(name)].into_iter().collect());
            self.send(FileDropEvent::Entered { position, paths }, cx);
        }

        /// Drags `name` from the desktop and drops it at `position`, as the OS reports it.
        fn drop_at(&self, name: &str, position: Point<Pixels>, cx: &mut gpui_kit::TestAppContext) {
            self.drag(name, position, cx);
            self.send(FileDropEvent::Pending { position }, cx);
            self.send(FileDropEvent::Submit { position }, cx);
            self.send(FileDropEvent::Exited, cx);
            cx.run_until_parked();
            self.frame(cx);
        }
    }

    #[gpui_kit::test]
    async fn a_dropped_file_lands_in_the_folder_under_the_pointer(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let f = DropFixture::new(cx);
        let list_bottom = f.bounds("files-view", cx).bottom_right() - point(px(20.0), px(20.0));
        for (name, position, lands) in [
            (
                "closed",
                f.bounds("file-row-assets", cx).center(),
                "assets/closed",
            ),
            ("open", f.bounds("file-row-src", cx).center(), "src/open"),
            (
                "beside",
                f.bounds("file-row-src/main.rs", cx).center(),
                "src/beside",
            ),
            (
                "root-file",
                f.bounds("file-row-readme.md", cx).center(),
                "root-file",
            ),
            ("blank", list_bottom, "blank"),
            ("header", f.bounds("files-folder", cx).center(), "header"),
            ("button", f.bounds("files-new-file", cx).center(), "button"),
        ] {
            std::fs::write(f.desktop.join(name), name).expect("write source");
            f.drop_at(name, position, cx);
            assert_eq!(
                std::fs::read_to_string(f.folder.join(lands))
                    .ok()
                    .as_deref(),
                Some(name),
                "{name} should land in {lands}"
            );
            f.view.read_with(cx, |fv, _| {
                assert_eq!(fv.selected_path(), Some(lands), "the copy is selected");
                assert_eq!(fv.import_error, None);
            });
            std::fs::remove_file(f.folder.join(lands)).expect("remove the copy");
            f.view.update(cx, |fv, cx| {
                fv.expanded = ["src".to_owned()].into();
                fv.refresh(cx);
            });
            cx.run_until_parked();
            f.frame(cx);
        }
    }

    #[gpui_kit::test]
    async fn the_folder_a_drop_would_land_in_is_marked_while_dragging(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let f = DropFixture::new(cx);
        std::fs::write(f.desktop.join("a.txt"), "a").expect("write source");
        let marked = |cx: &mut gpui_kit::TestAppContext| {
            f.view
                .read_with(cx, |fv, cx| fv.drop_dir(cx).map(str::to_owned))
        };
        assert_eq!(marked(cx), None);

        let main_rs = f.bounds("file-row-src/main.rs", cx).center();
        f.drag("a.txt", main_rs, cx);
        assert_eq!(marked(cx).as_deref(), Some("src"));

        let position = f.bounds("file-row-readme.md", cx).center();
        f.send(FileDropEvent::Pending { position }, cx);
        assert_eq!(marked(cx).as_deref(), Some(""));

        f.send(FileDropEvent::Exited, cx);
        assert_eq!(marked(cx), None, "leaving the window drops nothing");
        cx.run_until_parked();
        assert!(!f.folder.join("a.txt").exists());
        assert!(!f.folder.join("src/a.txt").exists());
    }

    #[gpui_kit::test]
    async fn a_closed_folder_opens_when_the_drag_rests_on_it(cx: &mut gpui_kit::TestAppContext) {
        let f = DropFixture::new(cx);
        std::fs::write(f.desktop.join("a.txt"), "a").expect("write source");
        let assets = f.bounds("file-row-assets", cx).center();
        let src = f.bounds("file-row-src", cx).center();
        let is_open = |cx: &mut gpui_kit::TestAppContext| {
            f.view.read_with(cx, |fv, _| fv.is_expanded("assets"))
        };

        f.drag("a.txt", assets, cx);
        cx.executor().advance_clock(OPEN_DELAY / 2);
        f.send(FileDropEvent::Pending { position: src }, cx);
        cx.executor().advance_clock(OPEN_DELAY);
        cx.run_until_parked();
        assert!(!is_open(cx), "passing over a folder does not open it");

        f.send(FileDropEvent::Pending { position: assets }, cx);
        cx.executor().advance_clock(OPEN_DELAY);
        cx.run_until_parked();
        assert!(is_open(cx));
        f.frame(cx);
        let inner = f.bounds("file-row-assets/inner.txt", cx).center();
        f.send(FileDropEvent::Pending { position: inner }, cx);
        f.send(FileDropEvent::Submit { position: inner }, cx);
        cx.run_until_parked();
        assert!(f.folder.join("assets/a.txt").is_file());
    }

    #[gpui_kit::test]
    async fn a_drag_that_left_the_window_and_came_back_still_opens_folders(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let f = DropFixture::new(cx);
        let assets = f.bounds("file-row-assets", cx).center();
        f.drag("a.txt", assets, cx);
        f.send(FileDropEvent::Exited, cx);
        cx.executor().advance_clock(OPEN_DELAY * 2);
        cx.run_until_parked();
        assert!(!f.view.read_with(cx, |fv, _| fv.is_expanded("assets")));

        f.drag("a.txt", assets, cx);
        cx.executor().advance_clock(OPEN_DELAY);
        cx.run_until_parked();
        assert!(f.view.read_with(cx, |fv, _| fv.is_expanded("assets")));
    }

    #[gpui_kit::test]
    async fn the_mark_follows_a_tree_that_changes_under_a_still_pointer(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let f = DropFixture::new(cx);
        let main_rs = f.bounds("file-row-src/main.rs", cx).center();
        f.drag("a.txt", main_rs, cx);
        // Two new folders sort above `src` and push its file away from the pointer.
        std::fs::create_dir(f.folder.join("a-new-one")).expect("create folder");
        std::fs::create_dir(f.folder.join("b-new-one")).expect("create folder");
        f.view.update(cx, |fv, cx| fv.refresh(cx));
        cx.run_until_parked();
        f.frame(cx);
        cx.executor().advance_clock(DRAG_POLL_INTERVAL);
        cx.run_until_parked();
        f.view.read_with(cx, |fv, cx| {
            assert_eq!(
                fv.drop_dir(cx),
                Some("b-new-one"),
                "the row now drawn there"
            );
        });
    }

    #[gpui_kit::test]
    async fn a_scrolled_tree_takes_the_drop_in_the_row_that_is_drawn(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let f = DropFixture::new(cx);
        for i in 0..60 {
            std::fs::create_dir(f.folder.join(format!("d{i:02}"))).expect("create folder");
        }
        f.view.update(cx, |fv, cx| fv.refresh(cx));
        cx.run_until_parked();
        f.frame(cx);
        let list = f.view.read_with(cx, |fv, _| {
            let list = fv.scroll_handle.0.borrow().base_handle.clone();
            // Half a row past the top, so the first row drawn is cut by the header.
            list.set_offset(point(px(0.0), px(-10.0 * 32.0 - 16.0)));
            list.bounds()
        });
        f.frame(cx);

        let dir_at = |position: Point<Pixels>, cx: &mut gpui_kit::TestAppContext| {
            f.view.read_with(cx, |fv, _| fv.drop_dir_at(position))
        };
        let mut checked = 0;
        for i in 0..60 {
            let name = format!("d{i:02}");
            let id = SharedString::from(format!("file-row-{name}"));
            use gpui_kit::test::TestWindowExt as _;
            let row = f
                .window
                .update(cx, |_, window, _| {
                    window.try_find(id).map(|row| row.bounds())
                })
                .expect("find");
            let Some(row) = row else { continue };
            for y in [row.top() + px(1.0), row.bottom() - px(1.0)] {
                let position = point(row.center().x, y);
                let expected = if list.contains(&position) {
                    name.as_str()
                } else {
                    ""
                };
                assert_eq!(dir_at(position, cx), expected, "at {position:?}");
                checked += 1;
            }
        }
        assert!(checked > 10, "only {checked} positions were on screen");

        // Resting near the bottom edge brings the rest of the tree into view.
        let position = point(list.center().x, list.bottom() - px(4.0));
        let before = dir_at(position, cx);
        f.drag("a.txt", position, cx);
        let rest = |time: Duration, cx: &mut gpui_kit::TestAppContext| {
            for _ in 0..time.as_millis() / DRAG_POLL_INTERVAL.as_millis() {
                cx.executor().advance_clock(DRAG_POLL_INTERVAL);
                cx.run_until_parked();
                f.frame(cx);
            }
        };
        rest(SCROLL_DELAY / 2, cx);
        assert_eq!(dir_at(position, cx), before, "aiming moves nothing");
        rest(SCROLL_DELAY * 2, cx);
        assert!(dir_at(position, cx) > before, "the tree did not scroll");
        assert_eq!(
            f.view
                .read_with(cx, |fv, cx| fv.drop_dir(cx).map(str::to_owned)),
            Some(dir_at(position, cx)),
            "the mark follows the row now under the pointer"
        );
    }

    #[gpui_kit::test]
    async fn several_entries_land_together_and_the_failures_stay_on_screen(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let f = DropFixture::new(cx);
        std::fs::create_dir(f.desktop.join("kit")).expect("create source");
        std::fs::write(f.desktop.join("kit/a.txt"), "a").expect("write source");
        std::fs::write(f.desktop.join("b.txt"), "b").expect("write source");
        let paths = ["gone", "kit", "b.txt", "gone too"].map(|name| f.desktop.join(name));

        for (row, dir) in [("file-row-assets", "assets"), ("file-row-readme.md", "")] {
            let position = f.bounds(row, cx).center();
            f.send(
                FileDropEvent::Entered {
                    position,
                    paths: ExternalPaths(paths.iter().cloned().collect()),
                },
                cx,
            );
            f.send(FileDropEvent::Submit { position }, cx);
            cx.run_until_parked();
            // A listing that succeeds must not take the message away.
            f.view.update(cx, |fv, cx| fv.refresh(cx));
            cx.run_until_parked();
            f.frame(cx);

            assert!(f.folder.join(dir).join("kit/a.txt").is_file());
            assert!(f.folder.join(dir).join("b.txt").is_file());
            f.view.read_with(cx, |fv, _| {
                assert!(
                    dir.is_empty() || fv.is_expanded(dir),
                    "the copies are shown"
                );
                assert_eq!(fv.importing, 0);
                let error = fv.import_error.as_deref().expect("failures are reported");
                assert!(
                    error.starts_with("2 of 4 items were not copied."),
                    "{error}"
                );
                assert!(error.contains("gone"), "{error}");
            });
            f.bounds("files-import-error", cx);
        }
    }

    #[gpui_kit::test]
    async fn a_failure_is_told_when_the_view_moved_on_during_the_copy(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let f = DropFixture::new(cx);
        f.view.update(cx, |fv, cx| {
            fv.import_files(vec![f.desktop.join("gone")], String::new(), cx);
            fv.set_terminal(None, None, None, false, cx);
        });
        cx.run_until_parked();
        f.view.read_with(cx, |fv, _| {
            assert_eq!(fv.importing, 0);
            assert!(fv.import_error.is_some());
        });
    }

    #[test]
    fn edge_scroll_covers_the_same_distance_at_any_frame_rate() {
        // Resting at the edge for a second scrolls the same distance whether the frames come at
        // 60Hz, 144Hz or 240Hz: every frame steps by its own elapsed time.
        for hz in [60u32, 144, 240] {
            let dt = Duration::from_secs_f64(1.0 / f64::from(hz));
            let mut at_edge = SCROLL_DELAY;
            let mut total = px(0.0);
            for _ in 0..hz {
                total += advance_edge_scroll(&mut at_edge, -1.0, dt);
            }
            let scrolled = f32::from(total);
            assert!(
                (scrolled.abs() - SCROLL_SPEED_PER_SEC).abs() < 1.0,
                "{hz}Hz scrolled {scrolled}px in a second, expected ±{SCROLL_SPEED_PER_SEC}"
            );
        }
    }

    #[test]
    fn edge_scroll_starts_after_the_same_delay_at_any_frame_rate() {
        for hz in [60u32, 144, 240] {
            let dt = Duration::from_secs_f64(1.0 / f64::from(hz));
            let mut at_edge = Duration::ZERO;
            let mut waited = Duration::ZERO;
            let mut first_step: Option<Duration> = None;
            while first_step.is_none() && waited < SCROLL_DELAY * 2 {
                let step = advance_edge_scroll(&mut at_edge, -1.0, dt);
                waited += dt;
                if step != px(0.0) {
                    first_step = Some(waited);
                }
            }
            let waited = first_step.expect("the drag resting at the edge never scrolls");
            assert!(
                waited >= SCROLL_DELAY && waited <= SCROLL_DELAY + dt,
                "{hz}Hz started scrolling after {waited:?}, expected within one frame of \
                 {SCROLL_DELAY:?}"
            );
        }
    }

    #[test]
    fn edge_scroll_ignores_a_direction_of_zero() {
        let mut at_edge = SCROLL_DELAY;
        for _ in 0..100 {
            assert_eq!(
                advance_edge_scroll(&mut at_edge, 0.0, Duration::from_millis(16)),
                px(0.0)
            );
            assert_eq!(
                at_edge,
                Duration::ZERO,
                "a zero direction resets the rest at the edge"
            );
        }
    }

    #[test]
    fn a_drop_that_was_not_copied_in_full_says_what_is_missing() {
        let copied = |skipped| {
            Ok(ImportedEntry {
                path: "kit".into(),
                skipped,
            })
        };
        let failed = |why: &str| Err(oxide_core::Error::Editor(why.into()));
        assert_eq!(import_problem(&Ok(vec![copied(0), copied(0)])), None);
        assert_eq!(
            import_problem(&Ok(vec![copied(1), copied(0)])).as_deref(),
            Some("Copied without 1 link or special file that cannot be copied here.")
        );
        assert_eq!(
            import_problem(&Ok(vec![failed("Gone.")])).as_deref(),
            Some("Not copied. Gone.")
        );
        assert_eq!(
            import_problem(&Ok(vec![copied(0), failed("Gone.")])).as_deref(),
            Some("1 of 2 items was not copied. Gone.")
        );
        let refused = Err(oxide_core::Error::Editor("Moved.".into()));
        assert_eq!(import_problem(&refused).as_deref(), Some("Moved."));
    }
}
