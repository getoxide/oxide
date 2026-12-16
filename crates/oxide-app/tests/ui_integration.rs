#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::disallowed_methods,
    reason = "integration tests: a failed unwrap or panic is a test failure; fixtures start their own repositories"
)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::IconName;
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::test::{TestEventExt as _, TestQueryExt as _, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, Focusable as _, Image as GpuiImage,
    ImageFormat as GpuiImageFormat, IntoElement, MouseButton, ParentElement as _, Render,
    ScrollDelta, Styled as _, TestAppContext, Window, WindowBounds, WindowOptions, div, point, px,
    size,
};
use oxide_app_lib::editor::preview::{
    DELIMITED_PREVIEW_COLUMN_LIMIT, DELIMITED_PREVIEW_ROW_LIMIT, FileViewMode,
};
use oxide_app_lib::editor::workbench::CodeWorkbenchView;
use oxide_app_lib::shared::images::{GithubImageCache, open_image_lightbox};
use oxide_app_lib::shared::menu::context_menu_item;
use oxide_app_lib::shortcuts::{
    SHORTCUT_SPECS, ShortcutActionId, ShortcutCategory, ShortcutsGlobal,
};
use oxide_app_lib::storage::UiStorage;
use oxide_app_lib::terminal::session_view::PullRequestSighting;
use oxide_app_lib::terminal::status::TerminalStatus;
use oxide_app_lib::terminal::tab::RunningProgram;
use oxide_app_lib::theme::{OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT};
use oxide_app_lib::workspace::model::{RightTool, WorkspaceModel};
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_app_lib::workspace::split_layout::Half;
use oxide_app_lib::{init_app, schedule_startup_check};
use oxide_core::{Core, MAX_MEDIA_BYTES};

fn synthetic_raster_bytes(format: image::ImageFormat) -> Vec<u8> {
    let mut pixels = image::RgbImage::new(2, 3);
    for (x, y, pixel) in pixels.enumerate_pixels_mut() {
        *pixel = image::Rgb([40 + x as u8, 80 + y as u8, 120]);
    }
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(pixels)
        .write_to(&mut bytes, format)
        .expect("encode synthetic raster fixture");
    bytes.into_inner()
}

fn synthetic_svg(fill: &str) -> String {
    format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80" viewBox="0 0 120 80"><rect width="120" height="80" fill="{fill}" /></svg>"#
    )
}

fn synthetic_ico_bytes() -> Vec<u8> {
    let pixels = image::RgbaImage::from_pixel(2, 3, image::Rgba([40, 80, 120, 200]));
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(pixels)
        .write_to(&mut bytes, image::ImageFormat::Ico)
        .expect("encode synthetic ICO fixture");
    bytes.into_inner()
}

fn synthetic_animated_gif() -> Vec<u8> {
    let frames = [image::Rgba([255, 0, 0, 255]), image::Rgba([0, 0, 255, 255])]
        .into_iter()
        .map(|color| {
            image::Frame::from_parts(
                image::RgbaImage::from_pixel(2, 3, color),
                0,
                0,
                image::Delay::from_numer_denom_ms(40, 1),
            )
        });
    let mut bytes = std::io::Cursor::new(Vec::new());
    image::codecs::gif::GifEncoder::new(&mut bytes)
        .encode_frames(frames)
        .expect("encode animated GIF fixture");
    bytes.into_inner()
}

fn webp_chunk(tag: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut chunk = Vec::new();
    chunk.extend_from_slice(tag);
    chunk.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    chunk.extend_from_slice(payload);
    if payload.len() % 2 == 1 {
        chunk.push(0);
    }
    chunk
}

fn synthetic_animated_webp() -> Vec<u8> {
    let still = synthetic_raster_bytes(image::ImageFormat::WebP);
    let mut vp8x = vec![0x02, 0, 0, 0];
    vp8x.extend_from_slice(&1u32.to_le_bytes()[0..3]);
    vp8x.extend_from_slice(&2u32.to_le_bytes()[0..3]);
    let mut body = webp_chunk(b"VP8X", &vp8x);
    body.extend_from_slice(&webp_chunk(b"ANIM", &[0, 0, 0, 0, 0, 0]));
    for _ in 0..2 {
        let mut frame = vec![0; 12];
        frame[6..9].copy_from_slice(&1u32.to_le_bytes()[0..3]);
        frame[9..12].copy_from_slice(&2u32.to_le_bytes()[0..3]);
        frame.extend_from_slice(&40u32.to_le_bytes()[0..3]);
        frame.push(0);
        frame.extend_from_slice(&still[12..]);
        body.extend_from_slice(&webp_chunk(b"ANMF", &frame));
    }
    let mut bytes = Vec::from(&b"RIFF\0\0\0\0WEBP"[..]);
    bytes.extend_from_slice(&body);
    let riff_size = (bytes.len() - 8) as u32;
    bytes[4..8].copy_from_slice(&riff_size.to_le_bytes());
    bytes
}

fn open_test_window<V: Render + 'static>(
    cx: &mut TestAppContext,
    width: f32,
    height: f32,
    build: impl FnOnce(&mut Window, &mut gpui_kit::App) -> Entity<V> + 'static,
) -> (gpui_kit::AnyWindowHandle, Entity<V>) {
    use std::future::Future as _;
    let task = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(width), px(height)),
                ))),
                ..Default::default()
            },
            cx,
            build,
        )
    });
    cx.run_until_parked();
    let mut task = std::pin::pin!(task);
    match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(res) => res.expect("open test window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    }
}

#[gpui_kit::test]
fn workspace_shell_vertical_slice_flows(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        assert!(window.try_find("workspace-sidebar").is_some());
        assert!(window.try_find("workspace-centre").is_some());
        assert!(window.try_find("workspace-tools-dock").is_none());
        // Code split must stay closed when no files are open.
        assert!(window.try_find("code-workbench").is_none());

        // Sidebar and tools dock width persistence + reset.
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.set_sidebar_width(Some(280.4), cx);
            assert_eq!(m.sidebar_width, Some(280.0));
            m.set_sidebar_width(None, cx);
            assert_eq!(m.sidebar_width, None);

            m.set_tools_width(Some(420.6), cx);
            assert_eq!(m.tools_width, Some(421.0));
            m.set_tools_width(None, cx);
            assert_eq!(m.tools_width, None);
        });

        // Toggle right dock open, verify IssuesSurface & PullRequestsSurface mount.
        window.click("titlebar-toggle-dock", cx);
        assert!(window.try_find("workspace-tools-dock").is_some());
        assert!(window.try_find("issues-surface").is_some());
        window.click("dock-tab-prs", cx);
        assert!(window.try_find("prs-surface").is_some());
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool(),
            RightTool::PullRequests
        );

        // Collapse and restore sidebar.
        // The titlebar has no hide button any more (only the shortcut hides the sidebar), so toggle the model.
        let toggle_model = shell.read(cx).model().clone();
        toggle_model.update(cx, |m, cx| m.toggle_sidebar(cx));
        window.render_frame(cx);
        assert!(window.try_find("workspace-sidebar").is_none());
        window.click("titlebar-show-sidebar", cx);
        assert!(window.try_find("workspace-sidebar").is_some());

        // The sidebar shows the Terminals and the Files view together, split by a divider whose
        // share is clamped and resets to half.
        assert!(window.try_find("sidebar-terminals").is_some());
        assert!(window.try_find("sidebar-files").is_some());
        assert!(window.try_find("files-view").is_some());
        assert!(window.try_find("sidebar-files-resize-handle").is_some());
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            assert_eq!(m.files_fraction(), 0.5);
            m.set_files_fraction(Some(0.99), cx);
            assert_eq!(m.files_fraction(), 0.85);
            m.set_files_fraction(Some(0.3), cx);
            assert_eq!(m.files_fraction(), 0.3);
            m.set_files_fraction(None, cx);
            assert_eq!(m.files_fraction(), 0.5);
        });
        window.render_frame(cx);

        // Settings opens from the titlebar settings button (and app menu), not from a sidebar button.
        assert!(window.try_find("sidebar-settings").is_none());
        // Open Settings via the titlebar button, verify sections & restore-session toggle, and toggle Oxide Light <-> Dark.
        window.click("titlebar-open-settings", cx);
        window.render_frame(cx);
        assert!(window.try_find("workspace-settings-centre").is_some());
        assert!(window.try_find("settings-view").is_some());
        window.click("theme-oxide-light", cx);
        assert_eq!(
            OxideTheme::read(cx).appearance.theme_name,
            THEME_OXIDE_LIGHT
        );
        window.click("theme-oxide-dark", cx);
        assert_eq!(OxideTheme::read(cx).appearance.theme_name, THEME_OXIDE_DARK);
        window.click("appearance-restore-defaults", cx);
        assert_eq!(OxideTheme::read(cx).appearance.theme_name, THEME_OXIDE_DARK);
        assert!(
            !cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::SaveFile)
                .is_empty()
        );

        window.click("settings-tab-code", cx);
        window.click("settings-tab-session", cx);
        window.click("settings-restore-session", cx);
        window.click("settings-restore-session", cx);
        window.click("settings-tab-shortcuts", cx);
        window.click("settings-tab-updates", cx);

        window.click("settings-close", cx);
        assert!(window.try_find("workspace-centre").is_some());

        // Open NewTerminalPicker, select Home, and close the created terminal.
        window.click("sidebar-new-terminal", cx);
        assert!(window.try_find("new-terminal-picker").is_some());
        window.click("picker-row-home", cx);
        assert_eq!(shell.read(cx).model().read(cx).tabs.len(), 2);
        // The close button has no width until the pointer is over its row.
        window.hover(("sidebar-terminal", 2u32), cx);
        window.click(("sidebar-close-terminal", 2u32), cx);
        assert_eq!(shell.read(cx).model().read(cx).tabs.len(), 1);
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_open_edit_and_save_file(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let file_path = repo_dir.join("hello.txt");
    std::fs::write(&file_path, "initial content\n").expect("write initial file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("hello.txt".to_string(), true, window, cx);
        });
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor_state = wb
            .read(cx)
            .active_editor_state()
            .expect("active editor state")
            .clone();
        assert_eq!(
            editor_state.read(cx).value().to_string(),
            "initial content\n"
        );
        assert!(!wb.read(cx).is_active_dirty());

        editor_state.update(cx, |state, cx| {
            state.replace_all("updated content\n", window, cx);
        });
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        assert!(wb.read(cx).is_active_dirty());

        wb.update(cx, |view, cx| {
            view.save_active(window, cx);
        });
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!wb.read(cx).is_active_dirty());
    })
    .unwrap();

    let on_disk = std::fs::read_to_string(&file_path).expect("read saved file");
    assert_eq!(on_disk, "updated content\n");
}

#[gpui_kit::test]
fn code_workbench_raster_preview_supports_native_inspection_controls(cx: &mut TestAppContext) {
    use base64::Engine as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("raster-inspection");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let png = base64::engine::general_purpose::STANDARD
        .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=")
        .expect("decode synthetic PNG fixture");
    std::fs::write(repo_dir.join("pixel.png"), &png).expect("write PNG");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("pixel.png".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("raster-image-preview").is_some());
        assert!(window.try_find("code-editor-view").is_none());
        assert!(window.try_find("file-view-mode-toggle").is_none());
        assert!(window.try_find("code-save-btn").is_none());
        assert!(window.try_find("code-indentation-btn").is_none());
        assert!(window.try_find("code-language-btn").is_none());
        assert_eq!(
            wb.read(cx)
                .active_editor_state()
                .expect("inert editor state")
                .read(cx)
                .value()
                .to_string(),
            ""
        );
        let actual_size = window.find("image-inspection-content").bounds().size;
        assert_eq!(actual_size.width, px(1.));
        assert_eq!(actual_size.height, px(1.));
        let expected_size = png.len();
        assert_eq!(
            window.find("raster-image-status").label(),
            Some(format!("PNG · 1 × 1 px · {expected_size} B · 100%").as_str())
        );

        window.click("image-zoom-in", cx);
        assert_eq!(
            window.find("raster-image-status").label(),
            Some(format!("PNG · 1 × 1 px · {expected_size} B · 125%").as_str())
        );
        window.click("image-zoom-100", cx);
        assert_eq!(
            window.find("raster-image-status").label(),
            Some(format!("PNG · 1 × 1 px · {expected_size} B · 100%").as_str())
        );
        window.click("image-zoom-in", cx);

        let before = window.find("image-inspection-content").bounds().center();
        let viewport_center = window.find("image-inspection-viewport").bounds().center();
        window.drag(
            viewport_center,
            viewport_center + point(px(30.), px(20.)),
            cx,
        );
        let after = window.find("image-inspection-content").bounds().center();
        assert!((f32::from(after.x - before.x) - 30.).abs() < 1.);
        assert!((f32::from(after.y - before.y) - 20.).abs() < 1.);

        window.click("image-fit", cx);
        assert_eq!(
            window.find("raster-image-status").label(),
            Some(format!("PNG · 1 × 1 px · {expected_size} B · 100%").as_str())
        );
        assert!(window.try_find("image-backdrop-checkerboard").is_none());
        assert!(window.try_find("image-backdrop-light").is_none());
        assert!(window.try_find("image-backdrop-dark").is_none());
        {
            use oxide_app_lib::theme::{
                Appearance, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT, THEME_SYSTEM, apply_theme,
            };
            apply_theme(
                Appearance {
                    theme_name: THEME_OXIDE_LIGHT.to_string(),
                    ..Default::default()
                },
                cx,
            );
            window.render_frame(cx);
            assert_eq!(
                window.find("image-inspection-viewport").label(),
                Some("Image viewport · Light backdrop")
            );
            apply_theme(
                Appearance {
                    theme_name: THEME_OXIDE_DARK.to_string(),
                    ..Default::default()
                },
                cx,
            );
            window.render_frame(cx);
            assert_eq!(
                window.find("image-inspection-viewport").label(),
                Some("Image viewport · Dark backdrop")
            );
            apply_theme(
                Appearance {
                    theme_name: THEME_SYSTEM.to_string(),
                    ..Default::default()
                },
                cx,
            );
        }

        let before_scroll_pan = window.find("image-inspection-content").bounds().center();
        window.scroll(
            "image-inspection-viewport",
            ScrollDelta::Pixels(point(px(20.), px(40.))),
            cx,
        );
        let after_scroll_pan = window.find("image-inspection-content").bounds().center();
        assert!((f32::from(after_scroll_pan.x - before_scroll_pan.x) - 20.).abs() < 1.);
        assert!((f32::from(after_scroll_pan.y - before_scroll_pan.y) - 40.).abs() < 1.);
        assert_eq!(
            window.find("raster-image-status").label(),
            Some(format!("PNG · 1 × 1 px · {expected_size} B · 100%").as_str())
        );

        let pinch_center = window.find("image-inspection-viewport").bounds().center();
        window.dispatch_event(
            gpui_kit::PlatformInput::Pinch(gpui_kit::PinchEvent {
                position: pinch_center,
                delta: 0.25,
                modifiers: gpui_kit::Modifiers::default(),
                phase: gpui_kit::TouchPhase::Moved,
            }),
            cx,
        );
        window.render_frame(cx);
        assert_ne!(
            window.find("raster-image-status").label(),
            Some(format!("PNG · 1 × 1 px · {expected_size} B · 100%").as_str())
        );
        window.click("image-zoom-out", cx);
        window.click("image-zoom-100", cx);
        assert_eq!(
            window.find("raster-image-status").label(),
            Some(format!("PNG · 1 × 1 px · {expected_size} B · 100%").as_str())
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_raster_rejects_text_editor_shortcuts(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("raster-shortcuts");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("pixel.png"),
        synthetic_raster_bytes(image::ImageFormat::Png),
    )
    .expect("write PNG");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("pixel.png".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "tab");

    let (navigate_back, navigate_forward) = if cfg!(target_os = "macos") {
        ("ctrl--", "shift-ctrl--")
    } else {
        ("alt-left", "alt-right")
    };
    for shortcut in [
        "secondary-s",
        "secondary-f",
        "alt-secondary-f",
        "ctrl-g",
        "shift-secondary-o",
        "f12",
        "f8",
        "shift-f8",
        "f2",
        "shift-alt-f",
        "ctrl-space",
        "secondary-.",
        navigate_back,
        navigate_forward,
        "alt-secondary-i",
        "shift-secondary-space",
    ] {
        cx.simulate_keystrokes(handle, shortcut);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                wb.read(cx).active_view_mode(),
                Some(FileViewMode::Preview),
                "{shortcut}"
            );
            assert!(window.try_find("code-editor-view").is_none(), "{shortcut}");
            assert!(!window.has_active_dialog(cx), "{shortcut}");
            let editor = wb
                .read(cx)
                .active_editor_state()
                .expect("inert raster editor")
                .clone();
            assert_eq!(editor.read(cx).value().to_string(), "", "{shortcut}");
            assert!(!editor.read(cx).search_session().open, "{shortcut}");
            assert!(
                !editor.read(cx).focus_handle(cx).is_focused(window),
                "{shortcut}"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn code_workbench_svg_defaults_to_native_preview(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("svg-preview");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let source = synthetic_svg("#336699");
    std::fs::write(repo_dir.join("vector.svg"), &source).expect("write SVG");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("vector.svg".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
        assert!(window.try_find("svg-image-preview").is_some());
        assert!(window.try_find("svg-image-error").is_none());
        assert!(window.try_find("code-editor-view").is_none());
        assert!(window.try_find("file-view-mode-toggle").is_some());
        assert_eq!(
            window.find("svg-image-status").label(),
            Some(format!("SVG · 120 × 80 px · {} B · 100%", source.len()).as_str())
        );
        assert_eq!(
            window.find("image-inspection-content").bounds().size,
            size(px(120.), px(80.))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_svg_supports_modes_and_native_inspection_controls(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("svg-controls");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let source = synthetic_svg("#336699");
    std::fs::write(repo_dir.join("vector.svg"), &source).expect("write SVG");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("vector.svg".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let expected_size = source.len();
        let status = |zoom| format!("SVG · 120 × 80 px · {expected_size} B · {zoom}%");
        window.click("image-zoom-in", cx);
        assert_eq!(
            window.find("svg-image-status").label(),
            Some(status(125).as_str())
        );
        window.click("image-zoom-100", cx);
        assert_eq!(
            window.find("svg-image-status").label(),
            Some(status(100).as_str())
        );
        window.click("image-zoom-in", cx);
        let before = window.find("image-inspection-content").bounds().center();
        let viewport_center = window.find("image-inspection-viewport").bounds().center();
        window.drag(
            viewport_center,
            viewport_center + point(px(30.), px(20.)),
            cx,
        );
        let after = window.find("image-inspection-content").bounds().center();
        assert!((f32::from(after.x - before.x) - 30.).abs() < 1.);
        assert!((f32::from(after.y - before.y) - 20.).abs() < 1.);
        window.click("image-fit", cx);
        assert_eq!(
            window.find("svg-image-status").label(),
            Some(status(100).as_str())
        );
        assert!(window.try_find("image-backdrop-checkerboard").is_none());
        assert!(window.try_find("image-backdrop-light").is_none());
        assert!(window.try_find("image-backdrop-dark").is_none());
        let expected_backdrop = if OxideTheme::read(cx).palette.is_dark {
            "Image viewport · Dark backdrop"
        } else {
            "Image viewport · Light backdrop"
        };
        assert_eq!(
            window.find("image-inspection-viewport").label(),
            Some(expected_backdrop)
        );
        let before_scroll_pan = window.find("image-inspection-content").bounds().center();
        window.scroll(
            "image-inspection-viewport",
            ScrollDelta::Pixels(point(px(20.), px(40.))),
            cx,
        );
        let after_scroll_pan = window.find("image-inspection-content").bounds().center();
        assert!((f32::from(after_scroll_pan.x - before_scroll_pan.x) - 20.).abs() < 1.);
        assert!((f32::from(after_scroll_pan.y - before_scroll_pan.y) - 40.).abs() < 1.);
        assert_eq!(
            window.find("svg-image-status").label(),
            Some(status(100).as_str())
        );

        let pinch_center = window.find("image-inspection-viewport").bounds().center();
        window.dispatch_event(
            gpui_kit::PlatformInput::Pinch(gpui_kit::PinchEvent {
                position: pinch_center,
                delta: 0.25,
                modifiers: gpui_kit::Modifiers::default(),
                phase: gpui_kit::TouchPhase::Moved,
            }),
            cx,
        );
        window.render_frame(cx);
        assert_ne!(
            window.find("svg-image-status").label(),
            Some(status(100).as_str())
        );
        window.click("image-zoom-out", cx);
        window.click("image-zoom-100", cx);

        window.click("code-view-mode", cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Code));
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("svg-image-preview").is_none());
        window.click("preview-view-mode", cx);
        assert!(window.try_find("svg-image-preview").is_some());
        wb.update(cx, |view, cx| view.set_maximized_code(true, cx));
        window.render_frame(cx);
        window.click("split-view-mode", cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Split));
        assert!(window.try_find("svg-split").is_some());
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("svg-image-preview").is_some());
        wb.update(cx, |view, cx| view.set_maximized_code(false, cx));
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
        assert!(window.try_find("svg-split").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_narrow_split_zoom_matches_the_rendered_image(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("narrow-svg-split");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let source = r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="300"><rect width="400" height="300" fill="#336699"/></svg>"##;
    std::fs::write(repo_dir.join("wide.svg"), source).expect("write SVG");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 480., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("wide.svg".to_string(), true, window, cx);
            view.set_maximized_code(true, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("split-view-mode", cx);
        // Flush the viewport measurement into the retained inspection state before reading status.
        window.render_frame(cx);
        assert!(window.find("svg-preview-pane").bounds().size.width < px(320.));
        for action in ["initial-fit", "zoom-in"] {
            if action == "zoom-in" {
                window.click("image-zoom-in", cx);
            }
            let status_target = window.find("svg-image-status");
            let status = status_target.label().unwrap_or("");
            let percentage = status
                .rsplit(" · ")
                .next()
                .and_then(|value| value.strip_suffix('%'))
                .and_then(|value| value.parse::<u32>().ok())
                .expect("status includes zoom percentage");
            let rendered_width = window.find("image-inspection-content").bounds().size.width;
            let rendered_percentage = (f32::from(rendered_width) * 100.0 / 400.0).round() as u32;
            assert_eq!(percentage, rendered_percentage, "{action}: {status}");
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_svg_live_edits_refresh_dirty_state_and_save(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("svg-live");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let file_path = repo_dir.join("vector.svg");
    let source = synthetic_svg("#336699");
    std::fs::write(&file_path, &source).expect("write SVG");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("vector.svg".to_string(), false, window, cx);
            view.set_maximized_code(true, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    let updated = source
        .replace(
            "width=\"120\" height=\"80\"",
            "width=\"200\" height=\"100\"",
        )
        .replace("#336699", "#993366");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("split-view-mode", cx);
        assert!(!wb.read(cx).active_tab_is_pinned());
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all(updated.clone(), window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(wb.read(cx).is_active_dirty());
        assert!(wb.read(cx).active_tab_is_pinned());
        assert!(window.try_find("code-save-btn").is_some());
        assert_eq!(wb.read(cx).active_preview_source(), Some(source.as_str()));
        assert_eq!(
            window.find("image-inspection-content").bounds().size,
            size(px(120.), px(80.))
        );
    })
    .unwrap();

    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_preview_source(), Some(updated.as_str()));
        assert_eq!(
            window.find("image-inspection-content").bounds().size,
            size(px(200.), px(100.))
        );
        assert_eq!(
            window.find("svg-image-status").label(),
            Some(format!("SVG · 200 × 100 px · {} B · 100%", updated.len()).as_str())
        );
        window.click("code-save-btn", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&file_path).expect("read saved SVG"),
        updated
    );

    let immediate = updated.replace(
        "width=\"200\" height=\"100\"",
        "width=\"160\" height=\"90\"",
    );
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!wb.read(cx).is_active_dirty());
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all(immediate.clone(), window, cx);
        });
        window.click("preview-view-mode", cx);
        assert_eq!(
            wb.read(cx).active_preview_source(),
            Some(immediate.as_str())
        );
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("image-inspection-content").bounds().size,
            size(px(160.), px(90.))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_svg_malformed_xml_shows_nonblocking_error_and_recovers(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("svg-recovery");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let source = synthetic_svg("#336699");
    std::fs::write(repo_dir.join("vector.svg"), &source).expect("write SVG");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("vector.svg".to_string(), true, window, cx);
            view.set_maximized_code(true, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    let malformed = source.replace("</svg>", "");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("split-view-mode", cx);
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all(malformed.clone(), window, cx);
        });
    })
    .unwrap();
    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let error = window.find("svg-image-error");
        assert!(
            error
                .label()
                .unwrap_or("")
                .contains("The SVG XML is invalid")
        );
        assert!(window.try_find("svg-image-preview").is_some());
        assert!(window.try_find("code-editor-view").is_some());
        assert_eq!(
            wb.read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .value()
                .to_string(),
            malformed
        );
        assert!(wb.read(cx).is_active_dirty());
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all(
                source.replace("width=\"120\" height=\"80\"", "width=\"180\" height=\"90\""),
                window,
                cx,
            );
        });
    })
    .unwrap();
    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("svg-image-error").is_none());
        assert!(window.try_find("svg-image-preview").is_some());
        assert_eq!(
            window.find("image-inspection-content").bounds().size,
            size(px(180.), px(90.))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn image_lightbox_reuses_the_native_inspection_surface(cx: &mut TestAppContext) {
    struct LightboxHost;
    impl Render for LightboxHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full()
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let bytes = synthetic_raster_bytes(image::ImageFormat::Png);
    let (handle, _) = open_test_window(cx, 1000., 700., |_, cx| cx.new(|_| LightboxHost));
    cx.update_window(handle, |_, window, cx| {
        open_image_lightbox(
            Arc::new(GpuiImage::from_bytes(GpuiImageFormat::Png, bytes)),
            Some((2, 3)),
            "Pixel".to_string(),
            "https://example.com/pixel.png".to_string(),
            window,
            cx,
        );
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("github-image-lightbox").is_some());
        window.click("lightbox-zoom-in", cx);
        assert_eq!(window.find("lightbox-zoom-readout").label(), Some("125%"));
        window.click("lightbox-zoom-100", cx);
        assert_eq!(window.find("lightbox-zoom-readout").label(), Some("100%"));
        assert!(window.try_find("lightbox-backdrop-checkerboard").is_none());
        assert!(window.try_find("lightbox-backdrop-light").is_none());
        assert!(window.try_find("lightbox-backdrop-dark").is_none());
        let expected_backdrop = if OxideTheme::read(cx).palette.is_dark {
            "Image viewport · Dark backdrop"
        } else {
            "Image viewport · Light backdrop"
        };
        assert_eq!(
            window.find("lightbox-inspection-viewport").label(),
            Some(expected_backdrop)
        );
        let lightbox_vp_center = window
            .find("lightbox-inspection-viewport")
            .bounds()
            .center();
        window.dispatch_event(
            gpui_kit::PlatformInput::Pinch(gpui_kit::PinchEvent {
                position: lightbox_vp_center,
                delta: 0.25,
                modifiers: gpui_kit::Modifiers::default(),
                phase: gpui_kit::TouchPhase::Moved,
            }),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(window.find("lightbox-zoom-readout").label(), Some("125%"));

        let before_pan = window.find("lightbox-inspection-content").bounds().center();
        window.scroll(
            "lightbox-inspection-viewport",
            ScrollDelta::Pixels(point(px(18.), px(-24.))),
            cx,
        );
        let after_pan = window.find("lightbox-inspection-content").bounds().center();
        assert!((f32::from(after_pan.x - before_pan.x) - 18.).abs() < 1.);
        assert!((f32::from(after_pan.y - before_pan.y) - (-24.)).abs() < 1.);

        window.click("lightbox-close", cx);
        assert!(window.try_find("github-image-lightbox").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_previews_every_raster_format_including_animated_sources(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("raster-formats");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let fixtures = [
        (
            "pixel.png",
            synthetic_raster_bytes(image::ImageFormat::Png),
            "PNG",
        ),
        (
            "photo.jpg",
            synthetic_raster_bytes(image::ImageFormat::Jpeg),
            "JPEG",
        ),
        (
            "photo.jpeg",
            synthetic_raster_bytes(image::ImageFormat::Jpeg),
            "JPEG",
        ),
        ("animated.gif", synthetic_animated_gif(), "GIF"),
        ("animated.webp", synthetic_animated_webp(), "WebP"),
        (
            "bitmap.bmp",
            synthetic_raster_bytes(image::ImageFormat::Bmp),
            "BMP",
        ),
        ("icon.ico", synthetic_ico_bytes(), "ICO"),
        (
            "scan.tiff",
            synthetic_raster_bytes(image::ImageFormat::Tiff),
            "TIFF",
        ),
        (
            "scan.tif",
            synthetic_raster_bytes(image::ImageFormat::Tiff),
            "TIFF",
        ),
    ];
    for (path, bytes, _) in &fixtures {
        std::fs::write(repo_dir.join(path), bytes).expect("write raster fixture");
    }
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });

    for (path, _, format) in fixtures {
        cx.update_window(handle, |_, window, cx| {
            wb.update(cx, |view, cx| {
                view.open_file(path.to_string(), true, window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("raster-image-preview").is_some(),
                "{path}: {:?}",
                window
                    .try_find("raster-image-error")
                    .and_then(|target| target.label().map(str::to_string))
            );
            assert!(window.try_find("binary-file-card").is_none(), "{path}");
            assert!(window.try_find("raster-image-error").is_none(), "{path}");
            let status_target = window.find("raster-image-status");
            let status = status_target.label().unwrap_or("");
            assert!(
                status.starts_with(&format!("{format} · 2 × 3 px · ")),
                "{path}: {status}"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn code_workbench_animated_rasters_schedule_and_paint_the_next_frame(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("animated-rasters");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let fixtures = [
        (
            "animated.gif",
            GpuiImageFormat::Gif,
            synthetic_animated_gif(),
        ),
        (
            "animated.webp",
            GpuiImageFormat::Webp,
            synthetic_animated_webp(),
        ),
    ];
    for (path, _, bytes) in &fixtures {
        std::fs::write(repo_dir.join(path), bytes).expect("write animated fixture");
    }
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });

    for (path, format, bytes) in fixtures {
        cx.update_window(handle, |_, window, cx| {
            window.activate_window();
            wb.update(cx, |view, cx| {
                view.open_file(path.to_string(), true, window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        let rendered = cx
            .update_window(handle, |_, window, cx| {
                assert!(window.is_window_active(), "{path} test window is active");
                assert!(
                    !cx.reduce_motion(),
                    "animation must be enabled for this test"
                );
                window.render_frame(cx);
                assert!(window.try_find("raster-image-preview").is_some(), "{path}");
                let image = Arc::new(GpuiImage::from_bytes(format, bytes));
                let rendered = image
                    .get_render_image(window, cx)
                    .expect("decode animated image through GPUI");
                assert_eq!(rendered.frame_count(), 2, "{path}");
                assert!(
                    window.has_image_frame_atlas_entry(rendered.id, 0),
                    "{path} must paint its first frame"
                );
                assert!(
                    !window.has_image_frame_atlas_entry(rendered.id, 1),
                    "{path} must not begin on its second frame"
                );
                assert!(
                    window.simulate_next_frame(cx) > 0,
                    "{path} must schedule animation-frame callbacks"
                );
                rendered
            })
            .unwrap();

        // GPUI's animated-image scheduler uses wall-clock `Instant`, not the test executor clock.
        std::thread::sleep(std::time::Duration::from_millis(60));
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.has_image_frame_atlas_entry(rendered.id, 1),
                "{path} must advance to and paint its second frame"
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn code_workbench_folder_raster_preview_uses_the_bounded_folder_reader(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path().join("oxide-home")).expect("open core"));
    let root = temp.path().join("projectless-folder");
    std::fs::create_dir_all(&root).expect("create folder");
    std::fs::write(
        root.join("pixel.png"),
        synthetic_raster_bytes(image::ImageFormat::Png),
    )
    .expect("write PNG");
    let root_string = root.to_string_lossy().into_owned();

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new_folder(root_string, Rc::new(|_, _| {}), cx))
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("pixel.png".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("raster-image-preview").is_some());
        let target = window.find("raster-image-status");
        assert!(
            target
                .label()
                .unwrap_or("")
                .starts_with("PNG · 2 × 3 px · ")
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_raster_errors_and_non_previewable_binary_cards(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("raster-errors");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("too-big.png"), vec![0u8; 16 * 1_048_576 + 1])
        .expect("write oversized image");
    std::fs::write(repo_dir.join("corrupt.png"), b"not a PNG").expect("write corrupt image");
    std::fs::write(repo_dir.join("archive.bin"), [0, 1, 2, 3]).expect("write binary file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    for path in ["too-big.png", "corrupt.png", "archive.bin"] {
        cx.update_window(handle, |_, window, cx| {
            wb.update(cx, |view, cx| {
                view.open_file(path.to_string(), true, window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            match path {
                "too-big.png" => {
                    let target = window.find("raster-image-oversized");
                    let message = target.label().unwrap_or("");
                    assert!(
                        message.contains("Image is too large to preview"),
                        "{message}"
                    );
                    assert!(message.contains("16.0 MiB preview limit"), "{message}");
                    assert!(window.try_find("raster-image-preview").is_none());
                }
                "corrupt.png" => {
                    let target = window.find("raster-image-error");
                    let message = target.label().unwrap_or("");
                    assert!(message.contains("Couldn’t decode this image"), "{message}");
                    assert!(window.try_find("raster-image-preview").is_none());
                }
                _ => {
                    assert_eq!(
                        window.find("binary-file-card").label(),
                        Some("Binary file (4 bytes)")
                    );
                    assert!(window.try_find("raster-image-preview").is_none());
                }
            }
            assert!(window.try_find("code-editor-view").is_none());
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn code_workbench_delimited_files_default_to_native_preview_and_support_all_modes(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("delimited-modes");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("data.csv"),
        "name,notes,extra\r\nalpha,\"comma, \"\"q\"\"\r\nnew\",x\r\nbeta,plain,unused\r\n",
    )
    .expect("write CSV");
    std::fs::write(
        repo_dir.join("data.tsv"),
        "name\tnotes\nalpha\t\"tab\tand\nnewline\"\n",
    )
    .expect("write TSV");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1100., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("data.csv".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
        assert!(window.try_find("delimited-table-preview").is_some());
        assert!(window.try_find("delimited-table-header").is_some());
        assert!(window.try_find("code-editor-view").is_none());
        assert_eq!(
            window.find("delimited-table-status").label(),
            Some("3 rows · 3 columns")
        );
        let painted = gpui_kit::base::test_support::texts(window)
            .iter()
            .map(|text| text.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(painted.contains("comma, \"q\" ↵ new"), "{painted}");

        window.click("code-view-mode", cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Code));
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("delimited-table-preview").is_none());
        window.click("preview-view-mode", cx);
        assert!(window.try_find("delimited-table-preview").is_some());

        wb.update(cx, |view, cx| view.set_maximized_code(true, cx));
        window.render_frame(cx);
        window.click("split-view-mode", cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Split));
        assert!(window.try_find("delimited-split").is_some());
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("delimited-table-preview").is_some());

        wb.update(cx, |view, cx| {
            view.open_file("data.tsv".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
        assert!(window.try_find("delimited-table-preview").is_some());
        assert_eq!(
            window.find("delimited-table-status").label(),
            Some("2 rows · 2 columns")
        );
        let painted = gpui_kit::base::test_support::texts(window)
            .iter()
            .map(|text| text.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(painted.contains("tab\tand ↵ newline"), "{painted}");
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_delimited_preview_scrolls_updates_live_and_reports_truncation(
    cx: &mut TestAppContext,
) {
    use oxide_app_lib::theme::{Appearance, THEME_SYSTEM, apply_theme};

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("delimited-live");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let row_count = DELIMITED_PREVIEW_ROW_LIMIT + 2;
    let column_count = DELIMITED_PREVIEW_COLUMN_LIMIT + 2;
    let mut source = (0..column_count)
        .map(|column| format!("Column {column}"))
        .collect::<Vec<_>>()
        .join(",");
    for row in 1..row_count {
        source.push('\n');
        source.push_str(
            &(0..column_count)
                .map(|column| format!("r{row}c{column}"))
                .collect::<Vec<_>>()
                .join(","),
        );
    }
    source.push('\n');
    std::fs::write(repo_dir.join("large.csv"), source).expect("write large CSV");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 900., 600., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("large.csv".to_string(), false, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("delimited-table-status").label(),
            Some(format!("{row_count} rows · {column_count} columns").as_str())
        );
        assert_eq!(
            window.find("delimited-truncation-notice").label(),
            Some(
                format!(
                    "Showing {} of {row_count} rows and {} of {column_count} columns. Remaining data is available in Code.",
                    DELIMITED_PREVIEW_ROW_LIMIT, DELIMITED_PREVIEW_COLUMN_LIMIT
                )
                .as_str()
            )
        );
        let initial = window.find("delimited-table-content").bounds().origin;
        window.scroll(
            "delimited-table-viewport",
            ScrollDelta::Pixels(point(px(0.), px(-80.))),
            cx,
        );
        let vertically_scrolled = window.find("delimited-table-content").bounds().origin;
        assert!(vertically_scrolled.y < initial.y - px(60.));
        window.scroll(
            "delimited-table-viewport",
            ScrollDelta::Pixels(point(px(-120.), px(0.))),
            cx,
        );
        let horizontally_scrolled = window.find("delimited-table-content").bounds().origin;
        assert!(horizontally_scrolled.x < initial.x - px(100.));
        assert_eq!(horizontally_scrolled.y, vertically_scrolled.y);

        wb.update(cx, |view, cx| view.set_maximized_code(true, cx));
        window.render_frame(cx);
        window.click("split-view-mode", cx);
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all("name,value\nbefore,row\n", window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(wb.read(cx).is_active_dirty());
        assert!(wb.read(cx).active_tab_is_pinned());
        assert!(window.try_find("delimited-truncation-notice").is_some());
    })
    .unwrap();

    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            wb.read(cx).active_preview_source(),
            Some("name,value\nbefore,row\n")
        );
        assert!(window.try_find("delimited-truncation-notice").is_none());
        assert_eq!(
            window.find("delimited-table-status").label(),
            Some("2 rows · 2 columns")
        );
        let painted = gpui_kit::base::test_support::texts(window)
            .iter()
            .map(|text| text.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(painted.contains("before"), "{painted}");
        assert!(painted.contains("row"), "{painted}");

        window.click("code-view-mode", cx);
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all("name,value\nafter,immediate\n", window, cx);
        });
        window.click("preview-view-mode", cx);
        assert_eq!(
            wb.read(cx).active_preview_source(),
            Some("name,value\nafter,immediate\n")
        );
    })
    .unwrap();

    for theme in [THEME_OXIDE_LIGHT, THEME_SYSTEM, THEME_OXIDE_DARK] {
        cx.update_window(handle, |_, window, cx| {
            apply_theme(
                Appearance {
                    theme_name: theme.to_string(),
                    ..Default::default()
                },
                cx,
            );
            window.render_frame(cx);
            assert!(window.try_find("delimited-table-preview").is_some());
            assert!(window.try_find("delimited-table-header").is_some());
            let painted = gpui_kit::base::test_support::texts(window)
                .iter()
                .map(|text| text.text())
                .collect::<Vec<_>>()
                .join("\n");
            assert!(painted.contains("after"), "{painted}");
            assert!(painted.contains("immediate"), "{painted}");
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn code_workbench_markdown_defaults_to_preview_and_preserves_mode_per_tab(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-modes");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("README.md"),
        "---\ntitle: Architecture\n---\n# Overview\n",
    )
    .expect("write README");
    std::fs::write(repo_dir.join("notes.markdown"), "# Notes\n").expect("write notes");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write Rust file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), false, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
        assert!(window.try_find("markdown-preview").is_some());
        assert!(window.try_find("code-editor-view").is_none());
        assert!(window.try_find("code-view-mode").is_some());
        assert!(window.try_find("preview-view-mode").is_some());
        assert!(window.try_find("split-view-mode").is_none());
        assert_eq!(
            window.find("markdown-frontmatter").label(),
            Some("title: Architecture")
        );

        window.click("code-view-mode", cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Code));
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("markdown-preview").is_none());

        wb.update(cx, |view, cx| {
            view.open_file("notes.markdown".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Code));

        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Code));
        assert!(window.try_find("code-view-mode").is_none());
        assert!(window.try_find("preview-view-mode").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_standalone_mermaid_supports_modes_and_native_inspection(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("mermaid-controls");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let source = "flowchart LR\n  Start([Ready]) -.-> Store[(Database)]\n";
    std::fs::write(repo_dir.join("diagram.mmd"), source).expect("write Mermaid");
    std::fs::write(
        repo_dir.join("other.mermaid"),
        "stateDiagram-v2\n  state \"Idle\" as Waiting\n  [*] --> Waiting\n",
    )
    .expect("write second Mermaid");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1100., 750., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("diagram.mmd".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
        assert!(window.try_find("mermaid-image-preview").is_some());
        assert!(window.try_find("mermaid-image-error").is_none());
        assert!(window.try_find("code-editor-view").is_none());
        assert!(
            window
                .find("mermaid-image-status")
                .label()
                .unwrap_or("")
                .starts_with("Mermaid · ")
        );
        window.click("image-zoom-in", cx);
        assert!(
            window
                .find("mermaid-image-status")
                .label()
                .unwrap_or("")
                .ends_with("· 125%")
        );
        window.click("image-zoom-100", cx);
        assert!(window.try_find("image-backdrop-checkerboard").is_none());
        assert!(window.try_find("image-backdrop-light").is_none());
        assert!(window.try_find("image-backdrop-dark").is_none());
        let expected_backdrop = if OxideTheme::read(cx).palette.is_dark {
            "Image viewport · Dark backdrop"
        } else {
            "Image viewport · Light backdrop"
        };
        assert_eq!(
            window.find("image-inspection-viewport").label(),
            Some(expected_backdrop)
        );

        window.click("code-view-mode", cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Code));
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("mermaid-image-preview").is_none());
        window.click("preview-view-mode", cx);
        assert!(window.try_find("mermaid-image-preview").is_some());
        wb.update(cx, |view, cx| view.set_maximized_code(true, cx));
        window.render_frame(cx);
        window.click("split-view-mode", cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Split));
        assert!(window.try_find("mermaid-split").is_some());
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("mermaid-image-preview").is_some());
        wb.update(cx, |view, cx| view.set_maximized_code(false, cx));
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
        assert!(window.try_find("mermaid-split").is_none());

        wb.update(cx, |view, cx| {
            view.open_file("other.mermaid".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_path(), Some("other.mermaid"));
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
        assert!(window.try_find("mermaid-image-preview").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_standalone_mermaid_live_edits_errors_and_theme_updates(cx: &mut TestAppContext) {
    use oxide_app_lib::theme::{Appearance, THEME_SYSTEM, apply_theme};

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("mermaid-live");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let source = "flowchart LR\n  A[Before] --> B[State]\n";
    std::fs::write(repo_dir.join("live.mermaid"), source).expect("write Mermaid");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1100., 750., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("live.mermaid".to_string(), true, window, cx);
            view.set_maximized_code(true, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    let invalid = "flowchart LR\n  A[broken --> B\n";
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("split-view-mode", cx);
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all(invalid.to_string(), window, cx);
        });
        assert_eq!(wb.read(cx).active_preview_source(), Some(source));
    })
    .unwrap();
    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_preview_source(), Some(invalid));
        assert!(wb.read(cx).is_active_dirty());
        assert!(
            window
                .find("mermaid-image-error")
                .label()
                .unwrap_or("")
                .contains("Mermaid syntax is incomplete")
        );
        assert_eq!(
            window.find("mermaid-source").label(),
            Some(format!("Mermaid source\n{invalid}").as_str())
        );
        assert!(window.try_find("code-editor-view").is_some());
    })
    .unwrap();

    let unsupported = "madeUpDiagram\n  A --> B\n";
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all(unsupported.to_string(), window, cx);
        });
    })
    .unwrap();
    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .find("mermaid-image-error")
                .label()
                .unwrap_or("")
                .contains("unknown or missing Mermaid diagram header")
        );
        assert_eq!(
            window.find("mermaid-source").label(),
            Some(format!("Mermaid source\n{unsupported}").as_str())
        );
    })
    .unwrap();

    let recovered = "stateDiagram-v2\n  state \"At a prompt\" as AtPrompt\n  [*] --> AtPrompt\n";
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all(recovered.to_string(), window, cx);
        });
    })
    .unwrap();
    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();

    for theme in [THEME_OXIDE_LIGHT, THEME_SYSTEM, THEME_OXIDE_DARK] {
        cx.update_window(handle, |_, _, cx| {
            apply_theme(
                Appearance {
                    theme_name: theme.to_string(),
                    ..Default::default()
                },
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            let expected_label = if OxideTheme::read(cx).palette.is_dark {
                "Mermaid preview · Dark theme"
            } else {
                "Mermaid preview · Light theme"
            };
            window.render_frame(cx);
            assert_eq!(wb.read(cx).active_preview_source(), Some(recovered));
            assert!(window.try_find("mermaid-image-error").is_none());
            assert_eq!(
                window.find("mermaid-image-preview").label(),
                Some(expected_label)
            );
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn code_workbench_markdown_mermaid_renders_inline_opens_lightbox_and_recovers_errors(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-mermaid");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let flowchart = "flowchart LR\n  subgraph App[\"Oxide app\"]\n    Start([Ready<br/>to render])\n  end\n  Start -.-> Store[(Database)]\n";
    let state = "stateDiagram-v2\n  state \"At a prompt\" as AtPrompt\n  state \"Running\" as Running\n  [*] --> AtPrompt\n  AtPrompt --> Running: Enter\n  Running --> AtPrompt: end marker\n";
    let source = format!(
        "# Diagrams\n\n```mermaid\n{flowchart}```\n\nBetween\n\n```mermaid\n{state}```\n\n```mermaid\nflowchart LR\n  A[unterminated --> B\n```\n\nAfter\n"
    );
    std::fs::write(repo_dir.join("diagrams.md"), &source).expect("write Markdown");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1200., 850., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("diagrams.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("markdown-preview").is_some());
        let diagrams = window.find_all_by_label("Mermaid diagram · Dark theme");
        assert_eq!(diagrams.len(), 2);
        assert!(
            diagrams
                .iter()
                .all(|diagram| diagram.role() == Some(gpui_kit::Role::Button))
        );
        let error = window
            .elements()
            .into_iter()
            .find(|target| {
                target
                    .label()
                    .is_some_and(|label| label.starts_with("Mermaid preview unavailable."))
            })
            .expect("invalid Mermaid error");
        assert!(
            error
                .label()
                .unwrap_or("")
                .contains("Mermaid syntax is incomplete")
        );
        assert!(
            window
                .find_by_label("Mermaid source\nflowchart LR\n  A[unterminated --> B")
                .label()
                .unwrap_or("")
                .contains("A[unterminated --> B")
        );

        let first_diagram = diagrams[0].path().last().expect("diagram ID").clone();
        window.click(first_diagram, cx);
        assert!(window.try_find("github-image-lightbox").is_some());
        window.click("lightbox-zoom-in", cx);
        assert_eq!(window.find("lightbox-zoom-readout").label(), Some("125%"));
        window.click("lightbox-close", cx);
        assert!(window.try_find("github-image-lightbox").is_none());
    })
    .unwrap();

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all(
                source.replace("A[unterminated --> B", "A[Recovered] --> B"),
                window,
                cx,
            );
        });
        window.click("code-view-mode", cx);
        window.click("preview-view-mode", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.elements().into_iter().any(|target| {
            target
                .label()
                .is_some_and(|label| label.starts_with("Mermaid preview unavailable."))
        }));
        assert_eq!(
            window
                .find_all_by_label("Mermaid diagram · Dark theme")
                .len(),
            3
        );
    })
    .unwrap();

    for (theme, expected_label) in [
        (THEME_OXIDE_LIGHT, "Mermaid diagram · Light theme"),
        (THEME_OXIDE_DARK, "Mermaid diagram · Dark theme"),
    ] {
        cx.update_window(handle, |_, _, cx| {
            oxide_app_lib::theme::apply_theme(
                oxide_app_lib::theme::Appearance {
                    theme_name: theme.to_string(),
                    ..Default::default()
                },
                cx,
            );
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(window.find_all_by_label(expected_label).len(), 3);
        })
        .unwrap();
    }
}

#[gpui_kit::test]
fn code_workbench_markdown_loads_local_raster_and_svg_and_opens_lightbox(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-local-images");
    std::fs::create_dir_all(repo_dir.join("docs/guide")).expect("create guide");
    std::fs::create_dir_all(repo_dir.join("docs/assets")).expect("create assets");
    std::fs::write(
        repo_dir.join("docs/assets/pixel one.png"),
        synthetic_raster_bytes(image::ImageFormat::Png),
    )
    .expect("write PNG");
    std::fs::write(
        repo_dir.join("docs/guide/vector.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="3" viewBox="0 0 2 3"><rect width="2" height="3" fill="red"/></svg>"#,
    )
    .expect("write SVG");
    std::fs::write(
        repo_dir.join("docs/guide/large.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 824 824"><rect width="824" height="824" fill="blue"/></svg>"#,
    )
    .expect("write large SVG");
    std::fs::write(
        repo_dir.join("docs/guide/README.md"),
        "![Pixel](../assets/pixel%20one.png?raw=1#preview)\n\n<img src=\"./vector.svg\" alt=\"Vector\">\n\n<img src=\"./large.svg\" width=\"128\" height=\"128\" alt=\"Large Vector\">\n",
    )
    .expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("docs/guide/README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let raster = "markdown-local-image:../assets/pixel%20one.png?raw=1#preview:0";
        let vector = "markdown-local-image:./vector.svg:0";
        assert!(window.find(raster).visible());
        assert!(window.find(vector).visible());
        assert_eq!(window.find(raster).role(), Some(gpui_kit::Role::Button));
        assert_eq!(window.find(vector).role(), Some(gpui_kit::Role::Button));
        window.click(raster, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("github-image-lightbox").is_some());
        assert_eq!(window.find("lightbox-zoom-readout").label(), Some("100%"));
        window.click("lightbox-close", cx);
        assert!(window.try_find("github-image-lightbox").is_none());

        let large = "markdown-local-image:./large.svg:0";
        window.click(large, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert!(window.try_find("github-image-lightbox").is_some());
        let zoom_pct = window
            .find("lightbox-zoom-readout")
            .label()
            .and_then(|label| label.strip_suffix('%'))
            .and_then(|value| value.parse::<u32>().ok())
            .expect("lightbox zoom percentage");
        assert!(
            zoom_pct < 100,
            "expected 824x824 SVG to fit below 100%, got {zoom_pct}%"
        );
        let viewport_bounds = window.find("lightbox-inspection-viewport").bounds();
        let content_bounds = window.find("lightbox-inspection-content").bounds();
        assert!(
            content_bounds.size.width <= viewport_bounds.size.width
                && content_bounds.size.height <= viewport_bounds.size.height,
            "expected fitted SVG {content_bounds:?} to fit inside viewport {viewport_bounds:?}"
        );
        window.click("lightbox-close", cx);
        assert!(window.try_find("github-image-lightbox").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_markdown_local_image_failures_have_safe_fallbacks(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-image-failures");
    std::fs::create_dir_all(&repo_dir).expect("create repo");
    std::fs::write(repo_dir.join("corrupt.png"), b"not a PNG").expect("write corrupt image");
    std::fs::write(repo_dir.join("broken.svg"), "<svg").expect("write corrupt SVG");
    let oversized = std::fs::File::create(repo_dir.join("oversize.png")).expect("create oversized");
    oversized
        .set_len(MAX_MEDIA_BYTES + 1)
        .expect("size oversized image");
    std::fs::write(
        temp.path().join("outside.png"),
        synthetic_raster_bytes(image::ImageFormat::Png),
    )
    .expect("write outside image");
    std::fs::write(
        repo_dir.join("README.md"),
        "![Missing](missing.png)\n\n![Corrupt](corrupt.png)\n\n![Oversize](oversize.png)\n\n![Escape](../outside.png)\n\n![Absolute](/etc/passwd)\n\n![Broken SVG](broken.svg)\n",
    )
    .expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        for source in [
            "missing.png",
            "corrupt.png",
            "oversize.png",
            "../outside.png",
            "/etc/passwd",
            "broken.svg",
        ] {
            let fallback = format!("markdown-local-image-fallback:{source}:0");
            assert!(
                window
                    .find(gpui_kit::SharedString::from(fallback.clone()))
                    .visible(),
                "{fallback}"
            );
            assert!(
                window
                    .try_find(gpui_kit::SharedString::from(format!(
                        "markdown-local-image:{source}:0"
                    )))
                    .is_none(),
                "{source} must not render as loaded"
            );
        }
        assert!(
            window
                .find("markdown-local-image-fallback:oversize.png:0")
                .label()
                .is_some_and(|label| label.contains("too large"))
        );
        assert!(
            window
                .find("markdown-local-image-fallback:broken.svg:0")
                .label()
                .is_some_and(|label| label.contains("corrupted"))
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_folder_markdown_local_images_update_live_in_split(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let folder = temp.path().join("projectless-images");
    std::fs::create_dir_all(&folder).expect("create folder");
    std::fs::write(
        folder.join("before.png"),
        synthetic_raster_bytes(image::ImageFormat::Png),
    )
    .expect("write PNG");
    std::fs::write(
        folder.join("after.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="5"><rect width="4" height="5" fill="blue"/></svg>"#,
    )
    .expect("write SVG");
    std::fs::write(folder.join("README.md"), "![Before](./before.png)\n").expect("write README");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let root = folder.to_string_lossy().into_owned();
    let (handle, wb) = open_test_window(cx, 1100., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new_folder(root, Rc::new(|_, _| {}), cx))
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
            view.set_maximized_code(true, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("markdown-local-image:./before.png:0").visible());
        window.click("split-view-mode", cx);
        assert!(window.try_find("markdown-split").is_some());
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all(
                "# Updated\n\n<img src=\"./after.svg\" alt=\"After\">\n",
                window,
                cx,
            );
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            wb.read(cx).active_preview_source(),
            Some("# Updated\n\n<img src=\"./after.svg\" alt=\"After\">\n")
        );
        assert!(window.find("markdown-local-image:./after.svg:0").visible());
        assert!(
            window
                .try_find("markdown-local-image:./before.png:0")
                .is_none()
        );
        assert!(window.try_find("markdown-split").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_markdown_uses_github_cache_and_chips_other_remote_images(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-remote-images");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let github_url = "https://raw.githubusercontent.com/getoxide/oxide/main/assets/preview.png";
    let external_url = "https://example.com/external.png";
    std::fs::write(
        repo_dir.join("README.md"),
        format!("![Cached]({github_url})\n\n![External]({external_url})\n"),
    )
    .expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let png = synthetic_raster_bytes(image::ImageFormat::Png);
    cx.update(|cx| {
        GithubImageCache::try_entity(cx)
            .expect("GitHub image cache")
            .update(cx, |cache, cx| {
                cache.record_fetched_entry(
                    github_url.to_string(),
                    Some((
                        Arc::new(GpuiImage::from_bytes(GpuiImageFormat::Png, png.clone())),
                        png.len(),
                        Some((2, 3)),
                    )),
                    cx,
                );
            });
    });
    let opened = Rc::new(RefCell::new(Vec::new()));
    let opened_by_handler = Rc::clone(&opened);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
                .with_external_link_handler(Rc::new(move |url, _, _| {
                    opened_by_handler.borrow_mut().push(url);
                }))
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cached_id = format!("markdown-remote-image:{github_url}-img-0");
        assert_eq!(
            window.find(cached_id.clone()).role(),
            Some(gpui_kit::Role::Button)
        );
        window.click(cached_id.clone(), cx);
        assert!(window.try_find("github-image-lightbox").is_some());
        window.click("lightbox-close", cx);

        for _ in 0..16 {
            if window.find(cached_id.clone()).focused() == Some(true) {
                break;
            }
            window.press("tab", cx);
        }
        assert_eq!(window.find(cached_id).focused(), Some(true));
        window.press("enter", cx);
        assert!(window.try_find("github-image-lightbox").is_some());
        window.click("lightbox-close", cx);

        let external_open = format!("markdown-remote-image:{external_url}-img-open-0");
        window.click(external_open, cx);
        assert_eq!(opened.borrow().as_slice(), &[external_url.to_string()]);
    })
    .unwrap();
}

#[gpui_kit::test]
fn markdown_comment_wide_image_hugs_aspect_ratio_without_vertical_letterboxing(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-wide-image");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let github_url = "https://raw.githubusercontent.com/getoxide/oxide/main/assets/wide.png";
    std::fs::write(
        repo_dir.join("README.md"),
        format!("![Wide]({github_url})\n"),
    )
    .expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let png = synthetic_raster_bytes(image::ImageFormat::Png);
    cx.update(|cx| {
        GithubImageCache::try_entity(cx)
            .expect("GitHub image cache")
            .update(cx, |cache, cx| {
                cache.record_fetched_entry(
                    github_url.to_string(),
                    Some((
                        Arc::new(GpuiImage::from_bytes(GpuiImageFormat::Png, png.clone())),
                        png.len(),
                        Some((1200, 300)),
                    )),
                    cx,
                );
            });
    });

    let (handle, wb) = open_test_window(cx, 540., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cached_id = format!("markdown-remote-image:{github_url}-img-0");
        let bounds = window.find(cached_id).bounds();
        assert!(
            bounds.size.width > px(300.) && bounds.size.width <= px(540.),
            "expected wide image to fit container width, got {:?}",
            bounds.size
        );
        assert!(
            bounds.size.height < px(160.),
            "expected 4:1 wide image height to hug its aspect ratio (~125px) instead of max_h 260px, got {:?}",
            bounds.size
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_shell_markdown_split_resizes_and_collapses_on_restore(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-split");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("README.md"), "# Resizable preview\n").expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    shell.update(window, |shell, cx| {
        shell.model().update(cx, |model, cx| {
            model.open_terminal(Some(project.id), cx);
        });
    });
    window.run_until_parked();
    let (code, model) = window.read_entity(&shell, |shell, _| {
        (
            shell
                .code_view_for_project(project.id)
                .expect("code view")
                .clone(),
            shell.model().clone(),
        )
    });
    window.update(|window, cx| {
        code.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("split-view-mode").is_none());
        assert!(window.try_find("workspace-terminal-half").is_some());
        assert!(window.try_find("workspace-code-half").is_some());
        model.update(cx, |model, cx| {
            model.toggle_maximize_half(Half::Code, cx);
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("code-breadcrumb-bar").is_none());
        assert!(window.try_find("split-view-mode").is_some());
        window.click("split-view-mode", cx);
        assert_eq!(code.read(cx).active_view_mode(), Some(FileViewMode::Split));
        assert!(window.try_find("code-breadcrumb-bar").is_none());
        assert!(window.try_find("markdown-split").is_some());
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("markdown-preview").is_some());
        assert!(window.try_find("workspace-terminal-half").is_none());
        assert!(window.try_find("workspace-code-half").is_some());
        // The only two visible centre columns are the same file's Code and Preview.
        assert!(window.try_find("code-editor-view").is_some());
        assert!(window.try_find("markdown-preview").is_some());

        let code_bounds = window.find("markdown-code-pane").bounds();
        let editor_bounds = window.find("code-editor-view").bounds();
        assert!(
            editor_bounds.size.height >= code_bounds.size.height - px(4.)
                && editor_bounds.size.height > px(200.),
            "split editor height {:?} must fill pane height {:?}",
            editor_bounds.size.height,
            code_bounds.size.height
        );
        let preview_bounds = window.find("markdown-preview-pane").bounds();
        assert!((code_bounds.size.width - preview_bounds.size.width).abs() < px(2.));
        let start = code_bounds.right();
        let y = code_bounds.center().y;
        window.pointer_down(point(start, y), MouseButton::Left, cx);
        window.pointer_move(point(start + px(80.), y), Some(MouseButton::Left), cx);
        window.pointer_up(point(start + px(80.), y), MouseButton::Left, cx);
        let resized_code = window.find("markdown-code-pane").bounds();
        assert!(resized_code.size.width > code_bounds.size.width + px(40.));

        let handle_pt = point(resized_code.right(), resized_code.center().y);
        for click_count in [1usize, 2usize] {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                    button: MouseButton::Left,
                    position: handle_pt,
                    modifiers: gpui_kit::Modifiers::none(),
                    click_count,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                    button: MouseButton::Left,
                    position: handle_pt,
                    modifiers: gpui_kit::Modifiers::none(),
                    click_count,
                }),
                cx,
            );
        }
        window.render_frame(cx);
        let reset_code = window.find("markdown-code-pane").bounds();
        let reset_preview = window.find("markdown-preview-pane").bounds();
        assert!(
            (reset_code.size.width - reset_preview.size.width).abs() < px(2.),
            "expected double-click on split handle to reset 50/50: code={:?}, preview={:?}",
            reset_code.size.width,
            reset_preview.size.width
        );

        model.update(cx, |model, cx| {
            model.toggle_maximize_half(Half::Code, cx);
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(
            code.read(cx).active_view_mode(),
            Some(FileViewMode::Preview)
        );
        assert!(window.try_find("markdown-split").is_none());
        assert!(window.try_find("code-editor-view").is_none());
        assert!(window.try_find("workspace-terminal-half").is_some());
        assert!(window.try_find("workspace-code-half").is_some());

        model.update(cx, |model, cx| {
            model.toggle_maximize_half(Half::Code, cx);
        });
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(code.read(cx).active_view_mode(), Some(FileViewMode::Split));
    });
}

#[gpui_kit::test]
fn code_workbench_markdown_live_edit_save_and_navigation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-live");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let file_path = repo_dir.join("README.md");
    std::fs::write(&file_path, "# Before\n").expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1100., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), false, window, cx);
            view.set_maximized_code(true, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("split-view-mode", cx);
        assert!(!wb.read(cx).active_tab_is_pinned());
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all("# After\n", window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(wb.read(cx).is_active_dirty());
        assert!(wb.read(cx).active_tab_is_pinned());
        assert!(window.try_find("code-save-btn").is_some());
        assert_eq!(wb.read(cx).active_preview_source(), Some("# Before\n"));
    })
    .unwrap();

    cx.background_executor
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_preview_source(), Some("# After\n"));
        window.click("code-save-btn", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&file_path).expect("read saved Markdown"),
        "# After\n"
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!wb.read(cx).is_active_dirty());
        window.click("split-view-mode", cx);
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |state, cx| {
            state.replace_all("# Immediate\n", window, cx);
        });
        window.click("preview-view-mode", cx);
        assert_eq!(wb.read(cx).active_preview_source(), Some("# Immediate\n"));
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));

        wb.update(cx, |view, cx| {
            view.go_to_line_1based(1, None, window, cx);
        });
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Code));
        window.render_frame(cx);
        assert!(window.try_find("code-editor-view").is_some());
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        assert!(editor.read(cx).focus_handle(cx).is_focused(window));
        window.click("preview-view-mode", cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "secondary-f");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Code));
        assert!(window.try_find("code-editor-view").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_markdown_links_open_files_external_flow_and_reject_escapes(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-links");
    std::fs::create_dir_all(repo_dir.join("docs")).expect("create docs");
    std::fs::write(repo_dir.join("docs/architecture.md"), "# Architecture\n")
        .expect("write target");
    std::fs::write(repo_dir.join("secret.md"), "secret\n").expect("write secret");
    std::fs::write(
        repo_dir.join("README.md"),
        "[Architecture](docs/architecture.md)\n\n[External](https://example.com/docs)\n\n[Escape](../secret.md)\n",
    )
    .expect("write README");
    std::fs::write(repo_dir.join("../secret.md"), "outside\n").expect("write outside file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let external_urls = Rc::new(RefCell::new(Vec::<String>::new()));
    let external_callback = Rc::clone(&external_urls);

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
                .with_external_link_handler(Rc::new(move |url, _, _| {
                    external_callback.borrow_mut().push(url);
                }))
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        let link = texts
            .iter()
            .find(|text| text.text() == "Architecture")
            .expect("painted relative link");
        let center = point(link.bounds().left() + px(4.), link.bounds().center().y);
        window.pointer_down(center, MouseButton::Left, cx);
        window.pointer_up(center, MouseButton::Left, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(
            wb.read(cx).active_path(),
            Some("docs/architecture.md"),
            "link error: {:?}; painted: {:?}",
            wb.read(cx).error_notice(),
            gpui_kit::base::test_support::texts(window)
                .iter()
                .map(|text| (text.text(), text.bounds()))
                .collect::<Vec<_>>()
        );
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        let link = texts
            .iter()
            .find(|text| text.text() == "External")
            .expect("painted external link");
        let center = point(link.bounds().left() + px(4.), link.bounds().center().y);
        window.pointer_down(center, MouseButton::Left, cx);
        window.pointer_up(center, MouseButton::Left, cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        external_urls.borrow().as_slice(),
        ["https://example.com/docs".to_string()]
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        let link = texts
            .iter()
            .find(|text| text.text() == "Escape")
            .expect("painted escaping link");
        let center = point(link.bounds().left() + px(4.), link.bounds().center().y);
        window.pointer_down(center, MouseButton::Left, cx);
        window.pointer_up(center, MouseButton::Left, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_path(), Some("README.md"));
        assert!(wb.read(cx).error_notice().is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_markdown_centered_links_anchors_and_shields_badges(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-badges-anchors");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("LICENSE"), "MIT License\n").expect("write LICENSE");
    std::fs::write(repo_dir.join("CONTRIBUTING.md"), "# Contributing\n")
        .expect("write CONTRIBUTING");
    let mut filler = String::new();
    for i in 0..40 {
        filler.push_str(&format!("Paragraph {i} filler text.\n\n"));
    }
    let badge_url = "https://img.shields.io/badge/license-MIT-blue.svg";
    std::fs::write(
        repo_dir.join("README.md"),
        format!(
            "<p align=\"center\">\n  <a href=\"LICENSE\"><img alt=\"License: MIT\" src=\"{badge_url}\" /></a>\n</p>\n\n<p align=\"center\">\n  <a href=\"#install\">Install</a> · <a href=\"CONTRIBUTING.md\">Contributing</a>\n</p>\n\n{filler}## Install\n\nDownload here.\n"
        ),
    )
    .expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 900., 500., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let painted = gpui_kit::base::test_support::texts(window)
            .iter()
            .map(|text| text.text())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(!painted.contains("Open image"));

        let badge_id = format!("markdown-shields-badge:{badge_url}:0");
        assert!(window.try_find(badge_id.clone()).is_some());
        window.click(badge_id, cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        assert_eq!(wb.read(cx).active_path(), Some("LICENSE"));
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let contrib = gpui_kit::base::test_support::snapshots(window)
            .into_iter()
            .find(|s| s.label() == Some("Contributing"))
            .expect("nav Contributing link")
            .bounds()
            .center();
        window.pointer_down(contrib, MouseButton::Left, cx);
        window.pointer_up(contrib, MouseButton::Left, cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        assert_eq!(wb.read(cx).active_path(), Some("CONTRIBUTING.md"));
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let install_heading_before = gpui_kit::base::test_support::texts(window)
            .iter()
            .filter(|t| t.text() == "Install")
            .max_by(|a, b| f32::from(a.bounds().top()).total_cmp(&f32::from(b.bounds().top())))
            .expect("Install heading")
            .bounds()
            .top();
        let nav_install = gpui_kit::base::test_support::snapshots(window)
            .into_iter()
            .find(|s| s.label() == Some("Install"))
            .expect("nav Install link")
            .bounds()
            .center();
        window.pointer_down(nav_install, MouseButton::Left, cx);
        window.pointer_up(nav_install, MouseButton::Left, cx);
        for _ in 0..3 {
            window.render_frame(cx);
        }

        let install_heading_after = gpui_kit::base::test_support::texts(window)
            .iter()
            .filter(|t| t.text() == "Install")
            .max_by(|a, b| f32::from(a.bounds().top()).total_cmp(&f32::from(b.bounds().top())))
            .expect("Install heading after scroll")
            .bounds()
            .top();
        assert!(
            install_heading_after < install_heading_before - px(100.),
            "expected #install anchor to scroll heading up: before={install_heading_before:?}, after={install_heading_after:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_editor_middle_click_autoscroll_vertical_and_horizontal(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("editor-middle-scroll");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let long_segment = "long_identifier_".repeat(20);
    let mut body = format!("let first = \"{long_segment}\";\n");
    for i in 0..90 {
        body.push_str(&format!("let line_{i} = \"{long_segment}\";\n"));
    }
    std::fs::write(repo_dir.join("main.rs"), body).expect("write main.rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 700., 450., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor_bounds = window.find("code-editor-view").bounds();
        let origin = editor_bounds.center();
        window.pointer_down(origin, MouseButton::Middle, cx);
        window.pointer_move(
            point(origin.x + px(90.), origin.y + px(90.)),
            Some(MouseButton::Middle),
            cx,
        );
        for frame in 0..6 {
            let ran = window.simulate_next_frame(cx);
            assert!(
                ran > 0,
                "expected code middle-scroll frame {frame} to be scheduled"
            );
            window.render_frame(cx);
        }
        window.pointer_up(
            point(origin.x + px(90.), origin.y + px(90.)),
            MouseButton::Middle,
            cx,
        );
        let offset = wb
            .read(cx)
            .active_editor_state()
            .expect("editor state")
            .read(cx)
            .scroll_offset();
        assert!(
            offset.y < px(-10.) && offset.x < px(-10.),
            "expected editor middle-click autoscroll in both axes: {offset:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_markdown_middle_click_autoscroll(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-middle-scroll");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let mut body = String::from("# Top\n\n");
    for i in 0..60 {
        body.push_str(&format!("Line {i} of long markdown content.\n\n"));
    }
    std::fs::write(repo_dir.join("README.md"), body).expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 900., 500., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let initial_top = gpui_kit::base::test_support::texts(window)
            .iter()
            .find(|t| t.text() == "Top")
            .expect("Top heading")
            .bounds()
            .top();
        let viewport = window.find("markdown-preview").bounds();
        let origin = viewport.center();
        window.pointer_down(origin, MouseButton::Middle, cx);
        window.pointer_move(
            point(origin.x, origin.y + px(80.)),
            Some(MouseButton::Middle),
            cx,
        );
        for _ in 0..4 {
            window.render_frame(cx);
        }
        window.pointer_up(
            point(origin.x, origin.y + px(80.)),
            MouseButton::Middle,
            cx,
        );
        let after_top = gpui_kit::base::test_support::texts(window)
            .iter()
            .find(|t| t.text() == "Top")
            .map(|t| t.bounds().top());
        if let Some(after_top) = after_top {
            assert!(
                after_top < initial_top - px(10.),
                "expected middle-click autoscroll to scroll content up: initial={initial_top:?}, after={after_top:?}"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_preview_keyboard_navigation_pageup_pagedown_home_end(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("preview-key-nav");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let mut md = String::from("# Top\n\n");
    for i in 0..80 {
        md.push_str(&format!("Paragraph {i} of long markdown preview.\n\n"));
    }
    md.push_str("## Bottom\n\nEnd of file.\n");
    std::fs::write(repo_dir.join("README.md"), md).expect("write README");

    let mut csv = String::from("id,name\n");
    for i in 0..100 {
        csv.push_str(&format!("{i},row-{i}\n"));
    }
    std::fs::write(repo_dir.join("data.csv"), csv).expect("write data.csv");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 900., 500., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    let settle_smooth_scroll = |cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle| {
        for _ in 0..30 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(16));
            let ran = cx
                .update_window(handle, |_, win, cx| {
                    let count = win.simulate_next_frame(cx);
                    if count > 0 {
                        win.render_frame(cx);
                    }
                    count
                })
                .unwrap();
            if ran == 0 {
                break;
            }
        }
    };

    let md_top = |win: &mut Window| -> Option<gpui_kit::Pixels> {
        gpui_kit::base::test_support::texts(win)
            .iter()
            .find(|t| t.text() == "Top")
            .map(|t| t.bounds().top())
    };
    let mut initial_top = px(0.);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        initial_top = md_top(win).expect("Top heading");
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "pagedown");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(16));
    cx.update_window(handle, |_, win, cx| {
        assert!(win.simulate_next_frame(cx) > 0);
        win.render_frame(cx);
        let first_step = md_top(win).expect("Top heading on first smooth frame");
        assert!(
            first_step < initial_top && first_step > initial_top - px(300.),
            "expected partial smooth step on first frame: initial={initial_top:?}, first_step={first_step:?}"
        );
    })
    .unwrap();
    settle_smooth_scroll(cx, handle);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let after_pgdn = md_top(win);
        assert!(
            after_pgdn.is_none_or(|y| y < initial_top - px(100.)),
            "expected pagedown to scroll markdown: initial={initial_top:?}, after={after_pgdn:?}"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "pageup");
    settle_smooth_scroll(cx, handle);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let after_pgup = md_top(win).expect("Top heading after pageup");
        assert!(
            (f32::from(after_pgup) - f32::from(initial_top)).abs() < 20.,
            "expected pageup to return near top: initial={initial_top:?}, after={after_pgup:?}"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "end");
    settle_smooth_scroll(cx, handle);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let after_end = md_top(win);
        assert!(
            after_end.is_none_or(|y| y < initial_top - px(500.)),
            "expected end key to scroll Top far up: initial={initial_top:?}, after={after_end:?}"
        );
        let bottom_top = gpui_kit::base::test_support::texts(win)
            .iter()
            .find(|t| t.text() == "Bottom")
            .map(|t| t.bounds().top());
        assert!(
            bottom_top.is_some_and(|y| y < px(500.)),
            "expected end key to bring Bottom heading into viewport: {bottom_top:?}"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "home");
    settle_smooth_scroll(cx, handle);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let after_home = md_top(win).expect("Top heading after home");
        assert!(
            (f32::from(after_home) - f32::from(initial_top)).abs() < 2.,
            "expected home to return to top: initial={initial_top:?}, after={after_home:?}"
        );
    })
    .unwrap();

    // Split mode: when editor has focus, PageDown should not scroll the Markdown preview;
    // after clicking the preview, PageDown scrolls it.
    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.set_maximized_code(true, cx);
            view.set_active_view_mode(FileViewMode::Split, win, cx);
        });
        win.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "pagedown");
    settle_smooth_scroll(cx, handle);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let split_top_while_editor_focused = md_top(win).expect("Top heading in split");
        assert!(
            (f32::from(split_top_while_editor_focused) - f32::from(initial_top)).abs() < 2.,
            "expected editor-focused pagedown not to scroll markdown preview"
        );
        let preview_pt = win.find("markdown-preview").bounds().center();
        win.pointer_down(preview_pt, MouseButton::Left, cx);
        win.pointer_up(preview_pt, MouseButton::Left, cx);
        win.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "pagedown");
    settle_smooth_scroll(cx, handle);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let split_top_after_click = md_top(win);
        assert!(
            split_top_after_click.is_none_or(|y| y < initial_top - px(100.)),
            "expected preview-focused pagedown in split to scroll markdown: after={split_top_after_click:?}"
        );
    })
    .unwrap();

    // Delimited CSV preview keyboard navigation.
    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("data.csv".to_string(), true, win, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    let mut header_initial = px(0.);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        header_initial = win.find("delimited-table-header").bounds().top();
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "pagedown");
    settle_smooth_scroll(cx, handle);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let after_pgdn = win.find("delimited-table-header").bounds().top();
        assert!(
            after_pgdn < header_initial - px(100.),
            "expected pagedown to scroll CSV preview: initial={header_initial:?}, after={after_pgdn:?}"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "end");
    settle_smooth_scroll(cx, handle);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let after_end = win.find("delimited-table-header").bounds().top();
        assert!(
            after_end < header_initial - px(500.),
            "expected end to scroll CSV preview to bottom: after={after_end:?}"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "home");
    settle_smooth_scroll(cx, handle);
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let after_home = win.find("delimited-table-header").bounds().top();
        assert!(
            (f32::from(after_home) - f32::from(header_initial)).abs() < 2.,
            "expected home to return CSV preview to top: initial={header_initial:?}, after={after_home:?}"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_markdown_gfm_frontmatter_and_live_theme_changes(cx: &mut TestAppContext) {
    use oxide_app_lib::theme::{Appearance, THEME_SYSTEM, apply_theme};

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-gfm");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("README.md"),
        "---\ntitle: GFM guide\n---\n# Heading\n\n| Name | Value |\n| --- | --- |\n| Cell A | Cell B |\n\n```rust\nfn main() {}\n```\n\n- [x] Completed task\n\n> Quoted text\n\n> [!NOTE]\n> Callout body\n\nFootnote.[^1]\n\n[^1]: Footnote text\n",
    )
    .expect("write GFM README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 750., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    for theme in [THEME_OXIDE_LIGHT, THEME_SYSTEM, THEME_OXIDE_DARK] {
        cx.update_window(handle, |_, window, cx| {
            apply_theme(
                Appearance {
                    theme_name: theme.to_string(),
                    ..Default::default()
                },
                cx,
            );
            window.render_frame(cx);
            assert_eq!(wb.read(cx).active_path(), Some("README.md"));
            assert!(window.try_find("markdown-preview").is_some());
            assert_eq!(
                window.find("markdown-frontmatter").label(),
                Some("title: GFM guide")
            );
            let painted = gpui_kit::base::test_support::texts(window)
                .iter()
                .map(|text| text.text())
                .collect::<Vec<_>>()
                .join("\n");
            for expected in [
                "Heading",
                "Cell A",
                "Cell B",
                "fn main() {}",
                "Completed task",
                "Quoted text",
                "Callout body",
                "Footnote text",
            ] {
                assert!(
                    painted.contains(expected),
                    "missing {expected:?} in {painted}"
                );
            }
            assert!(!painted.contains("[!NOTE]"));
            assert!(!painted.contains("title: GFM guide\n---"));
            assert!(window.try_find("code-indentation-btn").is_none());
            assert!(window.try_find("code-encoding-label").is_none());
            assert!(window.try_find("code-line-ending-label").is_none());
        })
        .unwrap();
    }

    cx.update_window(handle, |_, window, cx| {
        window.click("code-view-mode", cx);
        window.render_frame(cx);
        assert!(window.try_find("code-indentation-btn").is_some());
        assert!(window.try_find("code-encoding-label").is_some());
        assert!(window.try_find("code-line-ending-label").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_folder_markdown_relative_link_opens_inside_folder(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let folder = temp.path().join("projectless");
    std::fs::create_dir_all(folder.join("docs")).expect("create docs");
    std::fs::write(folder.join("docs/target.mkd"), "# Target\n").expect("write target");
    std::fs::write(folder.join("README.mdown"), "[Target](docs/target.mkd)\n")
        .expect("write README");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let root = folder.to_string_lossy().into_owned();
    let (handle, wb) = open_test_window(cx, 900., 650., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new_folder(root, Rc::new(|_, _| {}), cx))
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.mdown".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        let link = texts
            .iter()
            .find(|text| text.text() == "Target")
            .expect("painted projectless link");
        let point = point(link.bounds().left() + px(4.), link.bounds().center().y);
        window.pointer_down(point, MouseButton::Left, cx);
        window.pointer_up(point, MouseButton::Left, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, _, cx| {
        assert_eq!(wb.read(cx).active_path(), Some("docs/target.mkd"));
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_markdown_preview_shortcuts(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-shortcuts");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("README.md"), "# Shortcuts\n").expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("preview-view-mode", cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "shift-secondary-v");
    cx.update_window(handle, |_, _, cx| {
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Code));
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "shift-secondary-v");
    cx.update_window(handle, |_, _, cx| {
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "alt-secondary-v");
    cx.update_window(handle, |_, window, cx| {
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
        wb.update(cx, |view, cx| view.set_maximized_code(true, cx));
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "alt-secondary-v");
    cx.update_window(handle, |_, _, cx| {
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Split));
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "alt-secondary-v");
    cx.update_window(handle, |_, _, cx| {
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Preview));
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_shell_markdown_external_link_uses_confirmation_flow(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-external-shell");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("README.md"),
        "[External](https://example.com/docs)\n",
    )
    .expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.update(|cx| {
        shell.update(cx, |shell, cx| {
            shell.model().update(cx, |model, cx| {
                model.open_terminal(Some(project.id), cx);
            });
        });
    });
    cx.run_until_parked();
    let code = cx.update(|cx| {
        shell
            .read(cx)
            .code_view_for_project(project.id)
            .expect("code view")
            .clone()
    });
    cx.update_window(handle, |_, window, cx| {
        code.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let texts = gpui_kit::base::test_support::texts(window);
        let link = texts
            .iter()
            .find(|text| text.text() == "External")
            .expect("painted WorkspaceShell external link");
        let point = point(link.bounds().left() + px(4.), link.bounds().center().y);
        window.pointer_down(point, MouseButton::Left, cx);
        window.pointer_up(point, MouseButton::Left, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        assert!(window.has_active_dialog(cx));
    })
    .unwrap();
}

#[gpui_kit::test]
fn markdown_preview_shortcuts_respect_terminal_priority(cx: &mut TestAppContext) {
    for (id, label) in [
        (ShortcutActionId::TogglePreview, "Toggle preview"),
        (ShortcutActionId::ToggleSplitPreview, "Toggle split preview"),
    ] {
        let spec = SHORTCUT_SPECS
            .iter()
            .find(|spec| spec.id == id)
            .expect("preview shortcut spec");
        assert_eq!(spec.category, ShortcutCategory::Code);
        assert_eq!(spec.label, label);
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("markdown-terminal-priority");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("README.md"), "# Terminal priority\n").expect("write README");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |shell, cx| {
        shell.model().update(cx, |model, cx| {
            model.open_terminal(Some(project.id), cx);
            model.selected_tab_id.expect("selected Terminal")
        })
    });
    window.run_until_parked();
    let code = window.read_entity(&shell, |shell, _| {
        shell
            .code_view_for_project(project.id)
            .expect("code view")
            .clone()
    });
    window.update(|window, cx| {
        code.update(cx, |view, cx| {
            view.open_file("README.md".to_string(), true, window, cx);
        });
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
    });
    window.run_until_parked();
    window.simulate_keystrokes("shift-secondary-v");
    window.simulate_keystrokes("alt-secondary-v");
    window.run_until_parked();
    window.read_entity(&code, |view, _| {
        assert_eq!(view.active_view_mode(), Some(FileViewMode::Preview));
    });
}

#[gpui_kit::test]
fn opening_lsp_file_in_untrusted_project_prompts_once_and_respects_restricted_mode(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::WindowExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("untrusted-rs");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");
    std::fs::write(repo_dir.join("lib.rs"), "pub fn lib() {}\n").expect("write lib.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    assert_eq!(
        core.project_trust_state(project.id).unwrap(),
        oxide_core::ProjectTrustState::Undecided
    );

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path.clone());
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "opening an LSP-supported file in an undecided project must open the trust dialog"
        );
        // Simulate choosing Restricted Mode and closing the dialog.
        wb.update(cx, |view, cx| {
            view.restrict_project(cx);
        });
        window.close_dialog(cx);
    })
    .unwrap();
    cx.run_until_parked();

    assert_eq!(
        core.project_trust_state(project.id).unwrap(),
        oxide_core::ProjectTrustState::Restricted
    );

    // Opening another LSP-supported file in Restricted Mode must not re-open the dialog.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("lib.rs".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !window.has_active_dialog(cx),
            "Restricted Mode must not re-prompt on subsequent file opens"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn context_menu_item_renders_and_dispatches_click(cx: &mut TestAppContext) {
    use std::cell::Cell;

    struct MenuHost {
        menu: Entity<PopupMenu>,
    }

    impl Render for MenuHost {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().items_start().child(self.menu.clone())
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    let clicked = Rc::new(Cell::new(0usize));
    let clicked_cb = Rc::clone(&clicked);

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, _) = open_test_window(cx, 400., 300., |window, cx| {
        let menu = PopupMenu::build(window, cx, |menu, _, _| {
            menu.item(context_menu_item(
                "ctx-test-rename",
                "Rename",
                None,
                true,
                move |_, _, _| {
                    clicked_cb.set(clicked_cb.get() + 1);
                },
            ))
            .item(context_menu_item(
                "ctx-test-new",
                "New terminal here",
                Some(IconName::Plus),
                true,
                |_, _, _| {},
            ))
        });
        cx.new(|_| MenuHost { menu })
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let item_bounds = window
            .try_find("ctx-test-rename")
            .expect("context menu item rendered")
            .bounds();
        let other_bounds = window
            .try_find("ctx-test-new")
            .expect("second context menu item rendered")
            .bounds();
        assert_eq!(item_bounds.size.width, other_bounds.size.width);
        let center = item_bounds.center();
        window.pointer_down(center, MouseButton::Left, cx);
        window.pointer_up(center, MouseButton::Left, cx);
    })
    .unwrap();

    cx.run_until_parked();
    assert_eq!(clicked.get(), 1);
}

#[gpui_kit::test]
fn startup_check_runs_on_ready_and_leaves_normal_mode_alone(cx: &mut TestAppContext) {
    use std::cell::Cell;

    let normal_called = Rc::new(Cell::new(false));
    let normal_flag = Rc::clone(&normal_called);
    cx.update(|cx| {
        schedule_startup_check(false, cx, move || normal_flag.set(true));
    });
    cx.run_until_parked();
    assert!(!normal_called.get(), "disabled startup check must not run");

    let ready_called = Rc::new(Cell::new(false));
    let ready_flag = Rc::clone(&ready_called);

    cx.update(|cx| {
        schedule_startup_check(true, cx, move || ready_flag.set(true));
    });
    cx.run_until_parked();
    assert!(ready_called.get(), "enabled startup check must print ready");
}

#[gpui_kit::test]
fn github_issues_and_prs_loading_stale_flash_and_scroll_reset(cx: &mut TestAppContext) {
    use gpui_kit::{ScrollDelta, ScrollEvent, point};
    use std::path::Path;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let gh_fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
    for launcher in ["gh", "gh.cmd"] {
        std::fs::copy(gh_fixtures.join(launcher), bin_dir.join(launcher))
            .expect("copy fake gh launcher");
    }

    let barrier_issue_2 = bin_dir.join("barrier_issue_2");
    std::fs::write(&barrier_issue_2, "hold").expect("write barrier");

    let fake_gh_py = r#"#!/usr/bin/env python3
import json
import os
import sys
import time

here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]

long_body = "\n\n".join(
    f"Paragraph {i}: detailed issue description line for scroll testing."
    for i in range(1, 35)
)

issues = [
    {
        "number": 1,
        "title": "First long issue",
        "body": long_body,
        "state": "OPEN",
        "stateReason": "",
        "author": {"login": "alice"},
        "url": "https://github.com/fake/repo/issues/1",
        "createdAt": "2026-01-01T00:00:00Z",
        "comments": [{"id": "c1"}],
        "assignees": [{"login": "alice"}],
        "labels": [{"name": "bug", "color": "d73a4a"}],
    },
    {
        "number": 2,
        "title": "Second uncached issue",
        "body": "Second issue body loaded after barrier.",
        "state": "OPEN",
        "stateReason": "",
        "author": {"login": "bob"},
        "url": "https://github.com/fake/repo/issues/2",
        "createdAt": "2026-01-02T00:00:00Z",
        "comments": [],
        "assignees": [],
        "labels": [{"name": "ux", "color": "0e8a16"}],
    },
]

prs = [
    {
        "number": 10,
        "title": "First PR",
        "body": long_body,
        "url": "https://github.com/fake/repo/pull/10",
        "state": "OPEN",
        "isDraft": False,
        "baseRefName": "main",
        "headRefName": "feat/first",
        "headRefOid": "1111111",
        "author": {"login": "alice"},
        "createdAt": "2026-01-01T00:00:00Z",
        "additions": 10,
        "deletions": 2,
        "changedFiles": 1,
        "mergeStateStatus": "CLEAN",
        "reviewDecision": None,
        "statusCheckRollup": [],
        "reviews": [],
        "reviewRequests": [],
        "assignees": [],
        "labels": [],
        "comments": [],
    },
    {
        "number": 11,
        "title": "Second uncached PR",
        "body": "Second PR body.",
        "url": "https://github.com/fake/repo/pull/11",
        "state": "OPEN",
        "isDraft": True,
        "baseRefName": "main",
        "headRefName": "feat/second",
        "headRefOid": "2222222",
        "author": {"login": "bob"},
        "createdAt": "2026-01-02T00:00:00Z",
        "additions": 4,
        "deletions": 1,
        "changedFiles": 1,
        "mergeStateStatus": "CLEAN",
        "reviewDecision": None,
        "statusCheckRollup": [],
        "reviews": [],
        "reviewRequests": [],
        "assignees": [],
        "labels": [],
        "comments": [],
    },
]

if args[:2] == ["auth", "status"]:
    print("Logged in to github.com account fake (keyring)")
    sys.exit(0)
if args[:2] == ["repo", "view"]:
    print(json.dumps({
        "mergeCommitAllowed": True,
        "squashMergeAllowed": True,
        "rebaseMergeAllowed": True,
        "deleteBranchOnMerge": False,
        "defaultBranchRef": {"name": "main"},
    }))
    sys.exit(0)
if args[:2] == ["api", "user"]:
    print("me")
    sys.exit(0)
if args[:2] == ["api", "graphql"]:
    print(json.dumps({"data": {"repository": None}}))
    sys.exit(0)
if args[:2] == ["issue", "list"]:
    print(json.dumps(issues))
    sys.exit(0)
if args[:2] == ["issue", "view"]:
    num = int(args[2])
    if num == 2:
        barrier = os.path.join(here, "barrier_issue_2")
        deadline = time.monotonic() + 3.0
        while os.path.exists(barrier) and time.monotonic() < deadline:
            time.sleep(0.01)
    for item in issues:
        if item["number"] == num:
            print(json.dumps(item))
            sys.exit(0)
    sys.exit(1)
if args[:2] == ["pr", "list"]:
    print(json.dumps(prs))
    sys.exit(0)
if args[:2] == ["pr", "view"]:
    num = int(args[2])
    for item in prs:
        if item["number"] == num:
            print(json.dumps(item))
            sys.exit(0)
    sys.exit(1)
sys.exit(0)
"#;
    std::fs::write(bin_dir.join("gh.py"), fake_gh_py).expect("write fake gh.py");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    core.set_gh_search_path(Some(vec![bin_dir]));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 640., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.open_terminal(Some(project.id), cx);
        });
        window.click("titlebar-toggle-dock", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.run_until_parked();

    // Open Issue #1 and scroll it down.
    let initial_header_y = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("issues-list-skeleton").is_none());
            assert!(window.try_find("issue-row-1").is_some());
            assert!(window.try_find("issue-row-2").is_some());
            window.click("issue-row-1", cx);
            window.render_frame(cx);
            px(0.)
        })
        .unwrap();
    let _ = initial_header_y;

    cx.run_until_parked();

    let top_y_issue_1 = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("issue-detail-loaded").is_some());
            assert!(window.try_find("issue-detail-skeleton").is_none());
            let header = window
                .try_find("issue-detail-header-meta")
                .expect("issue 1 header meta");
            let top_y = header.bounds().top();
            window.click("issue-tab-description", cx);
            window.render_frame(cx);
            let body = window
                .try_find("issue-detail-description")
                .expect("issue 1 description");
            let body_y = body.bounds().top();
            window.dispatch_event(
                gpui_kit::PlatformInput::Scroll(ScrollEvent {
                    position: body.bounds().center(),
                    delta: ScrollDelta::Pixels(point(px(0.), px(-10.))),
                    ..Default::default()
                }),
                cx,
            );
            window.render_frame(cx);
            let scrolled_y = window
                .try_find("issue-detail-description")
                .expect("issue 1 description after scroll")
                .bounds()
                .top();
            assert!(
                scrolled_y < body_y,
                "expected issue 1 detail to scroll down (top {body_y:?} -> {scrolled_y:?})"
            );
            assert_eq!(
                window.find("issue-detail-header-meta").bounds().top(),
                top_y,
                "the header stays in place"
            );

            // Navigate back to list and click uncached Issue #2 (held by barrier).
            window.click("issue-detail-back", cx);
            window.render_frame(cx);
            window.click("issue-row-2", cx);
            window.render_frame(cx);

            // Immediately while Issue #2 is loading:
            // 1. Issue #1's description must NOT be displayed.
            // 2. Animated skeleton + Issue #2's list header metadata must be displayed.
            // 3. Scroll position must be reset to the top.
            assert!(window.try_find("issue-detail-loaded").is_none());
            assert!(window.try_find("issue-detail-description").is_none());
            assert!(window.try_find("issue-detail-skeleton").is_some());
            assert!(window.try_find("issue-detail-title").is_some());
            let loading_header_y = window
                .try_find("issue-detail-header-meta")
                .expect("issue 2 summary header meta")
                .bounds()
                .top();
            assert_eq!(loading_header_y, top_y);
            top_y
        })
        .unwrap();

    // Release barrier so Issue #2 finishes loading.
    std::fs::remove_file(&barrier_issue_2).expect("remove barrier");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("issue-detail-skeleton").is_none());
        assert!(window.try_find("issue-detail-loaded").is_some());
        assert_eq!(
            window
                .try_find("issue-detail-header-meta")
                .expect("issue 2 loaded header")
                .bounds()
                .top(),
            top_y_issue_1
        );

        // Return to list and click cached Issue #1: must render immediately without skeleton
        // and with scroll reset to top.
        window.click("issue-detail-back", cx);
        window.render_frame(cx);
        window.click("issue-row-1", cx);
        window.render_frame(cx);
        assert!(window.try_find("issue-detail-skeleton").is_none());
        assert!(window.try_find("issue-detail-loaded").is_some());
        assert_eq!(
            window
                .try_find("issue-detail-header-meta")
                .expect("cached issue 1 header")
                .bounds()
                .top(),
            top_y_issue_1
        );

        // Switch to PRs tab and verify PR list & detail rendering without static text.
        window.click("dock-tab-prs", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("prs-list-skeleton").is_none());
        assert!(window.try_find("pr-row-10").is_some());
        window.click("pr-row-10", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-detail-loaded").is_some());
        assert!(window.try_find("pr-detail-skeleton").is_none());
        let tab_left = window.find("dock-tab-issues").bounds().left();
        assert_eq!(
            tab_left,
            window.find("workspace-tools-dock").bounds().left(),
            "the first dock tab starts at the dock edge"
        );
        assert_eq!(
            window.find("pr-detail-title").bounds().left(),
            window.find("dock-tab-issues-content").bounds().left(),
            "the dock tab labels and the pull request detail share one left inset"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_font_zoom_via_shortcuts(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| {
        init_app(&core, storage, cx);
    });

    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);

    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(None, cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 13);
    });

    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    window.simulate_keystrokes(&format!("{mod_key}-+"));
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 14);
    });

    window.simulate_keystrokes(&format!("{mod_key}-="));
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 15);
    });

    window.simulate_keystrokes(&format!("shift-{mod_key}-="));
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 16);
    });

    window.simulate_keystrokes(&format!("{mod_key}--"));
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 15);
    });

    window.simulate_keystrokes(&format!("{mod_key}-0"));
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 13);
    });

    // Clamps at MIN_FONT_SIZE (10) and MAX_FONT_SIZE (32).
    for _ in 0..10 {
        window.simulate_keystrokes(&format!("{mod_key}--"));
    }
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 10);
    });

    for _ in 0..30 {
        window.simulate_keystrokes(&format!("{mod_key}-+"));
    }
    window.run_until_parked();
    window.read_entity(&shell, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.terminal.size, 32);
    });
}

#[gpui_kit::test]
fn opening_terminal_and_activating_window_focuses_terminal_composer(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| {
        init_app(&core, storage, cx);
    });
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    window.run_until_parked();

    window.update(|_window, cx| {
        // Opening a new terminal focuses its composer immediately, ready to type.
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal(None, cx);
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "opening a new terminal should focus its input"
        );

        // If focus fell back to the root shell (e.g. app switched away and reactivated),
        // window activation restores focus to the active terminal.
        let fh = shell.read(cx).focus_handle().clone();
        fh.focus(window, cx);
    });
    window.run_until_parked();

    window.update(|window, cx| {
        shell.update(cx, |s, cx| {
            s.restore_terminal_focus_if_unfocused(window, cx)
        });
    });
    window.run_until_parked();

    window.update(|window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "activating the window should restore focus to the active terminal"
        );
    });
}

#[gpui_kit::test]
fn a_maximized_code_half_with_no_open_file_does_not_keep_focus_off_a_new_terminal(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let model = window.read_entity(&shell, |s, _| s.model().clone());
    let folder = temp.path().to_string_lossy().into_owned();
    model.update(window, |m, cx| {
        m.open_terminal_at_folder(folder.clone(), cx)
    });
    window.run_until_parked();

    // What the layout keeps after the Code half was maximized and its last file closed: the
    // Code half is not on screen, so the Terminal is.
    model.update(window, |m, cx| m.toggle_maximize_half(Half::Code, cx));
    window.run_until_parked();
    model.read_with(window, |m, _| {
        let target = m.active_code_target().expect("code target");
        assert_eq!(m.layout_for_target(&target).maximized, Some(Half::Code));
    });
    model.update(window, |m, cx| {
        m.open_terminal_at_folder(folder.clone(), cx)
    });
    window.run_until_parked();

    window.update(|window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "a new terminal that is on screen should be ready to type in"
        );
    });
}

#[gpui_kit::test]
fn a_terminal_status_stays_in_the_sidebar_until_the_terminal_is_seen(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let model = window.read_entity(&shell, |s, _| s.model().clone());
    let (first, second) = model.update(window, |m, cx| {
        let first = m.selected_tab_id.expect("first terminal");
        m.open_terminal(None, cx);
        (first, m.selected_tab_id.expect("second terminal"))
    });
    let shows = |window: &mut gpui_kit::VisualTestContext, id: &'static str, tab: u32| {
        window.run_until_parked();
        window.update(|window, cx| {
            window.render_frame(cx);
            window.try_find((id, tab)).is_some()
        })
    };

    // Work in progress shows wherever the user is.
    model.update(window, |m, cx| {
        m.set_terminal_status(first, Some(TerminalStatus::Working), cx);
        m.set_terminal_status(second, Some(TerminalStatus::Working), cx);
    });
    assert!(shows(window, "terminal-status-working", first));
    assert!(shows(window, "terminal-status-working", second));

    // The selected Terminal is being looked at: its end is not news. The other one's is.
    model.update(window, |m, cx| {
        m.set_terminal_status(first, Some(TerminalStatus::Done), cx);
        m.set_terminal_status(second, Some(TerminalStatus::Failed), cx);
    });
    assert!(shows(window, "terminal-status-done", first));
    assert!(!shows(window, "terminal-status-failed", second));

    model.update(window, |m, cx| m.select_terminal(first, cx));
    assert!(!shows(window, "terminal-status-done", first));

    // With Oxide in the background nothing is seen until the user comes back.
    model.update(window, |m, cx| {
        m.set_window_active(false, cx);
        m.set_terminal_status(first, Some(TerminalStatus::Failed), cx);
    });
    assert!(shows(window, "terminal-status-failed", first));
    model.update(window, |m, cx| m.set_window_active(true, cx));
    assert!(!shows(window, "terminal-status-failed", first));

    // Behind Settings the Terminal is not on screen either.
    model.update(window, |m, cx| {
        m.toggle_settings(cx);
        m.set_terminal_status(first, Some(TerminalStatus::NeedsInput), cx);
    });
    assert!(shows(window, "terminal-status-needs-input", first));
    model.update(window, |m, cx| m.toggle_settings(cx));
    assert!(!shows(window, "terminal-status-needs-input", first));
}

#[gpui_kit::test]
fn opening_rs_and_tsx_files_in_trusted_project_does_not_crash(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("trusted-rs");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");
    std::fs::write(
        repo_dir.join("app.tsx"),
        "export const A = () => <div />;\n",
    )
    .expect("write app.tsx");
    std::fs::write(repo_dir.join("tool.py"), "print('hi')\n").expect("write tool.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");
    // Point the managed servers at a missing command, so the language server path runs without
    // spawning a real rust-analyzer or typescript-language-server found on this machine's PATH.
    std::fs::write(
        temp.path().join("language-servers.json"),
        r#"{
            "rust": {"command": "oxide-test-missing-ls", "args": [], "interpreter": null},
            "typescript": {"command": "oxide-test-missing-ls", "args": [], "interpreter": null},
            "python": {"command": "oxide-test-missing-ls", "args": [], "interpreter": null}
        }"#,
    )
    .expect("write language-servers.json");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    for path in ["main.rs", "app.tsx", "tool.py"] {
        cx.update_window(handle, |_, window, cx| {
            wb.update(cx, |view, cx| {
                view.open_file(path.to_string(), true, window, cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor_state = wb
                .read(cx)
                .active_editor_state()
                .expect("active editor state")
                .clone();
            assert!(
                !editor_state.read(cx).value().to_string().is_empty(),
                "{path} loaded"
            );
        })
        .unwrap();
    }
    // The deferred LSP update ran: every server left Connecting for NotInstalled (stub command).
    cx.update_window(handle, |_, _, cx| {
        for language in ["rust", "typescript", "python"] {
            assert_eq!(
                wb.read(cx).language_server_status(language),
                oxide_app_lib::editor::lsp::LanguageServerStatus::NotInstalled,
                "{language} server state"
            );
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn mod_w_bound_to_close_terminal_closes_the_terminal_not_the_window(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| {
        init_app(&core, storage.clone(), cx);
        let mut overrides = ShortcutsGlobal::load(&storage).overrides;
        overrides.insert(ShortcutActionId::CloseTerminal, "Mod+W".to_string());
        ShortcutsGlobal::save_and_apply(overrides, &storage, cx);
    });

    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(None, cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    window.simulate_keystrokes(&format!("{mod_key}-w"));
    window.run_until_parked();

    let open_windows = window.update(|_, cx| cx.windows().len());
    assert_eq!(open_windows, 1, "Mod+W must not close the window");
    window.read_entity(&shell, |s, cx| {
        assert!(
            s.model().read(cx).tabs.iter().all(|t| t.id != tab_id),
            "Mod+W bound to Close terminal must close the selected terminal"
        );
    });
}

#[gpui_kit::test]
fn closing_the_window_quits_instead_of_leaving_oxide_windowless(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));

    let (_shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    window.run_until_parked();

    // The window must not simply close: Oxide would keep running with its shells alive and no
    // window, and the Dock icon could not bring it back. Closing goes through the quit path.
    assert!(
        !window.simulate_close(),
        "closing the window must quit Oxide, not just close the window"
    );
}

#[gpui_kit::test]
fn code_workbench_soft_tab_backspace_aligned_tab_and_partial_outdent(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("indent.rs"), "").expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("indent.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    // Focus the editor.
    window.update(|win, cx| {
        win.render_frame(cx);
        editor_state.update(cx, |state, cx| state.focus(win, cx));
    });
    window.run_until_parked();

    // 1. Tab on empty line inserts 4 spaces; Backspace deletes all 4 at once.
    cx.simulate_keystrokes(handle, "tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "    ");
        assert_eq!(s.cursor(), 4);
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "");
        assert_eq!(s.cursor(), 0);
    });

    // 2. At column 6 of leading spaces, Backspace deletes 2 spaces -> col 4, then 4 -> col 0.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("      foo", win, cx);
            s.set_selected_range(6..6, cx);
        });
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "    foo");
        assert_eq!(s.cursor(), 4);
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "foo");
        assert_eq!(s.cursor(), 0);
    });
    // Single undo step per soft-tab Backspace.
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "    foo");
        assert_eq!(s.cursor(), 4);
    });

    // 3. Standard Backspace preserved: after non-whitespace, non-empty selection, empty auto-close pair, insert_spaces=false.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("a  ", win, cx);
            s.set_selected_range(3..3, cx);
        });
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "a ");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("    ", win, cx);
            s.set_selected_range(1..3, cx);
        });
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "  ");
    });

    // Empty auto-closed pair `()` -> Backspace deletes both `(` and `)`.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
        });
    });
    window.simulate_keystrokes("(");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "()");
        assert_eq!(s.cursor(), 1);
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "");
    });

    // 4. Aligned Tab at col 2 -> col 4; Shift+Tab on 2 leading spaces -> col 0.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("  foo", win, cx);
            s.set_selected_range(2..2, cx);
        });
    });
    cx.simulate_keystrokes(handle, "tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "    foo");
        assert_eq!(s.cursor(), 4);
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("  foo", win, cx);
            s.set_selected_range(2..2, cx);
        });
    });
    window.simulate_keystrokes("shift-tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "foo");
        assert_eq!(s.cursor(), 0);
    });

    // 5. With insert_spaces = false, Backspace deletes 1 space at a time.
    window.update(|_, cx| {
        wb.update(cx, |view, cx| {
            view.apply_indentation_settings(false, 4, cx);
        });
    });
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("    ", win, cx);
            s.set_selected_range(4..4, cx);
        });
    });
    window.simulate_keystrokes("backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "   ");
        assert_eq!(s.cursor(), 3);
    });
}

#[gpui_kit::test]
fn code_workbench_multiline_indent_outdent_undo_atomicity(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("multi.rs"), "  one\n    two\nthree").expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("multi.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    window.update(|win, cx| {
        win.render_frame(cx);
        editor_state.update(cx, |s, cx| {
            s.focus(win, cx);
            // Select across line 0 ('ne') and line 1 ('    t').
            s.set_selected_range(3..11, cx);
        });
    });
    window.run_until_parked();

    // Multi-line Tab indents both lines in one undo step, and Mod+Z restores text + selection.
    cx.simulate_keystrokes(handle, "tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "      one\n        two\nthree");
    });
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "  one\n    two\nthree");
        assert_eq!(s.selected_range(), 3..11);
    });

    // Multi-line Shift+Tab outdents both full (4) and partial (2) lines in one undo step,
    // and Mod+Z restores prior state + selection.
    window.simulate_keystrokes("shift-tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "one\ntwo\nthree");
        assert_eq!(s.selected_range(), 1..5);
    });
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "  one\n    two\nthree");
        assert_eq!(s.selected_range(), 3..11);
    });
}

#[gpui_kit::test]
fn code_workbench_status_bar_indentation_popover_encoding_and_line_ending(cx: &mut TestAppContext) {
    use oxide_code::indentation::LineEnding;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("lf.txt"), "a\nb\n").expect("write lf");
    std::fs::write(repo_dir.join("crlf.txt"), "a\r\nb\r\n").expect("write crlf");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| {
            CodeWorkbenchView::new(project.id, project.path.clone(), Rc::new(|_, _| {}), cx)
        })
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("lf.txt".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(win.try_find("code-indentation-btn").is_some());
        assert!(win.try_find("code-encoding-label").is_some());
        assert!(win.try_find("code-line-ending-label").is_some());
    });
    window.read_entity(&wb, |view, _| {
        assert_eq!(view.active_line_ending(), Some(LineEnding::Lf));
        assert!(view.settings().insert_spaces);
        assert_eq!(view.settings().tab_size, 4);
    });

    // Switch to CRLF file and verify detected line ending.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("crlf.txt".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.read_entity(&wb, |view, _| {
        assert_eq!(view.active_line_ending(), Some(LineEnding::Crlf));
    });

    // Open indentation popover, switch to Tabs and tab size 2.
    window.update(|win, cx| {
        win.render_frame(cx);
        win.click("code-indentation-btn", cx);
        win.render_frame(cx);
        win.click("indent-mode-tabs", cx);
        win.render_frame(cx);
        win.click("indent-size-2", cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    window.read_entity(&wb, |view, _| {
        assert!(!view.settings().insert_spaces);
        assert_eq!(view.settings().tab_size, 2);
    });
    let persisted = oxide_app_lib::preferences::code_editor(&storage);
    assert!(!persisted.insert_spaces);
    assert_eq!(persisted.tab_size, 2);

    // Verify open tab's EditorState was updated immediately (Tab inserts a hard tab).
    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
            s.focus(win, cx);
        });
    });
    cx.simulate_keystrokes(handle, "tab");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "\t");
    });
}

#[gpui_kit::test]
fn terminal_priority_unaffected_by_code_indentation_bindings(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "    fn main() {}\n").expect("write file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_test_window(cx, 1200., 800., |win, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(win, cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;

    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    // Open a file in Code, then focus the Terminal.
    window.update(|win, cx| {
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    window.update(|win, cx| {
        win.render_frame(cx);
        win.click(("terminal-session", tab_id), cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    cx.simulate_keystrokes(handle, "tab");
    window.simulate_keystrokes("shift-tab");
    window.simulate_keystrokes("backspace");
    window.run_until_parked();

    // Code buffer must remain completely untouched when Terminal is focused.
    let editor_state = window.read_entity(&shell, |s, cx| {
        s.code_view_for_project(project.id)
            .expect("code workbench")
            .read(cx)
            .active_editor_state()
            .expect("active editor")
            .clone()
    });
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "    fn main() {}\n");
    });
}

#[gpui_kit::test]
fn code_workbench_comments_and_line_manipulation_undo_atomicity(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("edit.rs"),
        "fn main() {\n    let a = 1;\n    let b = 2;\n}\n",
    )
    .expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("edit.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    window.update(|win, cx| {
        win.render_frame(cx);
        editor_state.update(cx, |s, cx| {
            s.focus(win, cx);
            // Select across lines 1 and 2 ("    let a = 1;\n    let b = 2;").
            s.set_selected_range(16..35, cx);
        });
    });
    window.run_until_parked();

    // 1. Mod+/ toggles line comment on multi-line selection, single Mod+Z undoes.
    window.simulate_keystrokes(&format!("{mod_key}-/"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    // let a = 1;\n    // let b = 2;\n}\n"
        );
    });
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });

    // 2. Shift+Alt+A toggles block comment around selection, single Mod+Z undoes.
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(16..25, cx); // "let a = 1"
        });
    });
    window.simulate_keystrokes("shift-alt-a");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    /*let a = 1*/;\n    let b = 2;\n}\n"
        );
    });
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });

    // 3. Alt+Down / Alt+Up move lines; Shift+Alt+Down duplicates; Mod+Shift+K deletes; Mod+Enter inserts below.
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(20..20, cx); // inside "    let a = 1;"
        });
    });
    window.simulate_keystrokes("alt-down");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let b = 2;\n    let a = 1;\n}\n"
        );
    });
    window.simulate_keystrokes("alt-up");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });

    window.simulate_keystrokes("shift-alt-down");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });
    window.simulate_keystrokes(&format!("{mod_key}-shift-k"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });

    // Mod+Enter from middle of line 0 ("fn main() {") inserts indented line below.
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(3..3, cx);
        });
    });
    window.simulate_keystrokes(&format!("{mod_key}-enter"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    \n    let a = 1;\n    let b = 2;\n}\n"
        );
        assert_eq!(s.cursor(), 16);
    });
    window.simulate_keystrokes(&format!("{mod_key}-z"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    let a = 1;\n    let b = 2;\n}\n"
        );
    });
}

#[gpui_kit::test]
fn code_workbench_multicursor_find_replace_and_folding(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("multi.rs"),
        "fn demo() {\n    let foo = 1;\n    let x = foo + foo;\n}\n",
    )
    .expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("multi.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    window.update(|win, cx| {
        win.render_frame(cx);
        editor_state.update(cx, |s, cx| {
            s.focus(win, cx);
            // Place cursor inside the first "foo".
            s.set_selected_range(21..21, cx);
        });
    });
    window.run_until_parked();

    // 1. Mod+D selects "foo", second and third Mod+D add the next two "foo"s, typing replaces all three!
    window.simulate_keystrokes(&format!("{mod_key}-d"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.selected_text().to_string(), "foo");
    });
    window.simulate_keystrokes(&format!("{mod_key}-d"));
    window.run_until_parked();
    window.simulate_keystrokes(&format!("{mod_key}-d"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.selections().len(), 3);
    });
    window.simulate_keystrokes("bar");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn demo() {\n    let bar = 1;\n    let x = bar + bar;\n}\n"
        );
    });

    // 2. Mod+Shift+L selects all occurrences of "bar" and replaces them.
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(21..21, cx);
        });
    });
    window.simulate_keystrokes(&format!("{mod_key}-shift-l"));
    window.run_until_parked();
    window.simulate_keystrokes("baz");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn demo() {\n    let baz = 1;\n    let x = baz + baz;\n}\n"
        );
    });

    // 3. Mod+F opens Find pre-populated with active selection; Mod+Alt+F / Ctrl+H opens Find & Replace.
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(20..23, cx); // "baz"
        });
    });
    window.simulate_keystrokes(&format!("{mod_key}-f"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert!(s.search_session().open);
        assert!(!s.search_session().replace_mode);
        assert_eq!(s.search_session().query, "baz");
    });
    let replace_shortcut = if cfg!(target_os = "macos") {
        "cmd-alt-f"
    } else {
        "ctrl-h"
    };
    window.simulate_keystrokes(replace_shortcut);
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert!(s.search_session().open);
        assert!(s.search_session().replace_mode);
    });

    // 4. Folding: FoldAll collapses the function, jump_to unfolds automatically, Fold/Unfold work.
    window.update(|win, cx| {
        win.render_frame(cx);
        editor_state.update(cx, |s, cx| {
            s.focus(win, cx);
            assert!(
                !s.fold_candidates().is_empty(),
                "rust fn should have fold candidate"
            );
        });
    });
    window.simulate_keystrokes(&format!("{mod_key}-shift-alt-["));
    window.run_until_parked();
    // Line 1 is inside the folded function; jump_to must unfold it automatically.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.jump_to("multi.rs", 1, 4, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            // Since jump_to already unfolded line 1, calling unfold_at now returns false.
            assert!(!s.unfold_at(gpui_kit::component::input::Position::new(1, 0), cx));
        });
    });

    let fold_key = if cfg!(target_os = "macos") {
        "cmd-alt-["
    } else {
        "ctrl-shift-["
    };
    let unfold_key = if cfg!(target_os = "macos") {
        "cmd-alt-]"
    } else {
        "ctrl-shift-]"
    };
    window.simulate_keystrokes(fold_key);
    window.run_until_parked();
    window.simulate_keystrokes(unfold_key);
    window.run_until_parked();
    window.update(|_, cx| {
        editor_state.update(cx, |s, cx| {
            assert!(!s.unfold_at(gpui_kit::component::input::Position::new(1, 0), cx));
        });
    });
}

#[gpui_kit::test]
fn terminal_priority_and_shortcut_rebind_for_code_editing_actions(cx: &mut TestAppContext) {
    use oxide_app_lib::shortcuts::{SHORTCUT_SPECS, ShortcutCategory, ShortcutScope};

    // 1. All new editing actions are registered in Settings -> Shortcuts -> Code with Code scope.
    for id in [
        ShortcutActionId::FindInFile,
        ShortcutActionId::FindAndReplace,
        ShortcutActionId::ToggleLineComment,
        ShortcutActionId::ToggleBlockComment,
        ShortcutActionId::MoveLineUp,
        ShortcutActionId::MoveLineDown,
        ShortcutActionId::DuplicateLineUp,
        ShortcutActionId::DuplicateLineDown,
        ShortcutActionId::DeleteLine,
        ShortcutActionId::InsertLineBelow,
        ShortcutActionId::SelectNextOccurrence,
        ShortcutActionId::SelectAllOccurrences,
        ShortcutActionId::Fold,
        ShortcutActionId::Unfold,
        ShortcutActionId::FoldAll,
        ShortcutActionId::UnfoldAll,
    ] {
        let spec = SHORTCUT_SPECS
            .iter()
            .find(|s| s.id == id)
            .expect("shortcut spec present");
        assert_eq!(spec.category, ShortcutCategory::Code);
        assert_eq!(spec.scope, ShortcutScope::Code);
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "let foo = 1;\nlet bar = foo;\n").expect("write file");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_test_window(cx, 1200., 800., |win, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(win, cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);
    let window = &mut window;

    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    window.update(|win, cx| {
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    // Focus Terminal and fire Code shortcuts: Code buffer and search state must stay untouched.
    window.update(|win, cx| {
        win.render_frame(cx);
        win.click(("terminal-session", tab_id), cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    window.simulate_keystrokes(&format!("{mod_key}-/"));
    window.simulate_keystrokes("shift-alt-a");
    window.simulate_keystrokes("alt-up");
    window.simulate_keystrokes("shift-alt-down");
    window.simulate_keystrokes(&format!("{mod_key}-shift-k"));
    window.simulate_keystrokes(&format!("{mod_key}-enter"));
    window.simulate_keystrokes(&format!("{mod_key}-d"));
    window.simulate_keystrokes(&format!("{mod_key}-shift-l"));
    window.simulate_keystrokes(&format!("{mod_key}-f"));
    window.run_until_parked();

    let editor_state = window.read_entity(&shell, |s, cx| {
        s.code_view_for_project(project.id)
            .expect("code workbench")
            .read(cx)
            .active_editor_state()
            .expect("active editor")
            .clone()
    });
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "let foo = 1;\nlet bar = foo;\n");
        assert!(!s.search_session().open);
    });

    // Rebinding a Code shortcut (ToggleLineComment -> Mod+Shift+/) works in Code.
    window.update(|win, cx| {
        let mut overrides = std::collections::BTreeMap::new();
        overrides.insert(
            ShortcutActionId::ToggleLineComment,
            "Mod+Shift+/".to_string(),
        );
        ShortcutsGlobal::save_and_apply(overrides, &storage, cx);
        editor_state.update(cx, |s, cx| {
            s.focus(win, cx);
            s.set_selected_range(0..0, cx);
        });
    });
    window.run_until_parked();
    window.simulate_keystrokes(&format!("{mod_key}-shift-/"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "// let foo = 1;\nlet bar = foo;\n");
    });
}

fn find_python_executable() -> std::path::PathBuf {
    let names: &[&str] = if cfg!(windows) {
        &["python3.exe", "python.exe"]
    } else {
        &["python3", "python"]
    };
    let path_var = std::env::var_os("PATH").unwrap_or_default();
    for dir in std::env::split_paths(&path_var) {
        for name in names {
            let candidate = dir.join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    panic!("python3 or python must be on PATH for LSP integration tests");
}

fn write_sync_fixture_lsp(home_dir: &std::path::Path, marker_path: Option<&std::path::Path>) {
    let script_path = home_dir.join("fixture_lsp.py");
    let marker_line = match marker_path {
        Some(p) => format!(
            "open({:?}, 'w').write('spawned')\n",
            p.to_string_lossy().to_string()
        ),
        None => String::new(),
    };
    let script = format!(
        r#"import json
import sys

{marker_line}
docs = {{}}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "completionProvider": {{
                        "triggerCharacters": ["."],
                        "resolveProvider": True
                    }},
                    "signatureHelpProvider": {{
                        "triggerCharacters": ["(", ","]
                    }},
                    "hoverProvider": True,
                    "definitionProvider": True,
                    "codeActionProvider": True,
                    "documentSymbolProvider": True,
                    "renameProvider": {{"prepareProvider": True}},
                    "documentFormattingProvider": True
                }}
            }}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/completion":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        text = docs.get(uri, "")
        lines = text.splitlines()
        line_text = lines[pos["line"]] if pos["line"] < len(lines) else ""
        prefix = line_text[:pos["character"]]
        items = []
        if prefix.endswith("pr"):
            items = [
                {{"label": "print_greeting", "kind": 3, "detail": "fn(name)", "data": {{"id": 1}}}},
                {{"label": "process_data", "kind": 3, "detail": "fn(items)", "data": {{"id": 2}}}}
            ]
        elif prefix.endswith("obj."):
            items = [
                {{"label": "method_alpha", "kind": 2, "detail": "() -> str", "data": {{"id": 3}}}}
            ]
        elif prefix.endswith("snip"):
            items = [
                {{
                    "label": "println!(...)",
                    "filterText": "snip",
                    "kind": 15,
                    "insertText": "println!($1)$0",
                    "insertTextFormat": 2,
                    "detail": "snippet",
                    "data": {{"id": 5}}
                }}
            ]
        elif prefix.endswith("fn_"):
            items = [
                {{
                    "label": "fn_template",
                    "kind": 15,
                    "insertText": "fn ${{1:name}}(${{2:arg}})$0",
                    "insertTextFormat": 2,
                    "detail": "snippet",
                    "data": {{"id": 6}}
                }}
            ]
        elif prefix == "" or prefix.endswith(" "):
            items = [
                {{"label": "manual_item", "kind": 6, "detail": "manual", "data": {{"id": 4}}}}
            ]
        send({{"jsonrpc": "2.0", "id": request["id"], "result": items}})
    elif method == "completionItem/resolve":
        item = dict(request["params"])
        item["documentation"] = {{"kind": "markdown", "value": f"Resolved documentation for {{item['label']}}"}}
        send({{"jsonrpc": "2.0", "id": request["id"], "result": item}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

fn wait_until(
    cx: &mut TestAppContext,
    label: &str,
    mut pred: impl FnMut(&mut TestAppContext) -> bool,
) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(15));
        cx.run_until_parked();
        if pred(cx) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    panic!("timed out waiting for condition: {label}");
}

#[gpui_kit::test]
fn code_workbench_lsp_sync_did_change_before_identifier_and_trigger_completion(
    cx: &mut TestAppContext,
) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_sync_fixture_lsp(temp.path(), None);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("lsp-sync-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (sync test)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        let editor_state = wb
            .read(cx)
            .active_editor_state()
            .expect("active editor state")
            .clone();
        editor_state.update(cx, |state, cx| {
            assert_eq!(state.lsp().completion_menu.max_width, px(480.));
            state.focus(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    // Type identifier characters "pr" without punctuation; didChange must flush before completion.
    cx.simulate_keystrokes(handle, "p r");
    wait_until(cx, "completion menu open after typing pr", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap();
            editor.read(cx).completion_menu_state().open
        })
        .unwrap()
    });

    cx.update_window(handle, |_, _, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        let menu = editor.completion_menu_state();
        assert!(menu.open);
        assert_eq!(menu.items[0].label, "print_greeting");
        assert!(
            menu.items[0].documentation.is_some(),
            "completionItem/resolve should populate documentation"
        );
    })
    .unwrap();

    // Dismiss with Escape, then type space: whitespace must NOT auto-trigger completion.
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "space");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert!(
            !editor.completion_menu_state().open,
            "whitespace must not trigger completion"
        );
    })
    .unwrap();

    // Type "obj." (server-advertised trigger character '.') and verify completion opens.
    cx.simulate_keystrokes(handle, "o b j .");
    wait_until(
        cx,
        "completion menu contains method_alpha after obj.",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let editor = wb.read(cx).active_editor_state().unwrap();
                editor
                    .read(cx)
                    .completion_menu_state()
                    .items
                    .iter()
                    .any(|item| item.label == "method_alpha")
            })
            .unwrap()
        },
    );
}

#[gpui_kit::test]
fn code_workbench_completion_confirm_tab_enter_and_escape(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_sync_fixture_lsp(temp.path(), None);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("lsp-confirm-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (confirm test)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| s.focus(window, cx));
        window.render_frame(cx);
    })
    .unwrap();

    // Confirm with Tab.
    cx.simulate_keystrokes(handle, "p r");
    wait_until(cx, "completion menu open for Tab confirm", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert!(!editor.completion_menu_state().open);
        assert_eq!(editor.value().to_string(), "print_greeting");
    })
    .unwrap();

    // Dismiss with Escape.
    cx.simulate_keystrokes(handle, "enter p r");
    wait_until(cx, "completion menu open for Escape dismiss", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert!(!editor.completion_menu_state().open);
        assert_eq!(editor.value().to_string(), "print_greeting\npr");
    })
    .unwrap();

    // Confirm with Enter via Ctrl+Space.
    cx.simulate_keystrokes(handle, "ctrl-space");
    wait_until(cx, "completion menu open for Ctrl+Space", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert!(!editor.completion_menu_state().open);
        assert_eq!(editor.value().to_string(), "print_greeting\nprint_greeting");
    })
    .unwrap();
}

#[gpui_kit::test]
fn ctrl_space_respects_terminal_priority_in_workspace_shell(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    write_sync_fixture_lsp(temp.path(), None);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("term-prio-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "pr").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    // Terminal has focus: Ctrl+Space must NOT trigger Code completions.
    window.simulate_keystrokes("ctrl-space");
    window.run_until_parked();
    window.read_entity(&shell, |s, cx| {
        if let Some(view) = s.code_view_for_project(project.id)
            && let Some(editor) = view.read(cx).active_editor_state()
        {
            assert!(
                !editor.read(cx).completion_menu_state().open,
                "Ctrl+Space must not open Code completions when Terminal has focus"
            );
        }
    });
}

#[gpui_kit::test]
fn untrusted_project_with_configured_lsp_never_spawns_server(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let marker = temp.path().join("lsp_spawned.marker");
    write_sync_fixture_lsp(temp.path(), Some(&marker));
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("untrusted-lsp-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "pr").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    // Leave project Undecided, then also test Restricted.
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            wb.read(cx).language_server_status("python"),
            LanguageServerStatus::Stopped
        );
    })
    .unwrap();
    assert!(
        !marker.exists(),
        "Undecided project must never spawn language server"
    );
}

fn open_code_workbench_window(
    core: &Arc<Core>,
    storage: UiStorage,
    project_id: u32,
    repo_dir: &std::path::Path,
    cx: &mut TestAppContext,
) -> (Entity<CodeWorkbenchView>, gpui_kit::VisualTestContext) {
    let root = repo_dir.to_string_lossy().into_owned();
    cx.update(|cx| init_app(core, storage, cx));
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(project_id, root, Rc::new(|_, _| {}), cx))
    });
    let window = gpui_kit::VisualTestContext::from_window(handle, cx);
    (wb, window)
}

#[gpui_kit::test]
fn code_workbench_auto_closing_rust_lifetimes_skip_over_backspace_and_enter_split(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "").expect("write rs");
    std::fs::write(repo_dir.join("app.ts"), "").expect("write ts");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });

    // Basic brackets, quotes, and block comment in Rust.
    for (typed, expected) in [
        ("(", "()"),
        ("[", "[]"),
        ("{", "{}"),
        ("\"", "\"\""),
        ("/ *", "/**/"),
    ] {
        window.update(|win, cx| {
            editor_state.update(cx, |s, cx| {
                s.replace_all("", win, cx);
                s.focus(win, cx);
            });
        });
        window.simulate_keystrokes(typed);
        window.run_until_parked();
        window.read_entity(&editor_state, |s, _| {
            assert_eq!(s.value(), expected, "auto-close failed for {typed}");
        });
    }

    // Rust lifetimes `&'a` and `<'static>` must NOT insert a stray closing `'`,
    // while char literal `let c = '` pairs `''`.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("fn f(x: &", win, cx);
            s.set_selected_range(9..9, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("' a");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "fn f(x: &'a");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("struct S<", win, cx);
            s.set_selected_range(9..9, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("' s t a t i c >");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "struct S<'static>");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("let c = ", win, cx);
            s.set_selected_range(8..8, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("'");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "let c = ''");
    });

    // Skip-over when typing closer before same closer, and empty-pair Backspace.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("( )");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "()");
        assert_eq!(s.cursor(), 2);
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("( backspace");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "");
    });

    // Enter inside `{|}`, `(|)`, `[|]` splits onto three lines with proper indentation.
    for (open, expected) in [
        ("{", "{\n    \n}"),
        ("(", "(\n    \n)"),
        ("[", "[\n    \n]"),
    ] {
        window.update(|win, cx| {
            editor_state.update(cx, |s, cx| {
                s.replace_all("", win, cx);
                s.focus(win, cx);
            });
        });
        window.simulate_keystrokes(&format!("{open} enter"));
        window.run_until_parked();
        window.read_entity(&editor_state, |s, _| {
            assert_eq!(s.value(), expected, "enter split failed for {open}");
        });
    }

    // Skips auto-closing inside strings and comments.
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("let s = \"hello \"", win, cx);
            s.set_selected_range(15..15, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("(");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "let s = \"hello (\"");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("// comment ", win, cx);
            s.set_selected_range(11..11, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("(");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "// comment (");
    });

    // TypeScript backtick pairing.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("app.ts".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));
    let ts_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("ts editor").clone()
    });
    window.update(|win, cx| {
        ts_state.update(cx, |s, cx| s.focus(win, cx));
    });
    window.simulate_keystrokes("`");
    window.run_until_parked();
    window.read_entity(&ts_state, |s, _| {
        assert_eq!(s.value(), "``");
    });
}

#[gpui_kit::test]
fn code_workbench_surround_selection_and_single_undo(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "hello").expect("write rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });

    for (typed, expected) in [
        ("(", "(hello)"),
        ("[", "[hello]"),
        ("{", "{hello}"),
        ("\"", "\"hello\""),
        ("'", "'hello'"),
        ("`", "`hello`"),
    ] {
        window.update(|win, cx| {
            editor_state.update(cx, |s, cx| {
                s.replace_all("hello", win, cx);
                s.set_selected_range(0..5, cx);
                s.focus(win, cx);
            });
        });
        window.simulate_keystrokes(typed);
        window.run_until_parked();
        window.read_entity(&editor_state, |s, _| {
            assert_eq!(s.value(), expected);
            assert_eq!(s.selected_range(), 1..6, "inner text should stay selected");
        });

        let undo_stroke = if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        };
        window.simulate_keystrokes(undo_stroke);
        window.run_until_parked();
        window.read_entity(&editor_state, |s, _| {
            assert_eq!(s.value(), "hello", "one Mod+Z must undo surround");
            assert_eq!(s.selected_range(), 0..5);
        });
    }
}

#[gpui_kit::test]
fn code_workbench_auto_indent_and_electric_outdent(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "").expect("write rs");
    std::fs::write(repo_dir.join("app.py"), "").expect("write py");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    let window = &mut window;

    // Rust: Enter after `{` and `=>` auto-indents, typing `}` on indented blank line outdents.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));

    let rs_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("rs editor").clone()
    });
    window.update(|win, cx| {
        rs_state.update(cx, |s, cx| {
            s.replace_all("fn main() {\n    if true {", win, cx);
            s.set_selected_range(25..25, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("enter }");
    window.run_until_parked();
    window.read_entity(&rs_state, |s, _| {
        assert_eq!(s.value(), "fn main() {\n    if true {\n    }");
    });

    // Rust `=>` auto-indent.
    window.update(|win, cx| {
        rs_state.update(cx, |s, cx| {
            s.replace_all("match x {\n    Some(v) =>", win, cx);
            s.set_selected_range(24..24, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    window.read_entity(&rs_state, |s, _| {
        assert_eq!(s.value(), "match x {\n    Some(v) =>\n        ");
    });

    // Python `:` auto-indent.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("app.py".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));
    let py_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("py editor").clone()
    });
    window.update(|win, cx| {
        py_state.update(cx, |s, cx| {
            s.replace_all("def hello():", win, cx);
            s.set_selected_range(12..12, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    window.read_entity(&py_state, |s, _| {
        assert_eq!(s.value(), "def hello():\n    ");
    });
}

#[gpui_kit::test]
fn code_workbench_format_on_paste_aligns_or_pastes_verbatim(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {\n    \n}").expect("write rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    let (wb, mut window) =
        open_code_workbench_window(&core, storage.clone(), project.id, &repo_dir, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });
    window.update(|win, cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(
            "        if true {\n            work();\n        }".to_string(),
        ));
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(16..16, cx);
            s.focus(win, cx);
        });
    });
    let paste_stroke = if cfg!(target_os = "macos") {
        "cmd-v"
    } else {
        "ctrl-v"
    };
    window.simulate_keystrokes(paste_stroke);
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n    if true {\n        work();\n    }\n}"
        );
    });

    // Disable format_on_paste and reload settings -> pastes verbatim.
    let updated = oxide_app_lib::preferences::CodeEditorSettings {
        format_on_paste: false,
        ..oxide_app_lib::preferences::code_editor(&storage)
    };
    oxide_app_lib::preferences::set_code_editor(&storage, &updated);
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.reload_settings(win, cx);
        });
        editor_state.update(cx, |s, cx| {
            s.replace_all("fn main() {\n    \n}", win, cx);
            s.set_selected_range(16..16, cx);
            s.focus(win, cx);
        });
        win.render_frame(cx);
    });
    window.simulate_keystrokes(paste_stroke);
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(
            s.value(),
            "fn main() {\n            if true {\n            work();\n        }\n}"
        );
    });
}

#[gpui_kit::test]
fn code_workbench_auto_closing_and_indent_settings_live_update_in_restricted_mode(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "").expect("write rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    let (wb, mut window) =
        open_code_workbench_window(&core, storage.clone(), project.id, &repo_dir, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();
    window.update(|win, cx| win.render_frame(cx));

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("active editor").clone()
    });

    // Disable auto_closing_brackets while keeping auto_closing_quotes enabled.
    oxide_app_lib::preferences::set_code_editor(
        &storage,
        &oxide_app_lib::preferences::CodeEditorSettings {
            auto_closing_brackets: false,
            auto_closing_quotes: true,
            auto_indent: oxide_app_lib::preferences::AutoIndentOption::None,
            ..Default::default()
        },
    );

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.reload_settings(win, cx);
        });
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
            s.focus(win, cx);
        });
        win.render_frame(cx);
    });

    // Brackets do not auto-close, quotes still auto-close, Enter does not smart-indent.
    window.simulate_keystrokes("(");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "(");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("", win, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("\"");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "\"\"");
    });

    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.replace_all("fn main() {", win, cx);
            s.set_selected_range(11..11, cx);
            s.focus(win, cx);
        });
    });
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.value(), "fn main() {\n");
    });
}

#[gpui_kit::test]
fn code_workbench_snippet_expansion_tabstop_navigation_and_single_undo(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_sync_fixture_lsp(temp.path(), None);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("lsp-snippet-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (snippet test)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| s.focus(window, cx));
        window.render_frame(cx);
    })
    .unwrap();

    // 1. Trigger snippet "fn_" -> "fn ${1:name}(${2:arg})$0"
    cx.simulate_keystrokes(handle, "f n _");
    wait_until(cx, "completion menu open for fn_", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });

    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "fn name(arg)");
        assert_eq!(editor.selected_range(), 3..7);
    })
    .unwrap();

    // Replace tabstop 1 ("name" -> "greet"), Tab to tabstop 2 ("arg"), Shift+Tab back, Tab to 2, edit, Tab to $0.
    cx.simulate_keystrokes(handle, "g r e e t");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "fn greet(arg)");
        assert_eq!(editor.selected_range(), 9..12);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "shift-tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.selected_range(), 3..8);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "m s g");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "fn greet(msg)");
        assert_eq!(editor.selected_range(), 13..13);
    })
    .unwrap();

    // Session ended at $0: next Tab inserts normal indentation spaces.
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "fn greet(msg)    ");
    })
    .unwrap();

    // 2. Test Escape ending snippet session + single undo on snippet expansion.
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.set_value("", window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "s n i p");
    wait_until(cx, "completion menu open for snip", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "println!()");
        assert_eq!(editor.selected_range(), 9..9);
    })
    .unwrap();

    // Escape exits snippet session, so Tab inserts spaces instead of jumping to $0.
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "println!(    )");
    })
    .unwrap();

    // 3. Single Mod+Z undo reverses the entire snippet expansion.
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.set_value("", window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "s n i p");
    wait_until(cx, "completion menu open for single-undo snippet", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "println!()");
    })
    .unwrap();

    let undo_key = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    cx.simulate_keystrokes(handle, undo_key);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "snip");
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_local_fallback_completions_non_lsp_and_restricted_mode(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let marker = temp.path().join("restricted_lsp_spawned.marker");
    write_sync_fixture_lsp(temp.path(), Some(&marker));
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("fallback-completions-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("main.go"),
        "package main\nfunc helper_alpha() {}\n",
    )
    .expect("write main.go");
    std::fs::write(
        repo_dir.join("restricted.py"),
        "def local_runner():\n    pass\n",
    )
    .expect("write restricted.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restrict project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    // 1. Non-LSP language (.go): buffer words + keywords while typing and via Ctrl+Space.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.go".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.focus(window, cx);
            let end = s.value().len();
            s.set_selected_range(end..end, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "h e l p");
    wait_until(
        cx,
        "fallback completion menu open for Go buffer word",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
                let menu = editor.completion_menu_state();
                menu.open && menu.items.iter().any(|i| i.label == "helper_alpha")
            })
            .unwrap()
        },
    );

    cx.simulate_keystrokes(handle, "tab");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(
            editor.value().as_ref(),
            "package main\nfunc helper_alpha() {}\nhelper_alpha"
        );
    })
    .unwrap();

    // Single undo reverts the confirmed fallback completion cleanly.
    let undo_key = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    cx.simulate_keystrokes(handle, undo_key);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(
            editor.value().as_ref(),
            "package main\nfunc helper_alpha() {}\nhelp"
        );
    })
    .unwrap();

    // Ctrl+Space on Go file offers Go keywords.
    cx.simulate_keystrokes(handle, "enter f u");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "ctrl-space");
    wait_until(
        cx,
        "Ctrl+Space fallback completion menu open for Go keyword",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
                let menu = editor.completion_menu_state();
                menu.open && menu.items.iter().any(|i| i.label == "func")
            })
            .unwrap()
        },
    );

    // 2. Restricted Mode (.py with configured fixture LSP): fallback works, LSP never spawned.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("restricted.py".to_string(), true, window, cx);
        });
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.focus(window, cx);
            let end = s.value().len();
            s.set_selected_range(end..end, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "l o c");
    wait_until(
        cx,
        "fallback completion menu open in Restricted Mode",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
                let menu = editor.completion_menu_state();
                menu.open && menu.items.iter().any(|i| i.label == "local_runner")
            })
            .unwrap()
        },
    );
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(
            editor.value().as_ref(),
            "def local_runner():\n    pass\nlocal_runner"
        );
    })
    .unwrap();

    assert!(
        !marker.exists(),
        "Restricted Mode must never spawn any language server process"
    );
}

fn write_code_action_fixture_lsp(home_dir: &std::path::Path, outside_uri: &str) {
    let script_path = home_dir.join("code_action_lsp.py");
    let script = format!(
        r#"import json
import sys

OUTSIDE_URI = {outside_uri:?}
docs = {{}}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

def publish_diags(uri, text):
    diags = []
    if "broken" in text:
        diags.append({{
            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
            "severity": 1,
            "code": "E001",
            "source": "fixture",
            "message": "broken identifier",
        }})
    send({{
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {{"uri": uri, "diagnostics": diags}},
    }})

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "codeActionProvider": {{"resolveProvider": True}},
                }}
            }},
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
        publish_diags(td["uri"], td["text"])
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        text = request["params"]["contentChanges"][0]["text"]
        docs[uri] = text
        publish_diags(uri, text)
    elif method == "textDocument/codeAction":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        diags = params.get("context", {{}}).get("diagnostics", [])
        has_e001 = any(d.get("code") == "E001" for d in diags)
        helper_uri = uri.rsplit("/", 1)[0] + "/helper.py"
        actions = []
        if has_e001:
            actions.append({{
                "title": "Fix broken (direct)",
                "kind": "quickfix",
                "edit": {{
                    "changes": {{
                        uri: [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                            "newText": "fixed",
                        }}]
                    }}
                }},
            }})
            actions.append({{
                "title": "Fix broken (resolved)",
                "kind": "quickfix",
                "data": {{"uri": uri, "kind": "resolve-fix"}},
            }})
        actions.append({{
            "title": "Multi-file refactor",
            "kind": "refactor",
            "edit": {{
                "documentChanges": [
                    {{
                        "textDocument": {{"uri": uri, "version": None}},
                        "edits": [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                            "newText": "clean",
                        }}],
                    }},
                    {{
                        "textDocument": {{"uri": helper_uri, "version": None}},
                        "edits": [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 3}}}},
                            "newText": "def",
                        }}],
                    }},
                ]
            }},
        }})
        actions.append({{
            "title": "Escape project",
            "kind": "quickfix",
            "edit": {{
                "changes": {{
                    uri: [{{
                        "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                        "newText": "tampered",
                    }}],
                    OUTSIDE_URI: [{{
                        "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                        "newText": "pwned",
                    }}],
                }}
            }},
        }})
        send({{"jsonrpc": "2.0", "id": request["id"], "result": actions}})
    elif method == "codeAction/resolve":
        action = request["params"]
        uri = action.get("data", {{}}).get("uri", "")
        action["edit"] = {{
            "changes": {{
                uri: [{{
                    "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 6}}}},
                    "newText": "resolved_fix",
                }}]
            }}
        }}
        send({{"jsonrpc": "2.0", "id": request["id"], "result": action}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#,
    );
    std::fs::write(&script_path, script).expect("write code_action_lsp.py");
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::to_string_pretty(&serde_json::json!({
            "python": {
                "command": "python",
                "args": [script_path],
            }
        }))
        .expect("serialize language-servers.json"),
    )
    .expect("write language-servers.json");
}

fn mod_dot_keystroke() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-."
    } else {
        "ctrl-."
    }
}

#[gpui_kit::test]
fn code_workbench_quick_fix_single_file_resolve_multifile_and_security(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let outside_dir = temp.path().join("outside");
    std::fs::create_dir_all(&outside_dir).expect("create outside dir");
    let outside_file = outside_dir.join("secret.txt");
    std::fs::write(&outside_file, "secret\n").expect("write outside file");
    let outside_uri = url::Url::from_file_path(&outside_file)
        .expect("outside url")
        .to_string();

    write_code_action_fixture_lsp(temp.path(), &outside_uri);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("code-action-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "broken = 1\n").expect("write main.py");
    std::fs::write(repo_dir.join("helper.py"), "old helper()\n").expect("write helper.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready and diagnostics published", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let ready = wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready;
            let has_diag = wb
                .read(cx)
                .active_editor_state()
                .and_then(|e| e.read(cx).diagnostics().map(|d| !d.is_empty()))
                .unwrap_or(false);
            ready && has_diag
        })
        .unwrap()
    });

    // 1. Focus editor and press Mod+. to open Code Actions menu (passing overlapping diagnostics).
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.set_selected_range(0..0, cx);
            s.focus(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, mod_dot_keystroke());
    wait_until(cx, "code action menu opens", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().clone();
            editor.read(cx).code_action_menu_state().open
        })
        .unwrap()
    });

    // Perform single-file direct Quick Fix and verify single undo step.
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        let item = editor
            .read(cx)
            .code_action_menu_state()
            .items
            .iter()
            .find(|i| i.action.title == "Fix broken (direct)")
            .expect("direct quick fix present")
            .clone();
        editor.update(cx, |s, cx| {
            s.perform_code_action(&item, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "direct quick fix applied", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().clone();
            editor.read(cx).value() == "fixed = 1\n"
        })
        .unwrap()
    });

    // Undo in a single stroke.
    let undo_key = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    cx.simulate_keystrokes(handle, undo_key);
    wait_until(cx, "single undo reverts quick fix", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().clone();
            editor.read(cx).value() == "broken = 1\n"
        })
        .unwrap()
    });

    // 2. Test codeAction/resolve when edit is deferred.
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        let item = editor
            .read(cx)
            .code_action_menu_state()
            .items
            .iter()
            .find(|i| i.action.title == "Fix broken (resolved)")
            .expect("resolved quick fix present")
            .clone();
        assert!(item.action.edit.is_none());
        editor.update(cx, |s, cx| {
            s.perform_code_action(&item, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "resolved quick fix applied", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().clone();
            editor.read(cx).value() == "resolved_fix = 1\n"
        })
        .unwrap()
    });

    // Undo back to "broken = 1\n".
    cx.simulate_keystrokes(handle, undo_key);
    cx.run_until_parked();

    // 3. Test out-of-Project WorkspaceEdit rejection (must be atomic: neither outside nor main.py modified).
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        let item = editor
            .read(cx)
            .code_action_menu_state()
            .items
            .iter()
            .find(|i| i.action.title == "Escape project")
            .expect("escape project action present")
            .clone();
        editor.update(cx, |s, cx| {
            s.perform_code_action(&item, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "out-of-project edit rejected with error notice", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).error_notice().is_some()
        })
        .unwrap()
    });
    assert_eq!(
        std::fs::read_to_string(&outside_file).expect("read outside"),
        "secret\n"
    );
    cx.update_window(handle, |_, _, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        assert_eq!(editor.read(cx).value().to_string(), "broken = 1\n");
    })
    .unwrap();

    // 4. Test multi-file WorkspaceEdit (updates open main.py in memory + unopened helper.py on disk).
    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        let item = editor
            .read(cx)
            .code_action_menu_state()
            .items
            .iter()
            .find(|i| i.action.title == "Multi-file refactor")
            .expect("multi-file action present")
            .clone();
        editor.update(cx, |s, cx| {
            s.perform_code_action(&item, window, cx);
        });
    })
    .unwrap();

    wait_until(
        cx,
        "multi-file edit updates open tab and unopened disk file",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let editor = wb.read(cx).active_editor_state().unwrap().clone();
                editor.read(cx).value() == "clean = 1\n" && wb.read(cx).is_active_dirty()
            })
            .unwrap()
        },
    );
    assert_eq!(
        std::fs::read_to_string(repo_dir.join("helper.py")).expect("read helper.py"),
        "def helper()\n"
    );

    // 5. Verify symlink escaping Project root is also rejected by resolve_project_uri.
    if !cfg!(windows) {
        use std::str::FromStr;
        let escape_link = repo_dir.join("escape_link.txt");
        let status = oxide_platform::command::os_command("ln")
            .arg("-s")
            .arg(&outside_file)
            .arg(&escape_link)
            .status()
            .expect("ln -s");
        assert!(status.success(), "ln -s must succeed");
        let link_url = url::Url::from_file_path(&escape_link).expect("link url");
        let link_uri = lsp_types::Uri::from_str(link_url.as_str()).expect("lsp uri");
        let err = oxide_code::workspace_edit::resolve_project_uri(
            repo_dir.to_str().expect("utf8 root"),
            &link_uri,
        )
        .expect_err("symlink escaping project must be rejected");
        assert!(
            err.contains("outside Project root"),
            "unexpected err: {err}"
        );
    }
}

#[gpui_kit::test]
fn terminal_priority_prevents_mod_dot_from_opening_code_actions(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let outside_uri = "file:///tmp/outside.py";
    write_code_action_fixture_lsp(temp.path(), outside_uri);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("term-priority-dot");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "broken = 1\n").expect("write main.py");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes(mod_dot_keystroke());
    window.run_until_parked();

    window.read_entity(&shell, |s, cx| {
        if let Some(view) = s.code_view_for_project(project.id)
            && let Some(editor) = view.read(cx).active_editor_state()
        {
            assert!(
                !editor.read(cx).code_action_menu_state().open,
                "Mod+. must not open Code Actions when Terminal has focus"
            );
        }
    });
}

#[gpui_kit::test]
fn code_workbench_bracket_matching_jump_rainbow_colorization_and_word_occurrences(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let code =
        "fn demo(val: i32) {\n    let s = \"(\";\n    let x = val;\n    let val_copy = x;\n}\n";
    std::fs::write(repo_dir.join("visuals.rs"), code).expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restrict project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage.clone(), cx));

    let (wb, window) = cx.add_window_view(|_, cx| {
        CodeWorkbenchView::new(
            project.id,
            repo_dir.to_string_lossy().to_string(),
            Rc::new(|_, _| {}),
            cx,
        )
    });
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("visuals.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    let editor_state = window.read_entity(&wb, |view, _| {
        view.active_editor_state().expect("editor state").clone()
    });

    // 1. Bracket pair colorization is active by default.
    let color_ranges = window.read_entity(&wb, |view, cx| view.active_bracket_color_ranges(cx));
    assert_eq!(
        color_ranges.len(),
        4,
        "two balanced pairs = 4 bracket ranges"
    );

    // 2. Cursor at `(` of `fn demo(val: i32)` highlights both `(` and `)`.
    let open_paren = code.find('(').unwrap();
    let close_paren = code.find(')').unwrap();
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(open_paren..open_paren, cx);
            s.focus(win, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();

    let match_ranges = window.read_entity(&wb, |view, cx| view.active_bracket_match_ranges(cx));
    assert_eq!(
        match_ranges,
        vec![open_paren..open_paren + 1, close_paren..close_paren + 1]
    );

    // 3. Mod+Shift+\ jumps to the matching `)` and back to `(`.
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    window.simulate_keystrokes(&format!("{mod_key}-shift-\\"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.cursor(), close_paren);
    });

    window.simulate_keystrokes(&format!("{mod_key}-shift-\\"));
    window.run_until_parked();
    window.read_entity(&editor_state, |s, _| {
        assert_eq!(s.cursor(), open_paren);
    });

    // 4. Cursor on `(` inside string literal does not highlight brackets.
    let string_paren = code.find("\"(").unwrap() + 1;
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(string_paren..string_paren, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();
    let string_match = window.read_entity(&wb, |view, cx| view.active_bracket_match_ranges(cx));
    assert!(string_match.is_empty());

    // 5. Cursor on `val` highlights both whole-word `val` occurrences (not `val_copy`).
    let val_pos = code.find("val: i32").unwrap() + 1;
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(val_pos..val_pos, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();
    let word_ranges = window.read_entity(&wb, |view, cx| view.active_word_occurrence_ranges(cx));
    assert_eq!(word_ranges.len(), 2);
    for r in &word_ranges {
        assert_eq!(&code[r.clone()], "val");
    }

    // Moving cursor to `=` clears word occurrences.
    let eq_pos = code.find("= val").unwrap();
    window.update(|win, cx| {
        editor_state.update(cx, |s, cx| {
            s.set_selected_range(eq_pos..eq_pos, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();
    let cleared_words = window.read_entity(&wb, |view, cx| view.active_word_occurrence_ranges(cx));
    assert!(cleared_words.is_empty());

    // 6. Toggling bracket_pair_colorization clears and restores bracket colors, and theme switching works.
    oxide_app_lib::preferences::set_code_editor(
        &storage,
        &oxide_app_lib::preferences::CodeEditorSettings {
            bracket_pair_colorization: false,
            ..Default::default()
        },
    );
    window.update(|win, cx| {
        wb.update(cx, |view, cx| view.reload_settings(win, cx));
        win.render_frame(cx);
    });
    window.run_until_parked();
    assert!(
        window
            .read_entity(&wb, |view, cx| view.active_bracket_color_ranges(cx))
            .is_empty()
    );

    oxide_app_lib::preferences::set_code_editor(
        &storage,
        &oxide_app_lib::preferences::CodeEditorSettings {
            bracket_pair_colorization: true,
            ..Default::default()
        },
    );
    window.update(|win, cx| {
        wb.update(cx, |view, cx| view.reload_settings(win, cx));
        let light = oxide_app_lib::theme::Appearance {
            theme_name: THEME_OXIDE_LIGHT.to_string(),
            ..Default::default()
        };
        oxide_app_lib::theme::apply_theme(light, cx);
        win.render_frame(cx);
    });
    window.run_until_parked();
    assert_eq!(
        window
            .read_entity(&wb, |view, cx| view.active_bracket_color_ranges(cx))
            .len(),
        4
    );
}

#[gpui_kit::test]
fn code_workbench_live_settings_reconciliation_and_backward_compat(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {\n    let a = 1;\n}\n")
        .expect("write file");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restrict project");

    // Legacy JSON with removed Monaco-only keys loads cleanly.
    let legacy_json = r#"{
        "tabSize": 4,
        "insertSpaces": true,
        "wordWrap": "off",
        "lineNumbers": "on",
        "minimap": true,
        "stickyScroll": true,
        "renderWhitespace": "selection",
        "bracketPairColorization": true,
        "fontLigatures": true,
        "autoIndent": "full",
        "formatOnPaste": true,
        "smoothScrolling": true,
        "scrollBeyondLastLine": false,
        "cursorStyle": "block",
        "cursorBlinking": "solid",
        "lineHeight": 0.0
    }"#;
    let parsed: oxide_app_lib::preferences::CodeEditorSettings =
        serde_json::from_str(legacy_json).expect("legacy settings JSON must deserialize");
    assert!(parsed.indent_guides);

    let storage = UiStorage::in_memory();
    oxide_app_lib::preferences::set_code_editor(&storage, &parsed);
    cx.update(|cx| init_app(&core, storage.clone(), cx));

    let (wb, window) = cx.add_window_view(|_, cx| {
        CodeWorkbenchView::new(
            project.id,
            repo_dir.to_string_lossy().to_string(),
            Rc::new(|_, _| {}),
            cx,
        )
    });
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    // Update render_whitespace, indent_guides, scroll_beyond_last_line, line_height and reload live.
    oxide_app_lib::preferences::set_code_editor(
        &storage,
        &oxide_app_lib::preferences::CodeEditorSettings {
            render_whitespace: oxide_app_lib::preferences::RenderWhitespaceOption::All,
            indent_guides: false,
            scroll_beyond_last_line: true,
            line_height: 1.6,
            ..Default::default()
        },
    );

    window.update(|win, cx| {
        wb.update(cx, |view, cx| view.reload_settings(win, cx));
        win.render_frame(cx);
    });
    window.run_until_parked();

    window.read_entity(&wb, |view, _| {
        let s = view.settings();
        assert_eq!(
            s.render_whitespace,
            oxide_app_lib::preferences::RenderWhitespaceOption::All
        );
        assert!(!s.indent_guides);
        assert!(s.scroll_beyond_last_line);
        assert_eq!(s.line_height, 1.6);
    });
}

fn write_nav_fixture_lsp(home_dir: &std::path::Path, repo_dir: &std::path::Path) {
    let script_path = home_dir.join("nav_fixture_lsp.py");
    let canonical_repo = std::fs::canonicalize(repo_dir).unwrap_or_else(|_| repo_dir.to_path_buf());
    let lib_uri = url::Url::from_file_path(canonical_repo.join("lib.py"))
        .expect("lib.py uri")
        .to_string();
    let main_uri = url::Url::from_file_path(canonical_repo.join("main.py"))
        .expect("main.py uri")
        .to_string();
    let outside_uri = "file:///etc/passwd";
    let script = format!(
        r#"import json
import sys

docs = {{}}
LIB_URI = {lib_uri:?}
MAIN_URI = {main_uri:?}
OUTSIDE_URI = {outside_uri:?}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "hoverProvider": True,
                    "definitionProvider": True
                }}
            }}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/definition":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        line = pos["line"]
        if uri == MAIN_URI and line == 1:
            result = [{{
                "uri": LIB_URI,
                "range": {{"start": {{"line": 2, "character": 8}}, "end": {{"line": 2, "character": 14}}}}
            }}]
        elif uri == MAIN_URI and line == 2:
            result = [{{
                "uri": OUTSIDE_URI,
                "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 1}}}}
            }}]
        elif uri == MAIN_URI and line == 3:
            result = [{{
                "uri": MAIN_URI,
                "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 4}}}}
            }}]
        else:
            result = []
        send({{"jsonrpc": "2.0", "id": request["id"], "result": result}})
    elif method == "textDocument/hover":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        text = docs.get(uri, "")
        lines = text.splitlines()
        line_text = lines[pos["line"]] if pos["line"] < len(lines) else ""
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "contents": {{"kind": "markdown", "value": f"Hover: {{line_text.strip()}}"}}
            }}
        }})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write nav_fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

#[gpui_kit::test]
fn code_workbench_cross_file_go_to_definition_unfolds_and_rejects_outside_root(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("goto-def-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    write_nav_fixture_lsp(temp.path(), &repo_dir);

    std::fs::write(
        repo_dir.join("main.py"),
        "from lib import helper\nhelper()\noutside()\nhelper()\n",
    )
    .expect("write main.py");
    std::fs::write(
        repo_dir.join("lib.py"),
        "def wrapper():\n    x = 1\n    def helper():\n        return 42\n    return helper\n",
    )
    .expect("write lib.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    // Open lib.py first and fold `def wrapper():` at line 0 so line 2 is hidden.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("lib.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "lib.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_editor_state()
                .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("lib.py editor").clone();
            editor.update(cx, |s, cx| {
                s.set_folded(0, true, cx);
            });
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready & main.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view.active_path() == Some("main.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Place cursor on `outside()` at line 2, col 1 and press F12 -> must be rejected.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("main.py editor").clone();
            editor.update(cx, |s, cx| {
                s.set_cursor_position(EditorPosition::new(2, 1), window, cx);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();

    let mut win_cx = gpui_kit::VisualTestContext::from_window(handle, cx);
    win_cx.simulate_keystrokes("f12");
    win_cx.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(100));
    win_cx.run_until_parked();

    win_cx.read_entity(&wb, |view, _| {
        assert_eq!(
            view.active_path(),
            Some("main.py"),
            "file:// URI outside Project root must not open"
        );
    });

    // Now place cursor on `helper()` at line 1, col 1 and press F12 -> jumps to lib.py (2, 8) and unfolds!
    win_cx
        .update_window(handle, |_, window, cx| {
            wb.update(cx, |view, cx| {
                let editor = view.active_editor_state().expect("main.py editor").clone();
                editor.update(cx, |s, cx| {
                    s.set_cursor_position(EditorPosition::new(1, 1), window, cx);
                });
            });
            window.render_frame(cx);
        })
        .unwrap();

    win_cx.simulate_keystrokes("f12");
    wait_until(cx, "cross-file go to definition switches to lib.py", |cx| {
        wb.read_with(cx, |view, _| view.active_path() == Some("lib.py"))
    });

    cx.update_window(handle, |_, _, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("lib.py editor").clone();
            editor.update(cx, |s, cx| {
                assert_eq!(s.cursor_position(), EditorPosition::new(2, 8));
                assert!(
                    !s.unfold_at(EditorPosition::new(2, 8), cx),
                    "target line in lib.py must already be unfolded after Go to Definition"
                );
            });
        });
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_navigation_history_back_and_forward_across_files(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("nav-history-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    write_nav_fixture_lsp(temp.path(), &repo_dir);

    std::fs::write(
        repo_dir.join("main.py"),
        "def local_fn():\n    helper()\n    return 1\nlocal_fn()\n",
    )
    .expect("write main.py");
    std::fs::write(
        repo_dir.join("lib.py"),
        "def wrapper():\n    x = 1\n    def helper():\n        return 42\n    return helper\n",
    )
    .expect("write lib.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready & main.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view.active_path() == Some("main.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // 1. Same-file Go to Definition from main.py (3, 2) -> (0, 0).
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("main.py editor").clone();
            editor.update(cx, |s, cx| {
                s.set_cursor_position(EditorPosition::new(3, 2), window, cx);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();

    let mut win_cx = gpui_kit::VisualTestContext::from_window(handle, cx);
    win_cx.simulate_keystrokes("f12");
    wait_until(cx, "same-file go to definition moves to (0, 0)", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_path() == Some("main.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| s.read(cx).cursor_position() == EditorPosition::new(0, 0))
        })
    });

    // 2. Cross-file Go to Definition from main.py (1, 4) -> lib.py (2, 8).
    win_cx
        .update_window(handle, |_, window, cx| {
            wb.update(cx, |view, cx| {
                let editor = view.active_editor_state().expect("main.py editor").clone();
                editor.update(cx, |s, cx| {
                    s.set_cursor_position(EditorPosition::new(1, 4), window, cx);
                });
            });
            window.render_frame(cx);
        })
        .unwrap();

    win_cx.simulate_keystrokes("f12");
    wait_until(cx, "cross-file go to definition moves to lib.py", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_path() == Some("lib.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| s.read(cx).cursor_position() == EditorPosition::new(2, 8))
        })
    });

    let back_key = if cfg!(target_os = "macos") {
        "ctrl--"
    } else {
        "alt-left"
    };
    let forward_key = if cfg!(target_os = "macos") {
        "ctrl-shift--"
    } else {
        "alt-right"
    };

    // 3. Go Back -> main.py (1, 4).
    win_cx.simulate_keystrokes(back_key);
    win_cx.run_until_parked();
    win_cx.read_entity(&wb, |view, cx| {
        assert_eq!(view.active_path(), Some("main.py"));
        let pos = view
            .active_editor_state()
            .expect("main.py editor")
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(1, 4));
    });

    // 4. Go Back again -> main.py (3, 2).
    win_cx.simulate_keystrokes(back_key);
    win_cx.run_until_parked();
    win_cx.read_entity(&wb, |view, cx| {
        assert_eq!(view.active_path(), Some("main.py"));
        let pos = view
            .active_editor_state()
            .expect("main.py editor")
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(3, 2));
    });

    // 5. Go Forward -> main.py (1, 4).
    win_cx.simulate_keystrokes(forward_key);
    win_cx.run_until_parked();
    win_cx.read_entity(&wb, |view, cx| {
        assert_eq!(view.active_path(), Some("main.py"));
        let pos = view
            .active_editor_state()
            .expect("main.py editor")
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(1, 4));
    });

    // 6. Go Forward again -> lib.py (2, 8).
    win_cx.simulate_keystrokes(forward_key);
    win_cx.run_until_parked();
    win_cx.read_entity(&wb, |view, cx| {
        assert_eq!(view.active_path(), Some("lib.py"));
        let pos = view
            .active_editor_state()
            .expect("lib.py editor")
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(2, 8));
    });

    // 7. Problems jump_to records origin in navigation history.
    win_cx
        .update_window(handle, |_, window, cx| {
            wb.update(cx, |view, cx| {
                view.jump_to("main.py", 0, 4, window, cx);
            });
        })
        .unwrap();
    win_cx.run_until_parked();
    win_cx.simulate_keystrokes(back_key);
    win_cx.run_until_parked();
    win_cx.read_entity(&wb, |view, cx| {
        assert_eq!(view.active_path(), Some("lib.py"));
        let pos = view
            .active_editor_state()
            .expect("lib.py editor")
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(2, 8));
    });
}

#[gpui_kit::test]
fn code_workbench_keyboard_show_hover_flushes_did_change(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("hover-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    write_nav_fixture_lsp(temp.path(), &repo_dir);

    std::fs::write(repo_dir.join("main.py"), "initial_symbol\n").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready & main.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view.active_path() == Some("main.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Mutate buffer without saving and immediately trigger keyboard Show Hover (Mod+Alt+I).
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("main.py editor").clone();
            editor.update(cx, |s, cx| {
                s.replace_all("unsaved_symbol_name\n", window, cx);
                s.set_cursor_position(EditorPosition::new(0, 3), window, cx);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();

    let mut win_cx = gpui_kit::VisualTestContext::from_window(handle, cx);
    win_cx.simulate_keystrokes("alt-secondary-i");

    wait_until(cx, "hover popover opens with flushed buffer text", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_editor_state().is_some_and(|s| {
                s.read(cx).hover_popover().is_some_and(|pop| {
                    format!("{:?}", pop.hover.contents).contains("unsaved_symbol_name")
                })
            })
        })
    });
}

#[gpui_kit::test]
fn goto_def_hover_and_nav_history_respect_terminal_priority_in_workspace_shell(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("term-prio-nav-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    write_nav_fixture_lsp(temp.path(), &repo_dir);

    std::fs::write(
        repo_dir.join("main.py"),
        "from lib import helper\nhelper()\n",
    )
    .expect("write main.py");
    std::fs::write(
        repo_dir.join("lib.py"),
        "def wrapper():\n    x = 1\n    def helper():\n        return 42\n    return helper\n",
    )
    .expect("write lib.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    // Open main.py in Code, then jump to lib.py so nav_back is populated.
    let code_view = window.read_entity(&shell, |s, _| {
        s.code_view_for_project(project.id)
            .expect("code view")
            .clone()
    });
    window.update(|win, cx| {
        code_view.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    });
    wait_until(window, "python server ready in shell", |cx| {
        code_view.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    window.update(|win, cx| {
        code_view.update(cx, |view, cx| {
            view.jump_to("lib.py", 2, 8, win, cx);
        });
    });
    wait_until(window, "lib.py loaded in shell", |cx| {
        code_view.read_with(cx, |view, cx| {
            view.active_path() == Some("lib.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Focus the Terminal.
    window.update(|win, cx| {
        win.render_frame(cx);
        win.click(("terminal-session", tab_id), cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    let back_key = if cfg!(target_os = "macos") {
        "ctrl--"
    } else {
        "alt-left"
    };
    let forward_key = if cfg!(target_os = "macos") {
        "ctrl-shift--"
    } else {
        "alt-right"
    };

    window.simulate_keystrokes("f12");
    window.simulate_keystrokes("alt-secondary-i");
    window.simulate_keystrokes(back_key);
    window.simulate_keystrokes(forward_key);
    window.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(80));
    window.run_until_parked();

    window.read_entity(&code_view, |view, cx| {
        assert_eq!(
            view.active_path(),
            Some("lib.py"),
            "Go Back / Go Forward / Go to Definition must not fire when Terminal has focus"
        );
        let editor = view.active_editor_state().expect("lib.py editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(2, 8));
        assert!(
            editor.hover_popover().is_none(),
            "Show Hover must not open when Terminal has focus"
        );
    });
}

fn write_intelligence_fixture_lsp(home_dir: &std::path::Path, advertise_capabilities: bool) {
    let script_path = home_dir.join("intel_fixture_lsp.py");
    let caps_json = if advertise_capabilities {
        r#"{
            "textDocumentSync": 1,
            "signatureHelpProvider": {
                "triggerCharacters": ["(", ","],
                "retriggerCharacters": [","]
            },
            "semanticTokensProvider": {
                "legend": {
                    "tokenTypes": ["function", "parameter", "variable"],
                    "tokenModifiers": ["declaration"]
                },
                "range": True,
                "full": {"delta": False}
            },
            "colorProvider": True
        }"#
    } else {
        r#"{
            "textDocumentSync": 1
        }"#
    };

    let script = format!(
        r#"import json
import sys

docs = {{}}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{"capabilities": {caps_json}}}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/signatureHelp":
        uri = request["params"]["textDocument"]["uri"]
        pos = request["params"]["position"]
        text = docs.get(uri, "")
        lines = text.splitlines()
        line_text = lines[pos["line"]] if pos["line"] < len(lines) else ""
        before = line_text[:pos["character"]]
        active_param = before.count(",")
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "signatures": [
                    {{
                        "label": "greet(name: str, count: int)",
                        "documentation": "Greets a user.",
                        "parameters": [
                            {{"label": "name: str", "documentation": "User name"}},
                            {{"label": "count: int", "documentation": "Repeat count"}}
                        ]
                    }},
                    {{
                        "label": "greet(name: str)",
                        "documentation": "Single-arg overload.",
                        "parameters": [
                            {{"label": "name: str"}}
                        ]
                    }}
                ],
                "activeSignature": 0,
                "activeParameter": min(active_param, 1)
            }}
        }})
    elif method == "textDocument/semanticTokens/range":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "data": [0, 4, 5, 0, 0]
            }}
        }})
    elif method == "textDocument/documentColor":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": [
                {{
                    "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 4}}}},
                    "color": {{"red": 1.0, "green": 0.0, "blue": 0.0, "alpha": 1.0}}
                }}
            ]
        }})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write intel_fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

#[gpui_kit::test]
fn code_workbench_signature_help_trigger_parameter_highlight_and_dismissal(
    cx: &mut TestAppContext,
) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_intelligence_fixture_lsp(temp.path(), true);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("sig-help-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "greet").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (sig help)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |state, cx| {
            state.set_cursor_position(gpui_kit::component::input::Position::new(0, 5), window, cx);
            state.focus(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    // Typing '(' triggers signatureHelp with active parameter 0.
    cx.simulate_keystrokes(handle, "(");
    wait_until(cx, "signature help popover open on '('", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).signature_help().is_some()
        })
        .unwrap()
    });
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let sig = wb.read(cx).signature_help().expect("sig help");
        assert_eq!(sig.help.signatures.len(), 2);
        assert_eq!(sig.help.active_parameter, Some(0));
    })
    .unwrap();

    // Typing ',' advances active parameter to 1.
    cx.simulate_keystrokes(handle, "a ,");
    wait_until(
        cx,
        "signature help activeParameter updates to 1 on ','",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                wb.read(cx)
                    .signature_help()
                    .and_then(|s| s.help.active_parameter)
                    == Some(1)
            })
            .unwrap()
        },
    );

    // Escape dismisses signature help.
    cx.simulate_keystrokes(handle, "escape");
    wait_until(cx, "signature help dismissed on Escape", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).signature_help().is_none()
        })
        .unwrap()
    });

    // Mod+Shift+Space manually re-triggers signature help.
    cx.simulate_keystrokes(handle, "shift-secondary-space");
    wait_until(cx, "signature help re-opens on Mod+Shift+Space", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).signature_help().is_some()
        })
        .unwrap()
    });

    // Typing ')' dismisses signature help.
    cx.simulate_keystrokes(handle, ")");
    wait_until(cx, "signature help dismissed on ')'", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).signature_help().is_none()
        })
        .unwrap()
    });
}

#[gpui_kit::test]
fn code_workbench_semantic_tokens_and_document_colors_with_theme_switch(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;
    use oxide_app_lib::theme::{Appearance, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT, apply_theme};

    let temp = tempfile::tempdir().expect("tempdir");
    write_intelligence_fixture_lsp(temp.path(), true);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("sem-color-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "def greet():\n    pass\n").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (sem+color)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap();
        let state = editor.read(cx);
        assert!(
            state.lsp().semantic_tokens_provider.is_some(),
            "semantic_tokens_provider must be wired when server advertises legend"
        );
        assert!(
            state.lsp().document_color_provider.is_some(),
            "document_color_provider must be wired when server advertises colorProvider"
        );
    })
    .unwrap();

    // Advance past gpui-base's 100ms debounce so semantic tokens and document colors resolve.
    for _ in 0..10 {
        cx.background_executor
            .advance_clock(std::time::Duration::from_millis(25));
        cx.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(25));
    }

    // Switch between Oxide Dark and Oxide Light themes and render without error.
    cx.update_window(handle, |_, window, cx| {
        apply_theme(
            Appearance {
                theme_name: THEME_OXIDE_LIGHT.to_string(),
                ..Default::default()
            },
            cx,
        );
        window.render_frame(cx);
        apply_theme(
            Appearance {
                theme_name: THEME_OXIDE_DARK.to_string(),
                ..Default::default()
            },
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn code_workbench_unsupported_lsp_capabilities_degrade_silently(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_intelligence_fixture_lsp(temp.path(), false);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("unsupported-caps-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "foo").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python server ready (unsupported caps)", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("python") == LanguageServerStatus::Ready
        })
        .unwrap()
    });

    cx.update_window(handle, |_, window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |state, cx| {
            assert!(state.lsp().semantic_tokens_provider.is_none());
            assert!(state.lsp().document_color_provider.is_none());
            state.set_cursor_position(gpui_kit::component::input::Position::new(0, 3), window, cx);
            state.focus(window, cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "( x )");
    cx.simulate_keystrokes(handle, "shift-secondary-space");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(wb.read(cx).signature_help().is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn mod_shift_space_respects_terminal_priority_in_workspace_shell(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    write_intelligence_fixture_lsp(temp.path(), true);
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("term-prio-sig-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.py"), "greet()").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes("shift-secondary-space");
    window.run_until_parked();
    window.read_entity(&shell, |s, cx| {
        if let Some(view) = s.code_view_for_project(project.id) {
            assert!(
                view.read(cx).signature_help().is_none(),
                "Mod+Shift+Space must not trigger Signature Help when Terminal has focus"
            );
        }
    });
}

fn write_diagnostics_fixture_lsp(home: &std::path::Path) {
    let script_path = home.join("diag_fixture_lsp.py");
    let script = r#"import json
import sys

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(payload)}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {
                "capabilities": {
                    "textDocumentSync": 1,
                    "completionProvider": {}
                }
            },
        })
    elif method in ("textDocument/didOpen", "textDocument/didChange"):
        params = request["params"]
        uri = params["textDocument"]["uri"]
        text = params.get("textDocument", {}).get("text", "")
        if method.endswith("didChange"):
            text = params["contentChanges"][0]["text"]
        diags = []
        if uri.endswith("main.py") and "broken_err" in text:
            diags = [
                {
                    "range": {"start": {"line": 6, "character": 0}, "end": {"line": 6, "character": 6}},
                    "severity": 2,
                    "source": "ruff",
                    "code": "W002",
                    "message": "unused warning",
                },
                {
                    "range": {"start": {"line": 2, "character": 4}, "end": {"line": 2, "character": 14}},
                    "severity": 1,
                    "source": "pyright",
                    "code": "E001",
                    "message": "type error",
                },
            ]
        elif uri.endswith("other.py"):
            diags = [
                {
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 3}},
                    "severity": 1,
                    "source": "pyright",
                    "code": "E002",
                    "message": "other error",
                }
            ]
        send({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": {"uri": uri, "diagnostics": diags},
        })
    elif "id" in request:
        send({"jsonrpc": "2.0", "id": request["id"], "result": None})
"#;
    std::fs::write(&script_path, script).expect("write diag_fixture_lsp.py");
    let config = serde_json::json!({
        "python": {
            "command": "python",
            "args": [script_path.to_string_lossy()],
            "interpreter": null
        }
    });
    std::fs::write(
        home.join("language-servers.json"),
        serde_json::to_string_pretty(&config).expect("serialize lsp config"),
    )
    .expect("write language-servers.json");
}

#[gpui_kit::test]
fn lsp_diagnostics_populate_markers_hover_f8_unfold_and_problems_filters(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use lsp_types::DiagnosticSeverity as LspSeverity;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_diagnostics_fixture_lsp(temp.path());
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("diag-lsp-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("main.py"),
        "def foo():\n    x = 1\n    broken_err\n    return x\n\n\nunused\n",
    )
    .expect("write main.py");
    std::fs::write(repo_dir.join("other.py"), "bad\n").expect("write other.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("other.py".to_string(), true, window, cx);
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python LSP ready and diagnostics published", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let view = wb.read(cx);
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view.active_diagnostics().len() == 2
                && view.all_problems_diagnostics().len() == 3
        })
        .unwrap()
    });

    // Verify gutter, overview-ruler markers, and hover metadata.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let view = wb.read(cx);
        assert_eq!(view.active_gutter_ranges(cx).len(), 2);
        assert_eq!(view.active_overview_ruler_ranges(cx).len(), 2);

        let editor = view.active_editor_state().expect("active editor").read(cx);
        let diag_set = editor.diagnostics().expect("diagnostic set");
        assert_eq!(diag_set.len(), 2);
        let first_msg = diag_set
            .iter()
            .next()
            .expect("first diag")
            .message
            .to_string();
        assert!(
            first_msg.contains("pyright(E001)") || first_msg.contains("ruff(W002)"),
            "hover diagnostic message should include source(code), got: {first_msg}"
        );
    })
    .unwrap();

    // Fold all and focus editor, then cycle F8 / Shift+F8.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            let ed = view.active_editor_state().expect("active editor").clone();
            ed.update(cx, |s, cx| {
                s.fold_all(cx);
                s.set_cursor_position(EditorPosition::new(0, 0), window, cx);
                s.focus(window, cx);
            });
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "f8");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pos = wb
            .read(cx)
            .active_editor_state()
            .unwrap()
            .read(cx)
            .cursor_position();
        assert_eq!(
            pos,
            EditorPosition::new(2, 4),
            "F8 should jump to line 2 and unfold"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "f8");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pos = wb
            .read(cx)
            .active_editor_state()
            .unwrap()
            .read(cx)
            .cursor_position();
        assert_eq!(
            pos,
            EditorPosition::new(6, 0),
            "second F8 should jump to line 6"
        );
    })
    .unwrap();

    // Wrap around forward, then backward with Shift+F8.
    cx.simulate_keystrokes(handle, "f8");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pos = wb
            .read(cx)
            .active_editor_state()
            .unwrap()
            .read(cx)
            .cursor_position();
        assert_eq!(pos, EditorPosition::new(2, 4), "F8 should wrap to line 2");
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "shift-f8");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let pos = wb
            .read(cx)
            .active_editor_state()
            .unwrap()
            .read(cx)
            .cursor_position();
        assert_eq!(
            pos,
            EditorPosition::new(6, 0),
            "Shift+F8 should wrap back to line 6"
        );
    })
    .unwrap();

    // Open Problems drawer and verify sorting + filters + click-to-jump.
    cx.update_window(handle, |_, window, cx| {
        window.click("code-problems-toggle", cx);
        window.render_frame(cx);
        let all = wb.read(cx).all_problems_diagnostics();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].diagnostic.severity, Some(LspSeverity::ERROR));
        assert_eq!(all[1].diagnostic.severity, Some(LspSeverity::ERROR));
        assert_eq!(all[2].diagnostic.severity, Some(LspSeverity::WARNING));

        window.click("problems-filter-errors", cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).filtered_problems_diagnostics().len(), 2);

        window.click("problems-filter-warnings", cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).filtered_problems_diagnostics().len(), 1);

        window.click("problems-filter-info", cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).filtered_problems_diagnostics().len(), 0);

        window.click("problems-filter-all", cx);
        window.click("problems-scope-current", cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).filtered_problems_diagnostics().len(), 2);

        window.click("problems-scope-all", cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).filtered_problems_diagnostics().len(), 3);

        // Click the second error row (other.py).
        window.click(("problem-row", 1usize), cx);
        window.render_frame(cx);
        assert_eq!(wb.read(cx).active_path(), Some("other.py"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn treesitter_syntax_diagnostics_fallback_appears_clears_on_fix_and_suppresses_on_ready_lsp(
    cx: &mut TestAppContext,
) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    write_diagnostics_fixture_lsp(temp.path());
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("ts-fallback-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("bad.json"), "{\"a\": }").expect("write bad.json");
    std::fs::write(repo_dir.join("main.py"), "def broken(\n").expect("write main.py");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restrict project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    // 1. Malformed JSON (no LSP) surfaces tree-sitter diagnostics after debounce.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("bad.json".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(cx, "tree-sitter diagnostic appears on bad.json", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let view = wb.read(cx);
            let diags = view.active_diagnostics();
            !diags.is_empty()
                && diags[0].source.as_deref() == Some("tree-sitter")
                && !view.active_gutter_ranges(cx).is_empty()
                && !view.active_overview_ruler_ranges(cx).is_empty()
        })
        .unwrap()
    });

    // Fixing bad.json clears the syntax diagnostic.
    cx.update_window(handle, |_, window, cx| {
        let ed = wb.read(cx).active_editor_state().unwrap().clone();
        ed.update(cx, |s, cx| {
            s.replace_all("{\"a\": 1}", window, cx);
        });
    })
    .unwrap();

    wait_until(
        cx,
        "tree-sitter diagnostic clears when JSON is valid",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                wb.read(cx).active_diagnostics().is_empty()
            })
            .unwrap()
        },
    );

    // 2. Restricted Mode Python file surfaces tree-sitter diagnostics, then clears once LSP is Ready.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, window, cx);
        });
    })
    .unwrap();

    wait_until(
        cx,
        "tree-sitter diagnostic appears on main.py in Restricted Mode",
        |cx| {
            cx.update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                let diags = wb.read(cx).active_diagnostics();
                !diags.is_empty() && diags[0].source.as_deref() == Some("tree-sitter")
            })
            .unwrap()
        },
    );

    // Trust project -> fixture Python LSP starts -> Ready suppresses tree-sitter diagnostics.
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.trust_project(cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    wait_until(cx, "Ready LSP suppresses tree-sitter fallback", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let view = wb.read(cx);
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_diagnostics()
                    .iter()
                    .all(|d| d.source.as_deref() != Some("tree-sitter"))
        })
        .unwrap()
    });
}

#[gpui_kit::test]
fn f8_problem_navigation_respects_terminal_priority_in_workspace_shell(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("f8-term-prio");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("bad.json"), "\n{\"a\": }").expect("write bad.json");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        let code_view = shell.read(cx).code_view_for_project(project.id).cloned();
        if let Some(code_view) = code_view {
            code_view.update(cx, |v, cx| {
                v.open_file("bad.json".to_string(), true, window, cx);
            });
        }
        window.click(("terminal-session", tab_id), cx);
        window.render_frame(cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes("f8");
    window.simulate_keystrokes("shift-f8");
    window.run_until_parked();

    window.read_entity(&shell, |s, cx| {
        if let Some(view) = s.code_view_for_project(project.id)
            && let Some(editor) = view.read(cx).active_editor_state()
        {
            assert_eq!(
                editor.read(cx).cursor_position(),
                EditorPosition::new(0, 0),
                "F8/Shift+F8 must not move Code cursor when Terminal has focus"
            );
        }
    });
}

fn write_rename_format_fixture_lsp(
    home_dir: &std::path::Path,
    outside_uri: &str,
    formatting_supported: bool,
    log_path: &std::path::Path,
) {
    let script_path = home_dir.join("rename_format_lsp.py");
    let script = format!(
        r##"import json
import os
import sys
import urllib.parse
import urllib.request

OUTSIDE_URI = {outside_uri:?}
FORMATTING_SUPPORTED = {formatting_supported}
LOG_PATH = {log_path:?}
docs = {{}}

def log(entry):
    with open(LOG_PATH, "a", encoding="utf-8") as f:
        f.write(json.dumps(entry) + "\n")

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

def uri_to_path(uri):
    parsed = urllib.parse.urlparse(uri)
    return urllib.request.url2pathname(parsed.path)

def find_occurrences(text, needle):
    edits = []
    for line_idx, line in enumerate(text.splitlines()):
        start = 0
        while True:
            col = line.find(needle, start)
            if col == -1:
                break
            edits.append((line_idx, col, col + len(needle)))
            start = col + len(needle)
    return edits

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "renameProvider": {{"prepareProvider": True}},
                    "documentFormattingProvider": FORMATTING_SUPPORTED,
                }}
            }},
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        text = request["params"]["contentChanges"][0]["text"]
        docs[uri] = text
        log({{"method": method, "uri": uri, "text": text}})
    elif method == "textDocument/prepareRename":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        pos = params["position"]
        text = docs.get(uri, "")
        log({{"method": method, "uri": uri, "text": text, "position": pos}})
        lines = text.splitlines()
        line = lines[pos["line"]] if pos["line"] < len(lines) else ""
        if "cant_rename" in line:
            send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
        else:
            col = line.find("old_sym")
            if col != -1:
                send({{
                    "jsonrpc": "2.0",
                    "id": request["id"],
                    "result": {{
                        "range": {{
                            "start": {{"line": pos["line"], "character": col}},
                            "end": {{"line": pos["line"], "character": col + len("old_sym")}},
                        }},
                        "placeholder": "old_sym",
                    }},
                }})
            else:
                send({{
                    "jsonrpc": "2.0",
                    "id": request["id"],
                    "result": {{"defaultBehavior": True}},
                }})
    elif method == "textDocument/rename":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        new_name = params["newName"]
        text = docs.get(uri, "")
        log({{"method": method, "uri": uri, "newName": new_name, "text": text}})
        if "OUTSIDE_TEST" in text:
            send({{
                "jsonrpc": "2.0",
                "id": request["id"],
                "result": {{
                    "changes": {{
                        uri: [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 0}}}},
                            "newText": "# touched\n",
                        }}],
                        OUTSIDE_URI: [{{
                            "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 0, "character": 0}}}},
                            "newText": "pwned\n",
                        }}],
                    }}
                }},
            }})
        else:
            changes = {{}}
            main_edits = [
                {{
                    "range": {{"start": {{"line": l, "character": s}}, "end": {{"line": l, "character": e}}}},
                    "newText": new_name,
                }}
                for (l, s, e) in find_occurrences(text, "old_sym")
            ]
            if main_edits:
                changes[uri] = main_edits
            helper_uri = uri.rsplit("/", 1)[0] + "/helper.py"
            helper_path = uri_to_path(helper_uri)
            if os.path.exists(helper_path):
                with open(helper_path, "r", encoding="utf-8") as hf:
                    helper_text = hf.read()
                helper_edits = [
                    {{
                        "range": {{"start": {{"line": l, "character": s}}, "end": {{"line": l, "character": e}}}},
                        "newText": new_name,
                    }}
                    for (l, s, e) in find_occurrences(helper_text, "old_sym")
                ]
                if helper_edits:
                    changes[helper_uri] = helper_edits
            send({{"jsonrpc": "2.0", "id": request["id"], "result": {{"changes": changes}}}})
    elif method == "textDocument/formatting":
        params = request["params"]
        uri = params["textDocument"]["uri"]
        options = params.get("options", {{}})
        text = docs.get(uri, "")
        log({{"method": method, "uri": uri, "options": options, "text": text}})
        edits = []
        for l_idx, line in enumerate(text.splitlines()):
            if "x=1" in line:
                col = line.find("x=1")
                edits.append({{
                    "range": {{"start": {{"line": l_idx, "character": col}}, "end": {{"line": l_idx, "character": col + 3}}}},
                    "newText": "x = 1",
                }})
            if "y=2" in line:
                col = line.find("y=2")
                edits.append({{
                    "range": {{"start": {{"line": l_idx, "character": col}}, "end": {{"line": l_idx, "character": col + 3}}}},
                    "newText": "y = 2",
                }})
        send({{"jsonrpc": "2.0", "id": request["id"], "result": edits}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"##,
        outside_uri = outside_uri,
        formatting_supported = if formatting_supported {
            "True"
        } else {
            "False"
        },
        log_path = log_path.to_str().expect("utf8 log path"),
    );
    std::fs::write(&script_path, script).expect("write rename_format_lsp.py");
    let config = serde_json::json!({
        "python": {
            "command": "python",
            "args": [script_path.to_string_lossy()]
        }
    });
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::to_string_pretty(&config).expect("serialize lsp config"),
    )
    .expect("write language-servers.json");
}

#[gpui_kit::test]
fn code_workbench_rename_symbol_multi_file_and_single_undo(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");
    std::fs::create_dir_all(&outside).expect("create outside");

    let outside_file = outside.join("secret.txt");
    std::fs::write(&outside_file, "secret\n").expect("write outside");
    let outside_uri = url::Url::from_file_path(&outside_file)
        .expect("outside uri")
        .to_string();
    let log_path = home.join("lsp_log.jsonl");
    write_rename_format_fixture_lsp(&home, &outside_uri, true, &log_path);

    let main_py = repo.join("main.py");
    let helper_py = repo.join("helper.py");
    std::fs::write(&main_py, "old_sym = 1\nval = old_sym + 2\n").expect("write main.py");
    std::fs::write(&helper_py, "from main import old_sym\n").expect("write helper.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python lsp ready for rename", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Make an unsaved edit before invoking F2 so didChange flush is exercised.
    cx.update_window(handle, |_, win, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |s, cx| {
            s.focus(win, cx);
            s.set_cursor_position(EditorPosition::new(1, 17), win, cx);
            s.insert(" + 3", win, cx);
            s.set_cursor_position(EditorPosition::new(0, 2), win, cx);
        });
        win.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "f2");
    wait_until(cx, "rename prompt opens pre-filled", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            wb.read_with(cx, |view, cx| {
                view.is_rename_prompt_open()
                    && view.rename_prompt_value(cx).as_deref() == Some("old_sym")
            })
        })
        .unwrap()
    });

    // Escape cancels without mutating.
    cx.simulate_keystrokes(handle, "escape");
    wait_until(cx, "escape closes rename prompt", |cx| {
        !wb.read_with(cx, |v, _| v.is_rename_prompt_open())
    });

    // Re-open with F2, type new_sym, and confirm with Enter.
    cx.simulate_keystrokes(handle, "f2");
    wait_until(cx, "rename prompt reopens", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            wb.read_with(cx, |v, _| v.is_rename_prompt_open())
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "n e w _ s y m enter");

    wait_until(cx, "multi-file rename applied", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            let editor_val = wb
                .read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .value()
                .to_string();
            let helper_disk = std::fs::read_to_string(&helper_py).unwrap_or_default();
            editor_val == "new_sym = 1\nval = new_sym + 2 + 3\n"
                && helper_disk == "from main import new_sym\n"
        })
        .unwrap()
    });

    // Single Mod+Z reverses the entire rename in the open tab.
    let undo_key = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    cx.simulate_keystrokes(handle, undo_key);
    wait_until(cx, "single undo reverts rename in open tab", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            let editor_val = wb
                .read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .value()
                .to_string();
            editor_val == "old_sym = 1\nval = old_sym + 2 + 3\n"
        })
        .unwrap()
    });

    // Verify prepareRename returning null surfaces clear feedback without opening prompt.
    cx.update_window(handle, |_, win, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |s, cx| {
            s.replace_all("cant_rename = 1\n", win, cx);
            s.set_cursor_position(EditorPosition::new(0, 2), win, cx);
        });
        win.render_frame(cx);
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "f2");
    wait_until(cx, "prepareRename null surfaces feedback", |cx| {
        wb.read_with(cx, |v, _| {
            !v.is_rename_prompt_open()
                && v.error_notice()
                    .is_some_and(|m| m.contains("Cannot rename"))
        })
    });
}

#[gpui_kit::test]
fn code_workbench_rename_rejects_outside_project_root(cx: &mut TestAppContext) {
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    let outside = temp.path().join("outside");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");
    std::fs::create_dir_all(&outside).expect("create outside");

    let outside_file = outside.join("secret.txt");
    std::fs::write(&outside_file, "secret\n").expect("write outside");
    let outside_uri = url::Url::from_file_path(&outside_file)
        .expect("outside uri")
        .to_string();
    let log_path = home.join("lsp_log.jsonl");
    write_rename_format_fixture_lsp(&home, &outside_uri, true, &log_path);

    let main_py = repo.join("main.py");
    let initial = "OUTSIDE_TEST = 1\n";
    std::fs::write(&main_py, initial).expect("write main.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python lsp ready", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    cx.update_window(handle, |_, win, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |s, cx| {
            s.focus(win, cx);
            s.set_cursor_position(EditorPosition::new(0, 2), win, cx);
        });
        win.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "f2");
    wait_until(cx, "rename prompt opens", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            wb.read_with(cx, |v, _| v.is_rename_prompt_open())
        })
        .unwrap()
    });
    cx.simulate_keystrokes(handle, "r e n a m e d enter");

    wait_until(cx, "outside-root rename rejected", |cx| {
        wb.read_with(cx, |v, _| {
            v.error_notice()
                .is_some_and(|m| m.contains("outside Project root"))
        })
    });

    assert_eq!(
        std::fs::read_to_string(&outside_file).expect("read outside"),
        "secret\n"
    );
    wb.read_with(cx, |view, cx| {
        let val = view
            .active_editor_state()
            .expect("editor")
            .read(cx)
            .value()
            .to_string();
        assert_eq!(val, initial);
    });
}

#[gpui_kit::test]
fn code_workbench_format_document_and_format_on_save(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;
    use oxide_app_lib::preferences::CodeEditorSettings;

    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");

    let log_path = home.join("lsp_log.jsonl");
    write_rename_format_fixture_lsp(&home, "file:///nonexistent", true, &log_path);

    let main_py = repo.join("main.py");
    std::fs::write(&main_py, "x=0\n").expect("write main.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    let storage_init = storage.clone();
    cx.update(|cx| init_app(&core, storage_init, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python lsp ready for format", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // 1. Shift+Alt+F formats document in a single undo transaction.
    cx.update_window(handle, |_, win, cx| {
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |s, cx| {
            s.focus(win, cx);
            s.replace_all("x=1\ny=2\n", win, cx);
        });
        win.render_frame(cx);
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "alt-shift-f");
    wait_until(cx, "Shift+Alt+F formats buffer", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .value()
                == "x = 1\ny = 2\n"
        })
        .unwrap()
    });

    // Verify formatting options & didChange flush in log.
    let log_text = std::fs::read_to_string(&log_path).expect("read log");
    let last_fmt = log_text
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .rfind(|v| v.get("method").and_then(|m| m.as_str()) == Some("textDocument/formatting"))
        .expect("formatting request logged");
    assert_eq!(last_fmt["options"]["tabSize"], 4);
    assert_eq!(last_fmt["options"]["insertSpaces"], true);
    assert_eq!(last_fmt["text"], "x=1\ny=2\n");

    // Single Mod+Z reverts formatting.
    let undo_key = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    cx.simulate_keystrokes(handle, undo_key);
    wait_until(cx, "Mod+Z reverts formatting", |cx| {
        cx.update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .value()
                == "x=1\ny=2\n"
        })
        .unwrap()
    });

    // 2. Save with format_on_save = false (default) writes unformatted text.
    let fmt_count_before = std::fs::read_to_string(&log_path)
        .expect("read log")
        .lines()
        .filter(|l| l.contains("textDocument/formatting"))
        .count();

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| view.save_active(win, cx));
    })
    .unwrap();
    wait_until(cx, "save finishes with format_on_save disabled", |cx| {
        !wb.read_with(cx, |v, _| v.is_active_dirty())
    });
    assert_eq!(
        std::fs::read_to_string(&main_py).expect("read main.py"),
        "x=1\ny=2\n"
    );
    let fmt_count_after_disabled = std::fs::read_to_string(&log_path)
        .expect("read log")
        .lines()
        .filter(|l| l.contains("textDocument/formatting"))
        .count();
    assert_eq!(fmt_count_before, fmt_count_after_disabled);

    // 3. Enable format_on_save and reload settings, edit, save -> formats before writing to disk.
    let updated_settings = CodeEditorSettings {
        format_on_save: true,
        ..Default::default()
    };
    oxide_app_lib::preferences::set_code_editor(&storage, &updated_settings);
    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.reload_settings(win, cx);
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                s.replace_all("x=1\ny=2\n# edited\n", win, cx);
            });
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.save_active(win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "format_on_save formats and writes to disk", |cx| {
        !wb.read_with(cx, |v, _| v.is_active_dirty())
            && std::fs::read_to_string(&main_py).unwrap_or_default() == "x = 1\ny = 2\n# edited\n"
    });
}

#[gpui_kit::test]
fn code_workbench_format_on_save_unsupported_server_falls_back_cleanly(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;
    use oxide_app_lib::preferences::CodeEditorSettings;

    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");

    let log_path = home.join("lsp_log.jsonl");
    write_rename_format_fixture_lsp(&home, "file:///nonexistent", false, &log_path);

    let main_py = repo.join("main.py");
    std::fs::write(&main_py, "x=0\n").expect("write main.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let storage = UiStorage::in_memory();
    let settings = CodeEditorSettings {
        format_on_save: true,
        ..Default::default()
    };
    oxide_app_lib::preferences::set_code_editor(&storage, &settings);

    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 1000., 700., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "python lsp ready", |cx| {
        wb.read_with(cx, |view, cx| {
            view.language_server_status("python") == LanguageServerStatus::Ready
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                s.replace_all("x=1\n", win, cx);
            });
        });
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.save_active(win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "save succeeds without formatting error", |cx| {
        !wb.read_with(cx, |v, _| v.is_active_dirty())
    });
    assert_eq!(
        std::fs::read_to_string(&main_py).expect("read main.py"),
        "x=1\n"
    );
    wb.read_with(cx, |view, _| {
        assert_eq!(view.error_notice(), None);
    });
}

#[gpui_kit::test]
fn rename_and_format_respect_terminal_priority_in_workspace_shell(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");

    let log_path = home.join("lsp_log.jsonl");
    write_rename_format_fixture_lsp(&home, "file:///nonexistent", true, &log_path);
    std::fs::write(repo.join("lib.py"), "old_sym=1\n").expect("write lib.py");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    let code_view = window.read_entity(&shell, |s, _| {
        s.code_view_for_project(project.id)
            .expect("code view")
            .clone()
    });

    window.update(|win, cx| {
        code_view.update(cx, |view, cx| {
            view.open_file("lib.py".to_string(), true, win, cx);
        });
    });
    wait_until(window, "lib.py loaded", |cx| {
        code_view.read_with(cx, |view, cx| {
            view.active_path() == Some("lib.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Focus the Terminal.
    window.update(|win, cx| {
        win.render_frame(cx);
        win.click(("terminal-session", tab_id), cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes("f2");
    window.simulate_keystrokes("alt-shift-f");
    window.run_until_parked();
    std::thread::sleep(std::time::Duration::from_millis(80));
    window.run_until_parked();

    window.read_entity(&code_view, |view, cx| {
        assert!(
            !view.is_rename_prompt_open(),
            "F2 must not open Rename prompt when Terminal has focus"
        );
        let editor = view.active_editor_state().expect("lib.py editor").read(cx);
        assert_eq!(editor.value().to_string(), "old_sym=1\n");
    });
}
#[gpui_kit::test]
fn code_workbench_goto_line_and_quick_open_colon_line(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::input::Position as EditorPosition;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("goto-line-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let mut content = String::new();
    for i in 1..=25 {
        if i == 12 {
            content.push_str("fn foldable() {\n");
        } else if i == 18 {
            content.push_str("}\n");
        } else {
            content.push_str(&format!("    let line_{i} = {i};\n"));
        }
    }
    std::fs::write(repo_dir.join("main.rs"), &content).expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");
    let storage = UiStorage::in_memory();
    let (wb, mut window) = open_code_workbench_window(&core, storage, project.id, &repo_dir, cx);

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });

    wait_until(&mut window, "main.rs loaded for goto line", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_editor_state()
                .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });

    // Fold lines 12..18 (0-based 11..17) and place origin cursor at (1, 2).
    window.update(|win, cx| {
        win.render_frame(cx);
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                let folded = s.set_folded(11, true, cx);
                assert!(folded, "expected fold at line 12");
                s.set_cursor_position(EditorPosition::new(1, 2), win, cx);
                s.focus(win, cx);
            });
        });
        win.render_frame(cx);
    });

    // 1. Ctrl+G -> Go to Line modal -> enter 15:4.
    window.simulate_keystrokes("ctrl-g");
    window.run_until_parked();
    window.update(|win, cx| {
        assert!(
            win.has_active_dialog(cx),
            "Ctrl+G should open Go to Line dialog"
        );
    });

    window.simulate_keystrokes("1 5 : 4 enter");
    window.run_until_parked();

    window.update(|_, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                assert_eq!(s.cursor_position(), EditorPosition::new(14, 3));
                assert!(
                    !s.unfold_at(EditorPosition::new(14, 0), cx),
                    "Go to Line must have already unfolded the region hiding line 15"
                );
            });
        });
    });

    let back_key = if cfg!(target_os = "macos") {
        "ctrl--"
    } else {
        "alt-left"
    };
    window.simulate_keystrokes(back_key);
    window.run_until_parked();
    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(1, 2));
    });

    // 2. Quick Open (:8:2) jumps directly to line 8, col 2 (0-based 7, 1) and records nav history.
    window.simulate_keystrokes("secondary-p");
    window.run_until_parked();
    window.simulate_keystrokes(": 8 : 2 enter");
    window.run_until_parked();

    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(7, 1));
    });

    window.simulate_keystrokes(back_key);
    window.run_until_parked();
    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(1, 2));
    });
}

fn write_symbol_fixture_lsp(home_dir: &std::path::Path, repo_dir: &std::path::Path) {
    let script_path = home_dir.join("symbol_fixture_lsp.py");
    let main_uri = url::Url::from_file_path(repo_dir.join("src/nested/main.py"))
        .expect("main.py uri")
        .to_string();
    let flat_uri = url::Url::from_file_path(repo_dir.join("flat.py"))
        .expect("flat.py uri")
        .to_string();
    let script = format!(
        r#"import json
import sys

docs = {{}}
MAIN_URI = {main_uri:?}
FLAT_URI = {flat_uri:?}

def send(value):
    payload = json.dumps(value, ensure_ascii=False).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {{len(payload)}}\r\n\r\n".encode() + payload)
    sys.stdout.buffer.flush()

while True:
    length = None
    while True:
        header = sys.stdin.buffer.readline()
        if not header:
            sys.exit(0)
        if header in (b"\r\n", b"\n"):
            break
        if header.lower().startswith(b"content-length:"):
            length = int(header.split(b":", 1)[1])
    request = json.loads(sys.stdin.buffer.read(length))
    method = request.get("method")
    if method == "initialize":
        send({{
            "jsonrpc": "2.0",
            "id": request["id"],
            "result": {{
                "capabilities": {{
                    "textDocumentSync": 1,
                    "documentSymbolProvider": True
                }}
            }}
        }})
    elif method == "textDocument/didOpen":
        td = request["params"]["textDocument"]
        docs[td["uri"]] = td["text"]
    elif method == "textDocument/didChange":
        uri = request["params"]["textDocument"]["uri"]
        docs[uri] = request["params"]["contentChanges"][0]["text"]
    elif method == "textDocument/documentSymbol":
        uri = request["params"]["textDocument"]["uri"]
        text = docs.get(uri, "")
        if uri == FLAT_URI:
            result = [{{
                "name": "flat_alpha",
                "kind": 12,
                "location": {{
                    "uri": FLAT_URI,
                    "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 1, "character": 15}}}}
                }}
            }}]
        else:
            children = [{{
                "name": "helper",
                "kind": 6,
                "range": {{"start": {{"line": 1, "character": 4}}, "end": {{"line": 3, "character": 17}}}},
                "selectionRange": {{"start": {{"line": 1, "character": 8}}, "end": {{"line": 1, "character": 14}}}}
            }}]
            if "def dynamic_sym" in text:
                children.append({{
                    "name": "dynamic_sym",
                    "kind": 6,
                    "range": {{"start": {{"line": 4, "character": 4}}, "end": {{"line": 5, "character": 12}}}},
                    "selectionRange": {{"start": {{"line": 4, "character": 8}}, "end": {{"line": 4, "character": 19}}}}
                }})
            result = [{{
                "name": "Service",
                "kind": 5,
                "range": {{"start": {{"line": 0, "character": 0}}, "end": {{"line": 6, "character": 0}}}},
                "selectionRange": {{"start": {{"line": 0, "character": 6}}, "end": {{"line": 0, "character": 13}}}},
                "children": children
            }}]
        send({{"jsonrpc": "2.0", "id": request["id"], "result": result}})
    elif "id" in request:
        send({{"jsonrpc": "2.0", "id": request["id"], "result": None}})
"#
    );
    std::fs::write(&script_path, script).expect("write symbol_fixture_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        home_dir.join("language-servers.json"),
        serde_json::json!({
            "python": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");
}

#[gpui_kit::test]
fn code_workbench_goto_symbol_and_breadcrumbs_with_fixture_lsp(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::input::Position as EditorPosition;
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("symbol-repo");
    std::fs::create_dir_all(repo_dir.join("src/nested")).expect("create nested dir");
    write_symbol_fixture_lsp(temp.path(), &repo_dir);

    std::fs::write(
        repo_dir.join("src/nested/main.py"),
        "class Service:\n    def helper(self):\n        x = 1\n        return x\n",
    )
    .expect("write main.py");
    std::fs::write(
        repo_dir.join("flat.py"),
        "def flat_alpha():\n    return 1\n",
    )
    .expect("write flat.py");
    std::fs::write(repo_dir.join("notes.txt"), "plain text\n").expect("write notes.txt");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");
    let storage = UiStorage::in_memory();
    let (wb, mut window) = open_code_workbench_window(&core, storage, project.id, &repo_dir, cx);

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("src/nested/main.py".to_string(), true, win, cx);
        });
    });

    wait_until(
        &mut window,
        "python symbol server ready and breadcrumbs populated",
        |cx| {
            wb.read_with(cx, |view, cx| {
                view.language_server_status("python") == LanguageServerStatus::Ready
                    && view
                        .active_breadcrumb_parts(cx)
                        .is_some_and(|(segs, syms)| {
                            segs == vec!["src", "nested", "main.py"] && !syms.is_empty()
                        })
            })
        },
    );

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                s.set_cursor_position(EditorPosition::new(2, 8), win, cx);
                s.focus(win, cx);
            });
        });
        win.render_frame(cx);
    });

    window.update(|win, cx| {
        win.render_frame(cx);
    });

    window.read_entity(&wb, |view, cx| {
        let (segs, syms) = view.active_breadcrumb_parts(cx).expect("breadcrumb parts");
        assert_eq!(segs, vec!["src", "nested", "main.py"]);
        let sym_names: Vec<&str> = syms.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(sym_names, vec!["Service", "helper"]);
    });

    // Move cursor to (0, 0), edit buffer without waiting for debounce, then invoke Mod+Shift+O.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                s.replace_all(
                    "class Service:\n    def helper(self):\n        x = 1\n        return x\n    def dynamic_sym(self):\n        pass\n",
                    win,
                    cx,
                );
                s.set_cursor_position(EditorPosition::new(0, 0), win, cx);
                s.focus(win, cx);
            });
        });
        win.render_frame(cx);
    });

    window.simulate_keystrokes("shift-secondary-o");
    for _ in 0..40 {
        window
            .background_executor
            .advance_clock(std::time::Duration::from_millis(15));
        window.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    window.run_until_parked();
    window.update(|win, cx| {
        assert!(
            win.has_active_dialog(cx),
            "Mod+Shift+O should open Go to Symbol dialog"
        );
    });

    // Filter to "dynamic" and confirm -> jumps to (4, 8) and records nav history.
    window.simulate_keystrokes("d y n a m i c enter");
    window.run_until_parked();
    window.update(|win, cx| {
        assert!(
            !win.has_active_dialog(cx),
            "Enter in Go to Symbol should confirm and close dialog"
        );
    });
    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(
            editor.cursor_position(),
            EditorPosition::new(4, 8),
            "editor text={:?}, breadcrumbs={:?}",
            editor.value(),
            view.active_breadcrumb_parts(cx)
        );
    });

    // Go Back returns to (0, 0).
    let back_key = if cfg!(target_os = "macos") {
        "ctrl--"
    } else {
        "alt-left"
    };
    window.simulate_keystrokes(back_key);
    window.run_until_parked();
    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(0, 0));
    });

    // Open flat.py (SymbolInformation[]) and verify Mod+Shift+O jumps to flat_alpha.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("flat.py".to_string(), true, win, cx);
        });
    });
    wait_until(&mut window, "flat.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_path() == Some("flat.py")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| {
                s.set_cursor_position(EditorPosition::new(1, 4), win, cx);
                s.focus(win, cx);
            });
        });
        win.render_frame(cx);
    });
    window.simulate_keystrokes("shift-secondary-o");
    for _ in 0..40 {
        window
            .background_executor
            .advance_clock(std::time::Duration::from_millis(15));
        window.run_until_parked();
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    window.run_until_parked();
    window.simulate_keystrokes("enter");
    window.run_until_parked();
    window.read_entity(&wb, |view, cx| {
        let editor = view.active_editor_state().expect("editor").read(cx);
        assert_eq!(editor.cursor_position(), EditorPosition::new(0, 0));
    });

    // Non-LSP file (notes.txt) opens dialog cleanly without crashing.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("notes.txt".to_string(), true, win, cx);
        });
    });
    wait_until(&mut window, "notes.txt loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_path() == Some("notes.txt")
                && view
                    .active_editor_state()
                    .is_some_and(|s| !s.read(cx).value().is_empty())
        })
    });
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.active_editor_state()
                .expect("editor")
                .update(cx, |s, cx| s.focus(win, cx));
        });
        win.render_frame(cx);
    });
    window.simulate_keystrokes("shift-secondary-o");
    window.run_until_parked();
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(win.has_active_dialog(cx));
    });
}

#[gpui_kit::test]
fn goto_line_and_symbol_respect_terminal_priority_in_workspace_shell(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("term-prio-goto-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (shell, window) = cx.add_window_view(WorkspaceShell::new_without_pty);
    let tab_id = shell.update(window, |s, cx| {
        s.model().update(cx, |m, cx| {
            m.open_terminal(Some(project.id), cx);
            m.selected_tab_id.expect("active terminal tab")
        })
    });
    window.run_until_parked();

    let code_view = window.read_entity(&shell, |s, _| {
        s.code_view_for_project(project.id)
            .expect("code view")
            .clone()
    });
    window.update(|win, cx| {
        code_view.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    // Focus Terminal.
    window.update(|win, cx| {
        win.render_frame(cx);
        win.click(("terminal-session", tab_id), cx);
        win.render_frame(cx);
    });
    window.run_until_parked();

    window.simulate_keystrokes("ctrl-g");
    window.simulate_keystrokes("shift-secondary-o");
    window.run_until_parked();

    // `WorkspaceShell::new_without_pty` is hosted without `Root`, so if either
    // `Ctrl+G` or `Mod+Shift+O` had reached `CodeWorkbenchView`, `open_dialog`
    // would have panicked; reaching here with `main.rs` still active proves
    // Terminal priority prevented both Code modals from opening.
    window.read_entity(&code_view, |view, _| {
        assert_eq!(view.active_path(), Some("main.rs"));
    });
}

#[gpui_kit::test]
fn code_workbench_apply_workspace_edit_rolls_back_on_write_failure(cx: &mut TestAppContext) {
    use std::str::FromStr;

    let temp = tempfile::tempdir().expect("tempdir");
    let home = temp.path().join("home");
    let repo = temp.path().join("repo");
    std::fs::create_dir_all(&home).expect("create home");
    std::fs::create_dir_all(&repo).expect("create repo");

    let main_py = repo.join("main.py");
    let a_py = repo.join("a.py");
    let b_py = repo.join("b.py");
    std::fs::write(&main_py, "main_old = 1\n").expect("write main.py");
    std::fs::write(&a_py, "a_old = 1\n").expect("write a.py");
    std::fs::write(&b_py, "b_old = 1\n").expect("write b.py");

    // Make b.py read-only so writing it fails after a.py succeeds.
    let orig_perms = std::fs::metadata(&b_py)
        .expect("metadata b.py")
        .permissions();
    let mut perms = orig_perms.clone();
    perms.set_readonly(true);
    std::fs::set_permissions(&b_py, perms).expect("set b.py readonly");

    let core = Arc::new(Core::open(&home).expect("open core"));
    let project = core
        .add_project(repo.to_str().expect("utf8 repo"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (wb_pid, wb_path) = (project.id, project.path);
    let (handle, wb) = open_test_window(cx, 900., 600., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(wb_pid, wb_path, Rc::new(|_, _| {}), cx))
    });

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.py".to_string(), true, win, cx);
        });
    })
    .unwrap();

    wait_until(cx, "main.py loaded", |cx| {
        wb.read_with(cx, |view, cx| {
            view.active_editor_state()
                .is_some_and(|s| s.read(cx).value() == "main_old = 1\n")
        })
    });

    let uri_for = |p: &std::path::Path| {
        let u = url::Url::from_file_path(p).expect("file url");
        lsp_types::Uri::from_str(u.as_str()).expect("lsp uri")
    };
    let doc_edit = |p: &std::path::Path, new_text: &str| lsp_types::TextDocumentEdit {
        text_document: lsp_types::OptionalVersionedTextDocumentIdentifier {
            uri: uri_for(p),
            version: None,
        },
        edits: vec![lsp_types::OneOf::Left(lsp_types::TextEdit {
            range: lsp_types::Range::new(
                lsp_types::Position::new(0, 0),
                lsp_types::Position::new(0, 4),
            ),
            new_text: new_text.to_string(),
        })],
    };
    let ws_edit = lsp_types::WorkspaceEdit {
        document_changes: Some(lsp_types::DocumentChanges::Edits(vec![
            doc_edit(&a_py, "a_new"),
            doc_edit(&b_py, "b_new"),
            doc_edit(&main_py, "main_new"),
        ])),
        ..Default::default()
    };

    cx.update_window(handle, |_, win, cx| {
        wb.update(cx, |view, cx| {
            view.apply_workspace_edit(&ws_edit, win, cx).detach();
        });
    })
    .unwrap();

    wait_until(cx, "workspace edit error surfaced", |cx| {
        wb.read_with(cx, |view, _| view.error_notice().is_some())
    });

    // Open tab must NOT be mutated, and a.py must be rolled back to its original content.
    wb.read_with(cx, |view, cx| {
        let editor = view.active_editor_state().expect("active editor");
        assert_eq!(editor.read(cx).value().to_string(), "main_old = 1\n");
        assert!(!view.is_active_dirty());
        assert!(view.error_notice().is_some());
    });
    assert_eq!(
        std::fs::read_to_string(&a_py).expect("read a.py"),
        "a_old = 1\n",
        "a.py must be rolled back when b.py write fails"
    );

    // Restore b.py permissions for tempdir cleanup.
    let _res = std::fs::set_permissions(&b_py, orig_perms);
}

#[gpui_kit::test]
fn fast_exiting_rustup_proxy_reports_not_installed_and_renders_popover(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let script_path = temp.path().join("fake_rustup_proxy.py");
    std::fs::write(
        &script_path,
        "import sys\nsys.stderr.write(\"error: Unknown binary 'rust-analyzer' in official toolchain '1.100.1'.\\n\")\nsys.stderr.flush()\nsys.exit(1)\n",
    )
    .expect("write fake_rustup_proxy.py");
    let config = serde_json::json!({
        "rust": {
            "command": find_python_executable(),
            "args": [script_path.to_string_lossy().to_string()]
        }
    });
    std::fs::write(
        temp.path().join("language-servers.json"),
        config.to_string(),
    )
    .expect("write language-servers.json");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("rustup-proxy-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
    });

    wait_until(cx, "rust server classified as NotInstalled", |cx| {
        wb.read_with(cx, |view, _| {
            view.language_server_status("rust") == LanguageServerStatus::NotInstalled
        })
    });

    wb.read_with(cx, |view, _| {
        let state = view.language_server_state("rust");
        assert_eq!(state.status, LanguageServerStatus::NotInstalled);
        assert_eq!(
            state.message.as_deref(),
            Some("Rust language server is not installed.")
        );
    });

    window.update(|window, cx| {
        window.click("code-language-btn", cx);
        window.render_frame(cx);
    });
    cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
    });
}

#[gpui_kit::test]
fn code_workbench_filters_unfiltered_lsp_and_merges_buffer_constants(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    let script_path = temp.path().join("unfiltered_lsp.py");
    let script = r#"import json, sys

def read_msg():
    headers = {}
    while True:
        line = sys.stdin.buffer.readline()
        if not line:
            return None
        if line in (b"\r\n", b"\n"):
            break
        k, v = line.decode("utf-8").split(":", 1)
        headers[k.strip().lower()] = v.strip()
    length = int(headers.get("content-length", "0"))
    if length <= 0:
        return None
    return json.loads(sys.stdin.buffer.read(length).decode("utf-8"))

def send(msg):
    body = json.dumps(msg).encode("utf-8")
    sys.stdout.buffer.write(f"Content-Length: {len(body)}\r\n\r\n".encode("utf-8") + body)
    sys.stdout.buffer.flush()

while True:
    req = read_msg()
    if req is None:
        break
    method = req.get("method")
    if method == "initialize":
        send({
            "jsonrpc": "2.0",
            "id": req["id"],
            "result": {
                "capabilities": {
                    "textDocumentSync": 1,
                    "completionProvider": {"triggerCharacters": [".", ":"], "resolveProvider": False}
                }
            }
        })
    elif method == "textDocument/completion":
        items = [
            {"label": "pub(crate)", "kind": 14},
            {"label": "pub(super)", "kind": 14},
            {"label": "pub", "kind": 14},
            {"label": "enum", "kind": 14},
            {"label": "mod", "kind": 14},
            {"label": "static", "kind": 14},
            {"label": "struct", "kind": 14},
            {"label": "trait", "kind": 14},
            {"label": "union", "kind": 14},
            {"label": "use", "kind": 14},
        ]
        send({"jsonrpc": "2.0", "id": req["id"], "result": items})
    elif "id" in req:
        send({"jsonrpc": "2.0", "id": req["id"], "result": None})
"#;
    std::fs::write(&script_path, script).expect("write unfiltered_lsp.py");
    let python = find_python_executable();
    std::fs::write(
        temp.path().join("language-servers.json"),
        serde_json::json!({
            "rust": {
                "command": python,
                "args": [script_path],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("unfiltered-lsp-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("main.rs"),
        "pub const MAX_FILE_BYTES: u64 = 1_048_576;\n",
    )
    .expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
    });

    wait_until(cx, "rust fixture server ready", |_cx| {
        window.update(|window, cx| {
            window.render_frame(cx);
            wb.read(cx).language_server_status("rust") == LanguageServerStatus::Ready
        })
    });

    window.update(|window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.focus(window, cx);
            let end = s.value().len();
            s.set_selected_range(end..end, cx);
        });
        window.render_frame(cx);
    });

    window.simulate_keystrokes("u s");
    wait_until(cx, "filtered completion menu open for us", |_cx| {
        window.update(|window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .unwrap()
                .read(cx)
                .completion_menu_state()
                .open
        })
    });

    window.update(|_, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        let menu = editor.completion_menu_state();
        let labels: Vec<&str> = menu.items.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels.first().copied(), Some("use"));
        for noise in [
            "pub(super)",
            "struct",
            "trait",
            "union",
            "enum",
            "mod",
            "static",
        ] {
            assert!(!labels.contains(&noise), "unexpected noise item: {noise}");
        }
    });

    // Clear line and type MAX_FIL to verify buffer-local constant is suggested and replaces cleanly.
    window.simulate_keystrokes("escape backspace backspace");
    cx.run_until_parked();
    window.simulate_keystrokes("M A X _ F I L");
    wait_until(cx, "completion menu open for MAX_FIL", |_cx| {
        window.update(|window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
            let menu = editor.completion_menu_state();
            menu.open && menu.items.iter().any(|i| i.label == "MAX_FILE_BYTES")
        })
    });

    window.update(|_, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(
            editor.completion_menu_state().items[0].label,
            "MAX_FILE_BYTES"
        );
    });

    window.simulate_keystrokes("tab");
    cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(
            editor.value().as_ref(),
            "pub const MAX_FILE_BYTES: u64 = 1_048_576;\nMAX_FILE_BYTES"
        );
    });
}

#[gpui_kit::test]
fn code_workbench_html_completions_and_auto_close_tags(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("html-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("index.html"), "").expect("write index.html");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("index.html".to_string(), true, window, cx);
        });
    });
    cx.run_until_parked();

    window.update(|window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| s.focus(window, cx));
        window.render_frame(cx);
    });

    window.simulate_keystrokes("< d");
    wait_until(cx, "HTML tag completion open for <d", |_cx| {
        window.update(|window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
            let menu = editor.completion_menu_state();
            menu.open && menu.items.iter().any(|i| i.label == "div")
        })
    });

    window.update(|_, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        let labels: Vec<&str> = editor
            .completion_menu_state()
            .items
            .iter()
            .map(|i| i.label.as_str())
            .collect();
        assert!(!labels.contains(&"href"));
        assert!(!labels.contains(&"disabled"));
    });

    window.simulate_keystrokes("enter");
    cx.run_until_parked();
    window.simulate_keystrokes(">");
    cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "<div></div>");
        assert_eq!(editor.selected_range(), 5..5);
    });

    window.simulate_keystrokes("enter");
    cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
        assert_eq!(editor.value().as_ref(), "<div>\n    \n</div>");
        assert_eq!(editor.selected_range(), 10..10);
    });

    // Closing-tag completion suggests the innermost unclosed tag.
    window.update(|window, cx| {
        let editor = wb.read(cx).active_editor_state().unwrap().clone();
        editor.update(cx, |s, cx| {
            s.set_value("<section>hi", window, cx);
            let end = s.value().len();
            s.set_selected_range(end..end, cx);
            s.focus(window, cx);
        });
        window.render_frame(cx);
    });
    window.simulate_keystrokes("< /");
    wait_until(cx, "HTML closing tag completion open for </", |_cx| {
        window.update(|window, cx| {
            window.render_frame(cx);
            let editor = wb.read(cx).active_editor_state().unwrap().read(cx);
            let menu = editor.completion_menu_state();
            menu.open && menu.items.first().is_some_and(|i| i.label == "section>")
        })
    });
}

#[gpui_kit::test]
fn code_workbench_language_install_controls_visible_in_narrow_split(cx: &mut TestAppContext) {
    use oxide_app_lib::editor::lsp::LanguageServerStatus;

    let temp = tempfile::tempdir().expect("tempdir");
    std::fs::write(
        temp.path().join("language-servers.json"),
        serde_json::json!({
            "rust": {
                "command": "/nonexistent/oxide-test-rust-analyzer",
                "args": [],
                "interpreter": null
            }
        })
        .to_string(),
    )
    .expect("write language-servers.json");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("narrow-install-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let root = repo_dir.to_string_lossy().into_owned();
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 380., 600., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(project.id, root, Rc::new(|_, _| {}), cx))
    });
    let mut window = gpui_kit::VisualTestContext::from_window(handle, cx);

    window.update(|window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
    });

    wait_until(
        cx,
        "rust server classified as NotInstalled in narrow split",
        |cx| {
            wb.read_with(cx, |view, _| {
                view.language_server_status("rust") == LanguageServerStatus::NotInstalled
            })
        },
    );

    window.update(|window, cx| {
        window.render_frame(cx);
        let notice_btn = window
            .try_find("lsp-install-notice-btn")
            .expect("lsp-install-notice-btn rendered")
            .bounds();
        assert!(notice_btn.size.width > px(0.));
        assert!(notice_btn.right() <= px(380.));

        let lang_btn = window
            .try_find("code-language-btn")
            .expect("code-language-btn rendered")
            .bounds();
        assert!(lang_btn.size.width > px(0.));
        assert!(lang_btn.right() <= px(380.));

        window.click("code-language-btn", cx);
        window.render_frame(cx);
    });
    cx.run_until_parked();
    window.update(|window, cx| {
        window.render_frame(cx);
        let pop_btn = window
            .try_find("lsp-pop-install")
            .expect("lsp-pop-install rendered")
            .bounds();
        assert!(pop_btn.size.width > px(0.));
        assert!(pop_btn.right() <= px(380.));
    });
}

#[gpui_kit::test]
fn titlebar_update_button_starts_install_on_first_click(cx: &mut TestAppContext) {
    use std::cell::Cell;

    use oxide_app_lib::platform_ui::{TitlebarAction, TitlebarProps, render_titlebar};

    struct Harness {
        install_clicks: Rc<Cell<usize>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let install_clicks = Rc::clone(&self.install_clicks);
            div().size_full().child(render_titlebar(
                TitlebarProps {
                    sidebar_visible: true,
                    settings_open: false,
                    dock_visible: true,
                    ssh_uploads: Vec::new(),
                    ssh_upload_popover_open: false,
                    error_text: None,
                    update_available_version: Some("9.9.9"),
                    update_installing: false,
                    update_restart_ready: false,
                    update_tooltip: None,
                    menu_bar: None,
                    on_toggle_sidebar: Box::new(|_, _| {}),
                    on_toggle_settings: Box::new(|_, _| {}),
                    on_toggle_dock: Box::new(|_, _| {}),
                    on_toggle_ssh_upload_popover: Box::new(|_, _, _| {}),
                    on_cancel_ssh_upload: Box::new(|_, _, _| {}),
                    on_click_update: Box::new(move |_: &mut Window, _: &mut gpui_kit::App| {
                        install_clicks.set(install_clicks.get() + 1);
                    }) as TitlebarAction,
                    on_dismiss_error: Box::new(|_, _| {}),
                    on_close_window: Box::new(|_, _| {}),
                },
                cx,
            ))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let install_clicks = Rc::new(Cell::new(0));
    let clicks_for_view = Rc::clone(&install_clicks);
    let (handle, _) = open_test_window(cx, 1280., 800., move |_, cx| {
        cx.new(|_| Harness {
            install_clicks: clicks_for_view,
        })
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("titlebar-update", cx);
        assert_eq!(
            install_clicks.get(),
            1,
            "the titlebar Update button must start installation directly"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn titlebar_ssh_upload_button_toggles_popover_and_shows_file(cx: &mut TestAppContext) {
    use oxide_app_lib::platform_ui::{TitlebarProps, render_titlebar};
    use oxide_app_lib::terminal::session_view::SshUploadStatusSnapshot;

    struct Harness {
        open: bool,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity().downgrade();
            div().size_full().child(render_titlebar(
                TitlebarProps {
                    sidebar_visible: true,
                    settings_open: false,
                    dock_visible: true,
                    ssh_uploads: vec![SshUploadStatusSnapshot {
                        tab_id: 1,
                        file_name: "photo.png".to_string(),
                        file_index: 1,
                        file_count: 1,
                        bytes_sent: 512,
                        total_bytes: 1024,
                    }],
                    ssh_upload_popover_open: self.open,
                    error_text: None,
                    update_available_version: None,
                    update_installing: false,
                    update_restart_ready: false,
                    update_tooltip: None,
                    menu_bar: None,
                    on_toggle_sidebar: Box::new(|_, _| {}),
                    on_toggle_settings: Box::new(|_, _| {}),
                    on_toggle_dock: Box::new(|_, _| {}),
                    on_toggle_ssh_upload_popover: Box::new(move |open, _, cx| {
                        let _updated = entity.update(cx, |this, cx| {
                            this.open = open;
                            cx.notify();
                        });
                    }),
                    on_cancel_ssh_upload: Box::new(|_, _, _| {}),
                    on_click_update: Box::new(|_, _| {}),
                    on_dismiss_error: Box::new(|_, _| {}),
                    on_close_window: Box::new(|_, _| {}),
                },
                cx,
            ))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, view) =
        open_test_window(cx, 1280., 800., |_, cx| cx.new(|_| Harness { open: false }));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.click("titlebar-ssh-upload", cx);
        window.render_frame(cx);
        assert!(
            view.read(cx).open,
            "clicking titlebar-ssh-upload must open the upload popover"
        );
        window.click("titlebar-ssh-upload", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).open,
            "clicking titlebar-ssh-upload again must close the upload popover"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn menu_update_check_opens_visible_update_status(cx: &mut TestAppContext) {
    use oxide_app_lib::settings::view::SettingsSectionId;
    use oxide_app_lib::shortcuts::CheckForUpdates;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, _) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(CheckForUpdates), cx);
    })
    .expect("dispatch menu action");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-settings-centre").is_some());
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Updates as usize,
                ))
                .is_some(),
            "the menu action must reveal the Updates section and its visible status"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn titlebar_menu_bar_renders_expanded_menus_on_non_macos(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, _) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        let menus = cx.get_menus().expect("application menus registered");
        let names: Vec<&str> = menus.iter().map(|m| m.name.as_ref()).collect();
        assert_eq!(names, ["Oxide", "File", "Edit", "Code", "Terminal", "View"]);

        if cfg!(target_os = "macos") {
            assert!(window.try_find_by_label("Oxide").is_none());
        } else {
            for label in ["Oxide", "File", "Edit", "Code", "Terminal", "View"] {
                let snapshot = window.try_find_by_label(label).unwrap_or_else(|| {
                    panic!("{label} menu must be rendered in top-left titlebar")
                });
                let bounds = snapshot.bounds();
                assert!(
                    f32::from(bounds.size.width) > 0.0 && f32::from(bounds.size.height) > 0.0,
                    "{label} menu must have non-zero bounds, got {:?}",
                    bounds
                );
                assert!(f32::from(bounds.origin.y) < 40.0);
            }
        }
    })
    .expect("update window");
}

#[gpui_kit::test]
fn new_terminal_picker_escape_restores_terminal_focus(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("initial terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must start focused"
        );
    })
    .expect("update window");

    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    if cfg!(target_os = "macos") {
        cx.simulate_keystrokes(handle, "cmd-n");
    } else {
        // On non-macOS, Ctrl+N is yielded to the terminal when it holds focus;
        // opening via the action covers menu / sidebar triggers from a focused terminal.
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_action(Box::new(oxide_app_lib::shortcuts::NewTerminalPicker), cx);
        })
        .expect("update window");
        cx.run_until_parked();
    }

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("initial terminal view");
        assert!(
            window.try_find("new-terminal-picker").is_some(),
            "Mod+N must open the NewTerminalPicker dialog"
        );
        assert!(
            !tv.read(cx).has_input_focus(window, cx),
            "picker must take focus while open"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("initial terminal view");
        assert!(
            window.try_find("new-terminal-picker").is_none(),
            "Escape must close NewTerminalPicker"
        );
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must be active again after dismissing NewTerminalPicker with Escape"
        );

        // Also verify when focus was on WorkspaceShell (not the terminal) before opening.
        let shell_focus = shell.read(cx).focus_handle().clone();
        shell_focus.focus(window, cx);
        window.render_frame(cx);
        assert!(!tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, &format!("{mod_key}-n"));

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("initial terminal view");
        assert!(window.try_find("new-terminal-picker").is_none());
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must be active after Mod+N then Escape even when shell held focus"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn new_terminal_picker_browse_tab_traversal_and_focus_restoration(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let proj_dir = temp.path().join("alpha-proj");
    std::fs::create_dir_all(&proj_dir).expect("create project dir");
    // Loading Projects scans the user home for repositories: keep the developer's own out.
    let user_home = temp.path().join("user_home");
    std::fs::create_dir_all(&user_home).expect("create user_home");
    let core = Arc::new(Core::open_with_user_home(temp.path(), &user_home).expect("open core"));
    let project = core
        .add_project(proj_dir.to_str().expect("utf8"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    // Open a project terminal so FilesView is visible and focus FilesView before opening picker.
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.open_terminal(Some(project.id), cx);
        });
        window.render_frame(cx);
    })
    .expect("open project terminal");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        let files_view = shell.read(cx).files_view().clone();
        files_view.update(cx, |fv, cx| fv.focus(window, cx));
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("focus files-view");

    // Open NewTerminalPicker via action.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(oxide_app_lib::shortcuts::NewTerminalPicker), cx);
    })
    .expect("dispatch NewTerminalPicker");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
    })
    .expect("picker rendered");

    // Cancel with Escape -> focus must restore to files-view (where user was before opening).
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_none());
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "Escape from Browse must restore focus to prior element (files-view)"
        );
    })
    .expect("escape restores prior focus");

    // Re-open picker and traverse Browse items with Tab / Shift+Tab.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(oxide_app_lib::shortcuts::NewTerminalPicker), cx);
    })
    .expect("re-open picker");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
        assert_eq!(
            window.find("picker-search").focused(),
            Some(true),
            "picker-search must start focused"
        );
    })
    .expect("search focused");

    // Tab -> Home -> Project -> 4 bottom actions -> Shift+Tab back.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-row-home").focused(),
            Some(true),
            "Tab from search must focus Home row"
        );
    })
    .expect("tab to home");

    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("picker-row-project", project.id)).focused(),
            Some(true),
            "Tab from Home must focus most-recent project row"
        );
    })
    .expect("tab to project");

    let extra_projects = cx
        .update_window(handle, |_, _, cx| {
            shell
                .read(cx)
                .model()
                .read(cx)
                .projects
                .iter()
                .filter(|p| !p.hidden && !p.missing && p.id != project.id)
                .count()
        })
        .expect("extra projects");
    for _ in 0..extra_projects {
        cx.simulate_keystrokes(handle, "tab");
    }

    for action_ix in 0usize..4 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find(("picker-action", action_ix)).focused(),
                Some(true),
                "Tab must reach picker-action-{action_ix}"
            );
        })
        .expect("tab to action");
    }

    // Shift+Tab back to Home, then confirm with Enter -> opens Home terminal and focuses it.
    for _ in 0..(4 + extra_projects + 1) {
        cx.simulate_keystrokes(handle, "shift-tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-row-home").focused(),
            Some(true),
            "Shift+Tab must return to Home row"
        );
    })
    .expect("shift-tab to home");

    let initial_tabs = cx
        .update_window(handle, |_, _, cx| {
            shell.read(cx).model().read(cx).tabs.len()
        })
        .expect("tab count");

    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("new-terminal-picker").is_none(),
            "Enter on Home row must close picker"
        );
        assert_eq!(
            shell.read(cx).model().read(cx).tabs.len(),
            initial_tabs + 1,
            "Enter on Home row must open a new terminal"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("opened terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "confirming picker must focus the newly opened Terminal"
        );
    })
    .expect("confirm focuses terminal");
}

#[gpui_kit::test]
fn new_terminal_picker_new_project_keyboard_flow(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user_home");
    std::fs::create_dir_all(&user_home).expect("create user_home");
    let core = Arc::new(Core::open_with_user_home(temp.path(), &user_home).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(oxide_app_lib::shortcuts::NewTerminalPicker), cx);
    })
    .expect("open picker");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
    })
    .expect("picker rendered");

    // Filter for "Create a new Project" and press Enter.
    cx.simulate_input(handle, "create a new project");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("filtered");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    // Focus must land immediately in picker-new-project-name.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-new-project-name").focused(),
            Some(true),
            "focus must start in primary input for Create a new Project"
        );
    })
    .expect("name input focused");

    // Tab / Shift+Tab reaches Choose folder, Create, and Back without escaping the dialog.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-choose-parent").focused(),
            Some(true),
            "Tab from name input must reach Choose folder"
        );
    })
    .expect("tab to choose parent");

    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-create-submit").focused(),
            Some(true),
            "Tab from Choose folder must reach Create submit button"
        );
    })
    .expect("tab to submit");

    // Shift+Tab back to name input, then Shift+Tab to Back.
    cx.simulate_keystrokes(handle, "shift-tab shift-tab shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-back").focused(),
            Some(true),
            "Shift+Tab from name input must reach Back"
        );
    })
    .expect("shift-tab to back");

    // Cycle Tab several times and ensure focus never escapes to the terminal behind the dialog.
    for _ in 0..8 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            assert!(
                !tv.read(cx).has_input_focus(window, cx),
                "Tab must stay trapped inside Create a new Project dialog"
            );
        })
        .expect("tab trapped");
    }

    // Escape returns to Browse with focus on search.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-search").focused(),
            Some(true),
            "Escape from Create a new Project must return to Browse with focus on search"
        );
    })
    .expect("escape back to browse");

    // Re-enter Create a new Project, type a name, press Enter -> creates project and focuses Terminal.
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("picker-new-project-name").focused(), Some(true));
    })
    .expect("re-entered new project");

    cx.simulate_input(handle, "fresh-repo");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("new-terminal-picker").is_none(),
            "Enter must submit and close picker"
        );
        assert!(
            user_home.join("fresh-repo/.git").exists(),
            "Create a new Project must git init the new project folder"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("opened terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "confirming Create a new Project must focus the opened Terminal"
        );
    })
    .expect("created project and focused terminal");
}

#[gpui_kit::test]
fn new_terminal_picker_clone_url_keyboard_flow(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user_home");
    std::fs::create_dir_all(&user_home).expect("create user_home");

    // Create a local source git repository so `git clone` runs offline.
    let upstream = temp.path().join("cloned-repo");
    std::fs::create_dir_all(&upstream).expect("create upstream");
    let git = |args: &[&str]| {
        let out = oxide_platform::command::os_command("git")
            .args(args)
            .current_dir(&upstream)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.name", "Test"]);
    git(&["config", "user.email", "test@example.com"]);
    std::fs::write(upstream.join("README.md"), "# Test\n").expect("write readme");
    git(&["add", "README.md"]);
    git(&["commit", "-m", "init"]);

    let core = Arc::new(Core::open_with_user_home(temp.path(), &user_home).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(oxide_app_lib::shortcuts::NewTerminalPicker), cx);
    })
    .expect("open picker");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
    })
    .expect("picker rendered");

    cx.simulate_input(handle, "clone a repository from a git url");
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("filtered");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    // Focus lands immediately in picker-clone-url.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-clone-url").focused(),
            Some(true),
            "focus must start in primary input for Clone from Git URL"
        );
    })
    .expect("url input focused");

    // Tab / Shift+Tab reaches Choose folder, Clone submit, and Back without escaping dialog.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-clone-parent").focused(),
            Some(true),
            "Tab from URL input must reach Choose folder"
        );
    })
    .expect("tab to clone parent");

    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-clone-submit").focused(),
            Some(true),
            "Tab from Choose folder must reach Clone submit"
        );
    })
    .expect("tab to clone submit");

    cx.simulate_keystrokes(handle, "shift-tab shift-tab shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-back-clone").focused(),
            Some(true),
            "Shift+Tab from URL input must reach Back"
        );
    })
    .expect("shift-tab to back");

    for _ in 0..8 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            assert!(
                !tv.read(cx).has_input_focus(window, cx),
                "Tab must stay trapped inside Clone from Git URL dialog"
            );
        })
        .expect("tab trapped");
    }

    // Escape returns to Browse with focus on search.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-search").focused(),
            Some(true),
            "Escape from Clone from Git URL must return to Browse with focus on search"
        );
    })
    .expect("escape back to browse");

    // Re-enter Clone from Git URL, type URL, press Enter -> clones repo and focuses Terminal.
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("picker-clone-url").focused(), Some(true));
    })
    .expect("re-entered clone url");

    let url = upstream.to_string_lossy().to_string();
    cx.simulate_input(handle, &url);
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("new-terminal-picker").is_none(),
            "Enter must submit and close picker"
        );
        assert!(
            user_home.join("cloned-repo/.git").exists(),
            "Clone from Git URL must clone the repository into parent_dir"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("opened terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "confirming Clone from Git URL must focus the opened Terminal"
        );
    })
    .expect("cloned repo and focused terminal");
}

#[gpui_kit::test]
fn new_terminal_picker_clone_github_keyboard_flow(cx: &mut TestAppContext) {
    use std::path::Path;

    let temp = tempfile::tempdir().expect("tempdir");
    let user_home = temp.path().join("user_home");
    std::fs::create_dir_all(&user_home).expect("create user_home");

    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let gh_fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
    for launcher in ["gh", "gh.cmd"] {
        std::fs::copy(gh_fixtures.join(launcher), bin_dir.join(launcher))
            .expect("copy fake gh launcher");
    }

    let fake_gh_py = r#"#!/usr/bin/env python3
import json
import os
import subprocess
import sys

args = sys.argv[1:]
repos = [
    {
        "nameWithOwner": f"fake/repo-{i:02d}",
        "description": f"Sample repository {i:02d}",
        "isPrivate": (i % 3 == 0),
    }
    for i in range(1, 16)
]

if args[:2] == ["auth", "status"]:
    print("Logged in to github.com account fake (keyring)")
    sys.exit(0)
if args[:2] == ["repo", "list"]:
    print(json.dumps(repos))
    sys.exit(0)
if args[:2] == ["repo", "clone"]:
    dest = args[3]
    os.makedirs(dest, exist_ok=True)
    subprocess.run(["git", "init", "-b", "main"], cwd=dest, check=True, stdout=subprocess.DEVNULL)
    sys.exit(0)
sys.exit(0)
"#;
    std::fs::write(bin_dir.join("gh.py"), fake_gh_py).expect("write fake gh.py");

    let core = Arc::new(Core::open_with_user_home(temp.path(), &user_home).expect("open core"));
    core.set_gh_search_path(Some(vec![bin_dir]));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.dispatch_action(Box::new(oxide_app_lib::shortcuts::NewTerminalPicker), cx);
    })
    .expect("open picker");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
    })
    .expect("picker rendered");

    cx.simulate_input(handle, "clone one of your github repositories");
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("filtered");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    // Focus starts in repository search input; repos load from fake gh.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-gh-search").focused(),
            Some(true),
            "focus must start in GitHub repository search input"
        );
        assert!(
            window.try_find(("picker-gh-repo", 0usize)).is_some(),
            "fake gh repositories must be rendered"
        );
    })
    .expect("gh search focused and repos loaded");

    // Tab / Shift+Tab reaches Choose folder and Back without escaping dialog.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-gh-parent").focused(),
            Some(true),
            "Tab from GH search must reach Choose folder"
        );
    })
    .expect("tab to gh parent");

    cx.simulate_keystrokes(handle, "shift-tab shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-back-gh").focused(),
            Some(true),
            "Shift+Tab from GH search must reach Back"
        );
    })
    .expect("shift-tab to back gh");

    // Escape returns to Browse with focus on search.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("picker-search").focused(),
            Some(true),
            "Escape from Clone a GitHub repository must return to Browse with focus on search"
        );
    })
    .expect("escape back to browse");

    // Re-enter Clone a GitHub repository.
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("picker-gh-search").focused(), Some(true));
        assert!(window.try_find(("picker-gh-repo", 14usize)).is_some());
    })
    .expect("re-entered clone github");

    // End highlights the last repo (index 14) and scrolls it into view.
    press_key(cx, handle, "end");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        let list_bounds = window.find("picker-gh-repo-list").bounds();
        let last_bounds = window.find(("picker-gh-repo", 14usize)).bounds();
        assert!(
            last_bounds.bottom() <= list_bounds.bottom() + px(2.0),
            "End must scroll the last GitHub repo into view (last={:?}, list={:?})",
            last_bounds,
            list_bounds
        );
    })
    .expect("end scrolls last repo into view");

    // Home returns to index 0; filter for "repo-1", wait for debounce, Down to repo-11, Enter clones it.
    press_key(cx, handle, "home");
    cx.simulate_input(handle, "repo-1");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // repo-10..repo-15 = 6 items
        assert!(window.try_find(("picker-gh-repo", 5usize)).is_some());
        assert!(window.try_find(("picker-gh-repo", 6usize)).is_none());
    })
    .expect("filtered github repos");

    press_key(cx, handle, "down");
    press_key(cx, handle, "down");
    press_key(cx, handle, "up");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("new-terminal-picker").is_none(),
            "Enter must clone highlighted GitHub repo and close picker"
        );
        assert!(
            user_home.join("repo-11/.git").exists(),
            "Enter must clone the highlighted filtered GitHub repo (fake/repo-11)"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("opened terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "confirming Clone a GitHub repository must focus the opened Terminal"
        );
    })
    .expect("cloned github repo and focused terminal");
}

#[gpui_kit::test]
fn smooth_wheel_scrolling_animates_across_frames_and_settles(cx: &mut TestAppContext) {
    use gpui_kit::{
        InteractiveElement as _, PlatformInput, ScrollDelta, ScrollEvent, ScrollHandle,
        StatefulInteractiveElement as _, TestSupportExt as _, point,
    };
    use std::time::Duration;

    struct SmoothListView {
        scroll_handle: ScrollHandle,
    }

    impl Render for SmoothListView {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("smooth-scroll-area")
                .test_support()
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.scroll_handle)
                .child(div().w_full().h(px(3000.)))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    let scroll_handle = ScrollHandle::new();
    let view_handle = scroll_handle.clone();
    let (handle, _) = open_test_window(cx, 400., 300., move |_, cx| {
        cx.new(|_| SmoothListView {
            scroll_handle: view_handle,
        })
    });

    let (line_height, full_target) = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let center = window
                .try_find("smooth-scroll-area")
                .expect("smooth-scroll-area")
                .bounds()
                .center();
            let line_height = window.line_height();

            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: center,
                    delta: ScrollDelta::Lines(point(0.0, -6.0)),
                    ..Default::default()
                }),
                cx,
            );
            // Discrete line wheel event is buffered by SmoothWheelPlugin, not applied immediately.
            assert_eq!(scroll_handle.offset().y, px(0.));
            (line_height, line_height * -6.0)
        })
        .expect("update window");

    cx.executor().advance_clock(Duration::from_millis(16));
    cx.update_window(handle, |_, window, cx| {
        assert!(window.simulate_next_frame(cx) > 0);
        window.render_frame(cx);

        let first_step = scroll_handle.offset().y;
        assert!(
            first_step < px(0.) && first_step > full_target,
            "expected partial smooth step on first frame, got {first_step:?} (target {full_target:?}, line_height {line_height:?})"
        );
    })
    .expect("update window");

    for _ in 0..40 {
        cx.executor().advance_clock(Duration::from_millis(16));
        let ran = cx
            .update_window(handle, |_, window, cx| {
                let count = window.simulate_next_frame(cx);
                if count > 0 {
                    window.render_frame(cx);
                }
                count
            })
            .expect("update window");
        if ran == 0 {
            break;
        }
    }

    cx.update_window(handle, |_, window, cx| {
        let settled = scroll_handle.offset().y;
        assert!(
            (settled - full_target).abs() < px(1.0),
            "expected settled offset near {full_target:?}, got {settled:?}"
        );
        assert_eq!(window.simulate_next_frame(cx), 0);
    })
    .expect("update window");
}

#[gpui_kit::test]
fn narrow_centre_switcher_renders_oxide_tabs_and_switches_half(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("narrow-switcher-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 640., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            if m.show_sidebar {
                m.toggle_sidebar(cx);
            }
            m.open_terminal(Some(project.id), cx);
        });
        window.render_frame(cx);
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
        window.render_frame(cx);
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        assert!(window.try_find("narrow-half-switcher").is_some());
        assert!(window.try_find("narrow-half-terminal").is_some());
        assert!(window.try_find("narrow-half-code").is_some());
        assert!(window.try_find(("code-workbench", project.id)).is_some());

        window.click("narrow-half-terminal", cx);
        window.render_frame(cx);
        assert!(window.try_find(("code-workbench", project.id)).is_none());

        window.click("narrow-half-code", cx);
        window.render_frame(cx);
        assert!(window.try_find(("code-workbench", project.id)).is_some());
    })
    .expect("update window");
}

#[gpui_kit::test]
fn code_editor_trackpad_scroll_locks_vertical_and_dampens_horizontal(cx: &mut TestAppContext) {
    use gpui_kit::{PlatformInput, ScrollDelta, ScrollEvent, TouchPhase, point};
    use std::time::Duration;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("scroll-filter-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let long_line =
        "let very_long_identifier_name_for_horizontal_overflow = 1234567890; ".repeat(6);
    let content = (0..120)
        .map(|i| format!("// line {i}: {long_line}\n"))
        .collect::<String>();
    std::fs::write(repo_dir.join("wide.rs"), content).expect("write wide.rs");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");

    let root = repo_dir.to_string_lossy().into_owned();
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, wb) = open_test_window(cx, 500., 400., move |_, cx| {
        cx.new(|cx| CodeWorkbenchView::new(project.id, root, Rc::new(|_, _| {}), cx))
    });
    cx.update_window(handle, |_, window, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("wide.rs".to_string(), true, window, cx);
        });
        window.render_frame(cx);
    })
    .expect("update window");
    wait_until(cx, "wide.rs loaded", |cx| {
        wb.read_with(cx, |v, cx| {
            v.active_editor_state()
                .is_some_and(|e| !e.read(cx).value().is_empty())
        })
    });

    let pos = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window
                .try_find(("code-workbench", project.id))
                .expect("code-workbench")
                .bounds()
                .center()
        })
        .expect("update window");

    for (phase, dx, dy) in [
        (TouchPhase::Started, -2.0, -12.0),
        (TouchPhase::Moved, -5.0, -18.0),
        (TouchPhase::Moved, -4.0, -16.0),
        (TouchPhase::Ended, -1.0, -4.0),
        (TouchPhase::Moved, -3.5, -10.0),
    ] {
        cx.update_window(handle, |_, window, cx| {
            window.dispatch_event(
                PlatformInput::Scroll(ScrollEvent {
                    position: pos,
                    delta: ScrollDelta::Pixels(point(px(dx), px(dy))),
                    touch_phase: phase,
                    ..Default::default()
                }),
                cx,
            );
        })
        .expect("update window");
        cx.executor().advance_clock(Duration::from_millis(8));
    }
    cx.run_until_parked();

    let offset_after_vertical = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .expect("active editor")
                .read(cx)
                .scroll_offset()
        })
        .expect("update window");
    assert!(
        offset_after_vertical.y < px(0.),
        "expected vertical scroll to move down, got {offset_after_vertical:?}"
    );
    assert_eq!(
        offset_after_vertical.x,
        px(0.),
        "expected no horizontal drift during vertical scroll, got {offset_after_vertical:?}"
    );

    // After gesture gap, a deliberate horizontal swipe should scroll horizontally (damped).
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.update_window(handle, |_, window, cx| {
        let pos = window
            .try_find(("code-workbench", project.id))
            .expect("code-workbench")
            .bounds()
            .center();
        window.dispatch_event(
            PlatformInput::Scroll(ScrollEvent {
                position: pos,
                delta: ScrollDelta::Pixels(point(px(-20.0), px(0.0))),
                touch_phase: TouchPhase::Started,
                ..Default::default()
            }),
            cx,
        );
    })
    .expect("update window");
    cx.run_until_parked();

    let offset_after_horizontal = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            wb.read(cx)
                .active_editor_state()
                .expect("active editor")
                .read(cx)
                .scroll_offset()
        })
        .expect("update window");
    assert!(
        offset_after_horizontal.x < px(0.) && offset_after_horizontal.x > px(-20.0),
        "expected damped horizontal scroll in (-20, 0), got {offset_after_horizontal:?}"
    );
}

#[gpui_kit::test]
fn inline_terminal_rename_updates_name_and_restores_focus(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let (tab_id, initial_name, row_bounds_before, title_bounds_before) = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let model = shell.read(cx).model().clone();
            let tab = model
                .read(cx)
                .tabs
                .first()
                .expect("initial terminal tab")
                .clone();
            let row_bounds = window
                .try_find(("sidebar-terminal", tab.id))
                .expect("sidebar terminal row")
                .bounds();
            let title_bounds = window
                .try_find(("sidebar-terminal-title", tab.id))
                .expect("sidebar terminal title")
                .bounds();
            (tab.id, tab.name, row_bounds, title_bounds)
        })
        .expect("update window");

    // Start in-place rename and dismiss with Escape.
    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| s.start_rename_tab(tab_id, window, cx));
        window.render_frame(cx);
        let input_bounds = window
            .try_find("terminal-rename-input")
            .expect("in-place terminal rename input must render")
            .bounds();
        let row_bounds_during = window
            .try_find(("sidebar-terminal", tab_id))
            .expect("sidebar terminal row during rename")
            .bounds();
        assert_eq!(
            row_bounds_during.size.height, row_bounds_before.size.height,
            "sidebar row height must not change during inline rename"
        );
        assert_eq!(
            input_bounds.origin, title_bounds_before.origin,
            "inline rename input origin must match title origin"
        );
        assert_eq!(
            input_bounds.size.height, title_bounds_before.size.height,
            "inline rename input height must match title height"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("terminal-rename-input").is_none(),
            "Escape must close in-place terminal rename"
        );
        let tab = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .expect("terminal tab")
            .clone();
        assert_eq!(tab.name, initial_name);
        assert!(!tab.custom_name);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must regain focus after Escape"
        );
    })
    .expect("update window");

    // Re-open in-place rename, replace the pre-selected name, and submit with Enter.
    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| s.start_rename_tab(tab_id, window, cx));
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_some());
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "backend enter");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("terminal-rename-input").is_none(),
            "Enter must submit and close in-place terminal rename"
        );
        let tab = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .expect("terminal tab")
            .clone();
        assert_eq!(tab.name, "backend");
        assert!(tab.custom_name);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must regain focus after renaming"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn terminal_rename_starts_from_the_title_the_row_shows(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let tab_id = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let model = shell.read(cx).model().clone();
            let tab_id = model.read(cx).tabs.first().expect("initial tab").id;
            model.update(cx, |m, cx| {
                let running = RunningProgram {
                    // A composer command can span lines; the single-line input drops the break.
                    command: "clau\nde".into(),
                    agent: None,
                    session: None,
                };
                m.set_terminal_running(tab_id, Some(running), cx);
            });
            tab_id
        })
        .expect("update window");
    let tab = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let model = shell.read(cx).model().read(cx);
            model
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .expect("tab")
                .clone()
        })
    };
    let start_rename = |cx: &mut TestAppContext| {
        cx.update_window(handle, |_, window, cx| {
            shell.update(cx, |s, cx| s.start_rename_tab(tab_id, window, cx));
            window.render_frame(cx);
        })
        .expect("update window");
    };

    // Confirming the untouched title keeps the row following the running program.
    // The cursor moves first: Enter over a full selection empties the field.
    start_rename(cx);
    cx.simulate_keystrokes(handle, "right enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_none());
    })
    .expect("update window");
    assert!(!tab(cx).custom_name);

    // Editing starts from the shown title, not from the stored "Terminal <n>".
    start_rename(cx);
    cx.simulate_keystrokes(handle, "right x enter");
    assert_eq!(tab(cx).name, "claudex");
    assert!(tab(cx).custom_name);
}

/// A Project with a fake `gh` that answers from `prs.json` beside it, so a test can add pull
/// requests while the app runs. `calls.log` records every command.
struct GhProject {
    _temp: tempfile::TempDir,
    core: Arc<Core>,
    project: oxide_core::ProjectSummary,
    repo_dir: std::path::PathBuf,
    bin_dir: std::path::PathBuf,
}

impl GhProject {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("tempdir");
        let repo_dir = temp.path().join("repo");
        let bin_dir = temp.path().join("bin");
        std::fs::create_dir_all(&repo_dir).expect("create repo dir");
        std::fs::create_dir_all(&bin_dir).expect("create bin dir");
        for args in [
            &["init", "-q", "-b", "main"][..],
            &[
                "remote",
                "add",
                "origin",
                "https://github.com/fake/repo.git",
            ],
            &[
                "-c",
                "user.name=T",
                "-c",
                "user.email=t@example.com",
                "commit",
                "-qm",
                "init",
                "--allow-empty",
            ],
        ] {
            run_git(&repo_dir, args);
        }
        let gh_fixtures =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
        for launcher in ["gh", "gh.cmd"] {
            std::fs::copy(gh_fixtures.join(launcher), bin_dir.join(launcher))
                .expect("copy fake gh launcher");
        }
        std::fs::write(bin_dir.join("gh.py"), PER_TERMINAL_GH).expect("write fake gh.py");

        let core = Arc::new(Core::open(temp.path().join("home")).expect("open core"));
        core.set_gh_search_path(Some(vec![bin_dir.clone()]));
        let project = core
            .add_project(repo_dir.to_str().expect("utf8 path"))
            .expect("add project");
        let gh = Self {
            _temp: temp,
            core,
            project,
            repo_dir,
            bin_dir,
        };
        gh.set_pull_requests(&[
            (10, "me", "2026-01-01T00:00:00Z", "feat/first"),
            (11, "bob", "2026-01-02T00:00:00Z", "feat/second"),
        ]);
        gh
    }

    /// `(number, author, created_at, head)` for each open pull request of `fake/repo`.
    fn set_pull_requests(&self, prs: &[(u32, &str, &str, &str)]) {
        let rows: Vec<String> = prs
            .iter()
            .map(|(number, author, created_at, head)| {
                format!(
                    r#"{{"number":{number},"title":"PR {number}","url":"https://github.com/fake/repo/pull/{number}","state":"OPEN","isDraft":false,"baseRefName":"main","headRefName":"{head}","headRefOid":"1","author":{{"login":"{author}"}},"createdAt":"{created_at}","body":"","comments":[],"reviews":[],"reviewRequests":[],"assignees":[],"labels":[],"statusCheckRollup":[],"mergeStateStatus":"CLEAN"}}"#
                )
            })
            .collect();
        std::fs::write(
            self.bin_dir.join("prs.json"),
            format!("[{}]", rows.join(",")),
        )
        .expect("write prs.json");
    }
}

fn run_git(dir: &std::path::Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .expect("run git");
    assert!(status.success(), "git {args:?}");
}

const PER_TERMINAL_GH: &str = r#"#!/usr/bin/env python3
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
args = sys.argv[1:]
with open(os.path.join(here, "calls.log"), "a") as log:
    log.write(" ".join(args) + "\n")
with open(os.path.join(here, "prs.json")) as f:
    prs = json.load(f)

if args[:2] == ["auth", "status"]:
    print("Logged in to github.com account me (keyring)")
elif args[:2] == ["repo", "view"]:
    print(json.dumps({"mergeCommitAllowed": True, "defaultBranchRef": {"name": "main"}}))
elif args[:2] == ["api", "user"]:
    print("me")
elif args[:2] == ["api", "graphql"]:
    print(json.dumps({"data": {"repository": None}}))
elif args[:2] == ["issue", "list"]:
    print("[]")
elif args[:2] == ["pr", "list"]:
    if "--head" in args:
        prs = [p for p in prs if p["headRefName"] == args[args.index("--head") + 1]]
    if "--author" in args:
        prs = [p for p in prs if p["author"]["login"] == "me"]
    print(json.dumps(prs))
elif args[:2] == ["pr", "view"]:
    for item in prs:
        if str(item["number"]) == args[2]:
            print(json.dumps(item))
            sys.exit(0)
    sys.exit(1)
"#;

fn has_dock(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle) -> bool {
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        window.try_find("workspace-tools-dock").is_some()
    })
    .expect("update window")
}

#[gpui_kit::test]
fn right_dock_is_scoped_per_terminal(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    cx.update(|cx| init_app(&gh.core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    let model = cx.update(|cx| shell.read(cx).model().clone());
    let open = |cx: &mut TestAppContext| {
        model.update(cx, |m, cx| {
            m.open_terminal(Some(gh.project.id), cx);
            m.selected_tab_id.expect("selected tab")
        })
    };
    let select =
        |cx: &mut TestAppContext, tab| model.update(cx, |m, cx| m.select_terminal(tab, cx));

    let first = open(cx);
    let second = open(cx);
    assert!(
        !has_dock(cx, handle),
        "a new Terminal starts with the dock closed"
    );

    select(cx, first);
    model.update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
    model.update(cx, |m, cx| m.set_tools_width(Some(520.0), cx));
    assert!(has_dock(cx, handle));

    select(cx, second);
    assert!(
        !has_dock(cx, handle),
        "opening it on one leaves the other closed"
    );
    model.update(cx, |m, cx| m.select_tool(RightTool::Issues, cx));
    assert!(has_dock(cx, handle));
    assert_eq!(model.read_with(cx, |m, _| m.tools_width), Some(520.0));

    select(cx, first);
    assert!(has_dock(cx, handle));
    assert_eq!(
        model.read_with(cx, |m, _| m.active_tool()),
        RightTool::PullRequests
    );
    model.update(cx, |m, cx| m.toggle_tools(cx));
    assert!(!has_dock(cx, handle));

    select(cx, second);
    assert!(
        has_dock(cx, handle),
        "closing it on one leaves the other open"
    );
    assert_eq!(
        model.read_with(cx, |m, _| m.active_tool()),
        RightTool::Issues
    );
}

#[gpui_kit::test]
fn each_terminal_keeps_its_open_pull_request_and_unsent_comment(cx: &mut TestAppContext) {
    cx.executor().allow_parking();
    let gh = GhProject::new();
    cx.update(|cx| init_app(&gh.core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 2000., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    let model = cx.update(|cx| shell.read(cx).model().clone());
    let prs = cx.update(|cx| shell.read(cx).prs_view().clone());
    let open = |cx: &mut TestAppContext| {
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.open_terminal(Some(gh.project.id), cx);
            m.selected_tab_id.expect("selected tab")
        })
    };
    let draw = |cx: &mut TestAppContext| {
        cx.run_until_parked();
        cx.update_window(handle, |_, window, cx| window.render_frame(cx))
            .expect("draw");
    };
    let shown = |cx: &mut TestAppContext| prs.read_with(cx, |p, _| p.open_number());
    let comment = |cx: &mut TestAppContext| prs.read_with(cx, |p, cx| p.comment_text(cx));
    let type_comment = |cx: &mut TestAppContext, text: &str| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click("pr-tab-conversation", cx);
            window.render_frame(cx);
            prs.update(cx, |p, cx| p.focus_comment(window, cx));
            window.render_frame(cx);
        })
        .expect("focus comment");
        cx.simulate_input(handle, text);
    };

    let first = open(cx);
    model.update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
    draw(cx);
    prs.update(cx, |p, cx| p.open_detail(10, cx));
    draw(cx);
    type_comment(cx, "for ten");

    let second = open(cx);
    model.update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
    draw(cx);
    assert_eq!(shown(cx), None, "a new Terminal shows the list");
    prs.update(cx, |p, cx| p.open_detail(11, cx));
    draw(cx);
    assert_eq!(comment(cx), "", "a comment belongs to its pull request");
    type_comment(cx, "for eleven");

    model.update(cx, |m, cx| m.select_terminal(first, cx));
    draw(cx);
    assert_eq!(shown(cx), Some(10));
    assert_eq!(comment(cx), "for ten");

    model.update(cx, |m, cx| m.select_terminal(second, cx));
    draw(cx);
    assert_eq!(shown(cx), Some(11));
    assert_eq!(comment(cx), "for eleven");
}

/// Newer than any command a test runs, and older than all of them.
const NEW: &str = "2099-01-01T00:00:00Z";
const OLD: &str = "2026-01-01T00:00:00Z";

/// A shell over a [`GhProject`], as the pull request tests drive it.
struct DockHarness {
    handle: gpui_kit::AnyWindowHandle,
    model: Entity<WorkspaceModel>,
    prs: Entity<oxide_app_lib::pull_requests::surface::PullRequestsSurface>,
    /// When the command or turn the sightings come from started.
    since: std::time::SystemTime,
}

impl DockHarness {
    fn new(gh: &GhProject, cx: &mut TestAppContext) -> Self {
        cx.executor().allow_parking();
        cx.update(|cx| init_app(&gh.core, UiStorage::in_memory(), cx));
        let (handle, shell) = open_test_window(cx, 1280., 2000., |window, cx| {
            cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
        });
        let model = cx.update(|cx| shell.read(cx).model().clone());
        let prs = cx.update(|cx| shell.read(cx).prs_view().clone());
        model.update(cx, |m, cx| m.load_projects(cx));
        let harness = Self {
            handle,
            model,
            prs,
            since: std::time::SystemTime::now(),
        };
        harness.draw(cx);
        harness
    }

    fn draw(&self, cx: &mut TestAppContext) {
        cx.run_until_parked();
        cx.update_window(self.handle, |_, window, cx| window.render_frame(cx))
            .expect("draw");
        cx.run_until_parked();
    }

    fn open_terminal(&self, project: Option<u32>, cx: &mut TestAppContext) -> u32 {
        let tab = self.model.update(cx, |m, cx| {
            m.open_terminal(project, cx);
            m.selected_tab_id.expect("selected tab")
        });
        self.draw(cx);
        tab
    }

    fn select(&self, tab: u32, cx: &mut TestAppContext) {
        self.model.update(cx, |m, cx| m.select_terminal(tab, cx));
        self.draw(cx);
    }

    fn link(&self, tab: u32, number: u32, cx: &mut TestAppContext) {
        let sighting = PullRequestSighting::Link {
            url: format!("https://github.com/fake/repo/pull/{number}"),
            since: self.since,
        };
        self.sight(tab, sighting, cx);
    }

    fn turn_ended(&self, tab: u32, cx: &mut TestAppContext) {
        let sighting = PullRequestSighting::TurnEnded { since: self.since };
        self.sight(tab, sighting, cx);
    }

    fn sight(&self, tab: u32, sighting: PullRequestSighting, cx: &mut TestAppContext) {
        self.model
            .update(cx, |m, cx| m.pull_request_sighted(tab, sighting, cx));
        self.draw(cx);
    }

    fn dock_open(&self, cx: &mut TestAppContext) -> bool {
        self.model.read_with(cx, |m, _| m.show_tools())
    }

    fn shown(&self, cx: &mut TestAppContext) -> Option<u32> {
        self.prs.read_with(cx, |p, _| p.open_number())
    }

    fn assert_nothing_opened(&self, why: &str, cx: &mut TestAppContext) {
        assert!(!self.dock_open(cx), "{why}");
        assert_eq!(self.shown(cx), None, "{why}");
    }

    /// Has a reporting agent run in `tab`, in `folder`.
    fn run_agent(&self, gh: &GhProject, tab: u32, cx: &mut TestAppContext) {
        let folder = gh.repo_dir.to_string_lossy().into_owned();
        self.model.update(cx, |m, cx| {
            m.update_terminal_place(
                tab,
                oxide_core::TerminalPlace {
                    folder,
                    project_id: Some(gh.project.id),
                    repository: None,
                },
                cx,
            );
            m.set_terminal_running(
                tab,
                Some(RunningProgram {
                    command: "claude".into(),
                    agent: oxide_app_lib::terminal::agent_icons::detect_cli_agent(Some("claude")),
                    session: None,
                }),
                cx,
            );
        });
        self.draw(cx);
    }
}

#[gpui_kit::test]
fn a_new_pull_request_waits_in_the_dock_of_its_background_terminal(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let first = ui.open_terminal(Some(gh.project.id), cx);
    let second = ui.open_terminal(Some(gh.project.id), cx);
    gh.set_pull_requests(&[(10, "me", OLD, "feat/first"), (12, "me", NEW, "feat/new")]);
    let focused = cx
        .update_window(ui.handle, |_, window, cx| window.focused(cx))
        .expect("focus");

    ui.link(first, 12, cx);

    assert_eq!(
        ui.model.read_with(cx, |m, _| m.selected_tab_id),
        Some(second)
    );
    ui.assert_nothing_opened("the other Terminal is left alone", cx);
    let focused_after = cx
        .update_window(ui.handle, |_, window, cx| window.focused(cx))
        .expect("focus");
    assert!(focused == focused_after, "focus stays where it was");

    ui.select(first, cx);
    assert!(ui.dock_open(cx));
    assert_eq!(ui.shown(cx), Some(12));

    // Once shown, the same link opens nothing again, there or elsewhere.
    ui.model.update(cx, |m, cx| m.toggle_tools(cx));
    ui.draw(cx);
    ui.link(first, 12, cx);
    assert!(!ui.dock_open(cx), "a dock the user closed stays closed");
    ui.select(second, cx);
    ui.link(second, 12, cx);
    ui.assert_nothing_opened("the first Terminal to show it keeps it", cx);
}

#[gpui_kit::test]
fn an_open_dock_switches_to_the_new_pull_request_and_the_list_includes_it(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let tab = ui.open_terminal(Some(gh.project.id), cx);
    ui.model
        .update(cx, |m, cx| m.select_tool(RightTool::Issues, cx));
    ui.draw(cx);
    gh.set_pull_requests(&[
        (10, "me", OLD, "feat/first"),
        (12, "me", NEW, "feat/new"),
        (13, "me", NEW, "feat/newer"),
    ]);

    // Several from one command: the last one stays, however their checks come back.
    ui.link(tab, 13, cx);
    ui.link(tab, 12, cx);

    assert_eq!(
        ui.model.read_with(cx, |m, _| m.active_tool()),
        RightTool::PullRequests
    );
    assert_eq!(ui.shown(cx), Some(13));
    cx.update_window(ui.handle, |_, window, cx| {
        window.click("dock-tab-prs", cx);
        window.render_frame(cx);
    })
    .expect("back to the list");
    ui.draw(cx);
    cx.update_window(ui.handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-row-13").is_some());
    })
    .expect("listed");
}

#[gpui_kit::test]
fn only_the_users_new_pull_requests_of_the_project_open(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let home = ui.open_terminal(None, cx);
    gh.set_pull_requests(&[
        (10, "me", OLD, "feat/first"),
        (11, "bob", NEW, "feat/theirs"),
        (12, "me", NEW, "feat/new"),
    ]);
    ui.link(home, 12, cx);
    ui.assert_nothing_opened("a Terminal of no Project", cx);

    let tab = ui.open_terminal(Some(gh.project.id), cx);
    ui.link(tab, 11, cx);
    ui.assert_nothing_opened("another author", cx);
    ui.link(tab, 10, cx);
    ui.assert_nothing_opened("opened before the command", cx);
    ui.sight(
        tab,
        PullRequestSighting::Link {
            url: "https://github.com/fake/other/pull/12".into(),
            since: std::time::SystemTime::now(),
        },
        cx,
    );
    ui.assert_nothing_opened("another repository", cx);
}

#[gpui_kit::test]
fn the_end_of_a_turn_finds_the_new_pull_request_of_the_branch(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let first = ui.open_terminal(Some(gh.project.id), cx);
    let second = ui.open_terminal(Some(gh.project.id), cx);
    ui.run_agent(&gh, first, cx);
    ui.run_agent(&gh, second, cx);
    gh.set_pull_requests(&[(12, "me", NEW, "main")]);

    ui.turn_ended(second, cx);
    ui.assert_nothing_opened("two agents share the branch", cx);

    ui.model
        .update(cx, |m, cx| m.set_terminal_running(first, None, cx));
    ui.turn_ended(second, cx);
    assert!(ui.dock_open(cx));
    assert_eq!(ui.shown(cx), Some(12));
}

#[gpui_kit::test]
fn a_half_filled_new_pull_request_survives_the_switch(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let tab = ui.open_terminal(Some(gh.project.id), cx);
    ui.model
        .update(cx, |m, cx| m.select_tool(RightTool::PullRequests, cx));
    ui.draw(cx);
    let start_create = |cx: &mut TestAppContext| {
        cx.update_window(ui.handle, |_, window, cx| {
            ui.prs.update(cx, |p, cx| p.start_create(window, cx));
        })
        .expect("start create");
        ui.draw(cx);
    };
    let title = |cx: &mut TestAppContext| ui.prs.read_with(cx, |p, cx| p.create_title(cx));
    start_create(cx);
    cx.update_window(ui.handle, |_, window, cx| {
        ui.prs.update(cx, |p, cx| p.focus_create_title(window, cx));
        window.render_frame(cx);
    })
    .expect("focus title");
    cx.simulate_input(ui.handle, " half written");
    let typed = title(cx);
    assert!(typed.contains("half written"), "{typed}");

    gh.set_pull_requests(&[(12, "me", NEW, "feat/new")]);
    ui.link(tab, 12, cx);
    assert_eq!(ui.shown(cx), Some(12));

    start_create(cx);
    assert_eq!(title(cx), typed);
}

#[gpui_kit::test]
fn with_the_setting_off_no_dock_opens(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    let tab = ui.open_terminal(Some(gh.project.id), cx);
    gh.set_pull_requests(&[(12, "me", NEW, "main")]);
    cx.update(|cx| {
        let storage = &oxide_app_lib::bridge::CoreGlobal::read(cx).storage;
        assert!(
            oxide_app_lib::preferences::auto_open_pull_requests(storage),
            "on by default"
        );
        oxide_app_lib::preferences::set_auto_open_pull_requests(storage, false);
    });
    ui.run_agent(&gh, tab, cx);

    ui.link(tab, 12, cx);
    ui.turn_ended(tab, cx);

    ui.assert_nothing_opened("the setting is off", cx);
}

#[gpui_kit::test]
fn settings_has_a_switch_for_opening_new_pull_requests(cx: &mut TestAppContext) {
    let gh = GhProject::new();
    let ui = DockHarness::new(&gh, cx);
    ui.model.update(cx, |m, cx| m.toggle_settings(cx));
    ui.draw(cx);
    let click = |id: &'static str, cx: &mut TestAppContext| {
        cx.update_window(ui.handle, |_, window, cx| {
            window.render_frame(cx);
            window.click(id, cx);
        })
        .expect("click");
        ui.draw(cx);
    };
    let enabled = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            oxide_app_lib::preferences::auto_open_pull_requests(
                &oxide_app_lib::bridge::CoreGlobal::read(cx).storage,
            )
        })
    };

    click("settings-tab-github", cx);
    click("settings-auto-open-pull-requests", cx);
    assert!(!enabled(cx));
    click("settings-auto-open-pull-requests", cx);
    assert!(enabled(cx));
}

#[gpui_kit::test]
fn empty_terminal_centre_shows_projects_and_opens_on_click(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let p1_dir = temp.path().join("alpha");
    let p2_dir = temp.path().join("beta");
    std::fs::create_dir_all(&p1_dir).expect("create p1 dir");
    std::fs::create_dir_all(&p2_dir).expect("create p2 dir");
    let project1 = core
        .add_project(p1_dir.to_str().expect("utf8 path"))
        .expect("add project1");
    let project2 = core
        .add_project(p2_dir.to_str().expect("utf8 path"))
        .expect("add project2");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let model = shell.read(cx).model().clone();
        let initial_tabs: Vec<u32> = model.read(cx).tabs.iter().map(|t| t.id).collect();
        for id in initial_tabs {
            model.update(cx, |m, cx| m.request_close_terminal(id, window, cx));
        }
        window.render_frame(cx);
        assert!(window.try_find("empty-terminal-centre").is_some());
        assert!(
            window
                .try_find(("empty-state-project", project1.id))
                .is_some()
        );
        assert!(
            window
                .try_find(("empty-state-project", project2.id))
                .is_some()
        );

        // Clicking a project opens a terminal for it and leaves the empty state.
        window.click(("empty-state-project", project2.id), cx);
        assert_eq!(
            shell.read(cx).model().read(cx).tabs.len(),
            1,
            "clicking empty-state-project must open a tab"
        );
    })
    .expect("update window");

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("empty-terminal-centre").is_none());
        let tab_id = shell
            .read(cx)
            .model()
            .read(cx)
            .selected_tab_id
            .expect("opened tab");

        // Hovering the terminal row reveals its close button immediately.
        window.hover(("sidebar-terminal", tab_id), cx);
        assert!(
            window
                .try_find(("sidebar-close-terminal", tab_id))
                .is_some()
        );
        window.click(("sidebar-close-terminal", tab_id), cx);
    })
    .expect("update window");

    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("empty-terminal-centre").is_some());
        assert!(
            window
                .try_find(("empty-state-project", project2.id))
                .is_some()
        );
        assert!(
            window
                .try_find(("empty-state-project", project1.id))
                .is_none(),
            "once a project has been opened, only recent projects are shown"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn sidebar_terminals_and_projects_reorder_via_drag_and_drop(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};
    use oxide_app_lib::shortcuts::NextTerminal;
    use oxide_app_lib::terminal::sidebar_entries::{SidebarEntry, SidebarTopKey, sidebar_entries};

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let p1_dir = temp.path().join("alpha");
    let p2_dir = temp.path().join("beta");
    let p3_dir = temp.path().join("gamma");
    std::fs::create_dir_all(&p1_dir).expect("create p1 dir");
    std::fs::create_dir_all(&p2_dir).expect("create p2 dir");
    std::fs::create_dir_all(&p3_dir).expect("create p3 dir");
    let p1 = core
        .add_project(p1_dir.to_str().expect("utf8 path"))
        .expect("add p1");
    let p2 = core
        .add_project(p2_dir.to_str().expect("utf8 path"))
        .expect("add p2");
    let p3 = core
        .add_project(p3_dir.to_str().expect("utf8 path"))
        .expect("add p3");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        // Initial tab 1 is projectless. Add 3 tabs in p1, 2 tabs in p2, 1 tab in p3, and 1 projectless.
        model.update(cx, |m, cx| {
            m.open_terminal(Some(p1.id), cx); // 2
            m.open_terminal(Some(p1.id), cx); // 3
            m.open_terminal(Some(p1.id), cx); // 4
            m.open_terminal(Some(p2.id), cx); // 5
            m.open_terminal(Some(p2.id), cx); // 6
            m.open_terminal(Some(p3.id), cx); // 7 (single-terminal project)
            m.open_terminal(None, cx); // 8 (single projectless)
        });
        window.render_frame(cx);

        // 1) Reorder terminals within multi-terminal Project p1: drag tab 2 below tab 4.
        let from_2 = window.find(("sidebar-terminal", 2u32)).bounds().center();
        let b4 = window.find(("sidebar-terminal", 4u32)).bounds();
        let below_4 = point(b4.center().x, b4.bottom() - px(2.0));
        window.drag(from_2, below_4, cx);
        window.render_frame(cx);

        model.read_with(cx, |m, _| {
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let top_keys: Vec<SidebarTopKey> = entries.iter().map(SidebarEntry::top_key).collect();
            assert_eq!(
                top_keys,
                vec![
                    SidebarTopKey::Terminal(1),
                    SidebarTopKey::Project(p1.id),
                    SidebarTopKey::Project(p2.id),
                    SidebarTopKey::Project(p3.id),
                    SidebarTopKey::Terminal(8),
                ]
            );
            match &entries[1] {
                SidebarEntry::Group { tabs, .. } => {
                    let ids: Vec<u32> = tabs.iter().map(|t| t.id).collect();
                    assert_eq!(ids, vec![3, 4, 2]);
                }
                _ => panic!("expected p1 group"),
            }
        });

        // Verify NextTerminal follows the new sidebar order.
        model.update(cx, |m, cx| m.select_terminal(3, cx));
        let focus = shell.read(cx).focus_handle().clone();
        focus.focus(window, cx);
        window.render_frame(cx);
        focus.dispatch_action(&NextTerminal, window, cx);
        window.render_frame(cx);
        assert_eq!(model.read(cx).selected_tab_id, Some(4));
        focus.dispatch_action(&NextTerminal, window, cx);
        window.render_frame(cx);
        assert_eq!(model.read(cx).selected_tab_id, Some(2));

        // 2) Dragging child terminal of p1 outside p1 (onto p2) does NOT move it into p2.
        let from_3 = window.find(("sidebar-terminal", 3u32)).bounds().center();
        let onto_p2 = window.find(("sidebar-group", p2.id)).bounds().center();
        window.drag(from_3, onto_p2, cx);
        window.render_frame(cx);
        model.read_with(cx, |m, _| {
            let p1_ids: Vec<u32> = m
                .tabs
                .iter()
                .filter(|t| t.project_id == Some(p1.id))
                .map(|t| t.id)
                .collect();
            assert_eq!(p1_ids, vec![3, 4, 2]);
        });

        // 3) Reorder unfolded Project group p1 below Project group p2 by dragging group header.
        let p1_header = window.find(("sidebar-group", p1.id)).bounds().center();
        let b6 = window.find(("sidebar-terminal", 6u32)).bounds();
        let p2_last = point(b6.center().x, b6.bottom() - px(2.0));
        window.drag(p1_header, p2_last, cx);
        window.render_frame(cx);

        model.read_with(cx, |m, _| {
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let top_keys: Vec<SidebarTopKey> = entries.iter().map(SidebarEntry::top_key).collect();
            assert_eq!(
                top_keys,
                vec![
                    SidebarTopKey::Terminal(1),
                    SidebarTopKey::Project(p2.id),
                    SidebarTopKey::Project(p1.id),
                    SidebarTopKey::Project(p3.id),
                    SidebarTopKey::Terminal(8),
                ]
            );
        });

        // 4) Fold p1 and reorder folded p1 above p2.
        window.click(("sidebar-group", p1.id), cx);
        window.render_frame(cx);
        assert!(model.read(cx).folded_projects.contains(&p1.id));

        let p1_folded_header = window.find(("sidebar-group", p1.id)).bounds().center();
        let bp2 = window.find(("sidebar-group", p2.id)).bounds();
        let above_p2 = point(bp2.center().x, bp2.top() + px(2.0));
        window.drag(p1_folded_header, above_p2, cx);
        window.render_frame(cx);

        model.read_with(cx, |m, _| {
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let top_keys: Vec<SidebarTopKey> = entries.iter().map(SidebarEntry::top_key).collect();
            assert_eq!(
                top_keys,
                vec![
                    SidebarTopKey::Terminal(1),
                    SidebarTopKey::Project(p1.id),
                    SidebarTopKey::Project(p2.id),
                    SidebarTopKey::Project(p3.id),
                    SidebarTopKey::Terminal(8),
                ]
            );
        });

        // 5) Reorder single open terminals: projectless tab 8 to top, and single-terminal project p3 above p2.
        let from_8 = window.find(("sidebar-terminal", 8u32)).bounds().center();
        let b1 = window.find(("sidebar-terminal", 1u32)).bounds();
        let above_1 = point(b1.center().x, b1.top() + px(2.0));
        window.drag(from_8, above_1, cx);
        window.render_frame(cx);

        let from_p3 = window.find(("sidebar-terminal", 7u32)).bounds().center();
        let bp2_again = window.find(("sidebar-group", p2.id)).bounds();
        let above_p2_again = point(bp2_again.center().x, bp2_again.top() + px(2.0));
        window.drag(from_p3, above_p2_again, cx);
        window.render_frame(cx);

        let expected_top = vec![
            SidebarTopKey::Terminal(8),
            SidebarTopKey::Terminal(1),
            SidebarTopKey::Project(p1.id),
            SidebarTopKey::Project(p3.id),
            SidebarTopKey::Project(p2.id),
        ];
        model.read_with(cx, |m, _| {
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let top_keys: Vec<SidebarTopKey> = entries.iter().map(SidebarEntry::top_key).collect();
            assert_eq!(top_keys, expected_top);
        });

        // Dragging outside the sidebar cancels without reordering.
        let from_8_cancel = window.find(("sidebar-terminal", 8u32)).bounds().center();
        window.drag(from_8_cancel, point(px(600.), from_8_cancel.y), cx);
        window.render_frame(cx);
        model.read_with(cx, |m, _| {
            let entries = sidebar_entries(&m.tabs, &m.projects);
            let top_keys: Vec<SidebarTopKey> = entries.iter().map(SidebarEntry::top_key).collect();
            assert_eq!(top_keys, expected_top);
        });

        // 6) Verify live drop indicator appears mid-drag and disappears on release,
        //    and click/double-click still work normally.
        let start = window.find(("sidebar-terminal", 8u32)).bounds().center();
        let b7 = window.find(("sidebar-terminal", 7u32)).bounds();
        let target = point(b7.center().x, b7.bottom() - px(2.0));
        window.dispatch_event(
            PlatformInput::MouseDown(MouseDownEvent {
                button: MouseButton::Left,
                position: start,
                modifiers: Modifiers::default(),
                click_count: 1,
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: start + point(px(0.), px(12.)),
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
            cx,
        );
        window.dispatch_event(
            PlatformInput::MouseMove(MouseMoveEvent {
                position: target,
                pressed_button: Some(MouseButton::Left),
                modifiers: Modifiers::default(),
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(
            window.try_find("sidebar-drop-indicator").is_some(),
            "drop indicator must be visible while hovering a valid landing slot"
        );
        window.dispatch_event(
            PlatformInput::MouseUp(MouseUpEvent {
                button: MouseButton::Left,
                position: target,
                modifiers: Modifiers::default(),
                click_count: 1,
            }),
            cx,
        );
        window.render_frame(cx);
        assert!(
            window.try_find("sidebar-drop-indicator").is_none(),
            "drop indicator must disappear after drop"
        );

        // Click selects terminal and double-click opens inline rename.
        window.click(("sidebar-terminal", 1u32), cx);
        window.render_frame(cx);
        assert_eq!(model.read(cx).selected_tab_id, Some(1));
        window.double_click(("sidebar-terminal", 1u32), cx);
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_some());
    })
    .expect("update window");
}

fn dispatch_middle_mouse(
    window: &mut Window,
    down_at: gpui_kit::Point<gpui_kit::Pixels>,
    up_at: gpui_kit::Point<gpui_kit::Pixels>,
    cx: &mut gpui_kit::App,
) {
    window.dispatch_event(
        gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
            button: MouseButton::Middle,
            position: down_at,
            modifiers: gpui_kit::Modifiers::default(),
            click_count: 1,
            first_mouse: false,
        }),
        cx,
    );
    window.dispatch_event(
        gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
            button: MouseButton::Middle,
            position: up_at,
            modifiers: gpui_kit::Modifiers::default(),
            click_count: 1,
        }),
        cx,
    );
}

#[gpui_kit::test]
fn middle_click_on_sidebar_terminal_closes_it(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project_dir = temp.path().join("proj");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let project = core
        .add_project(project_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            let initial_ids: Vec<u32> = m.tabs.iter().map(|t| t.id).collect();
            for id in initial_ids {
                m.close_terminal(id, cx);
            }
            m.open_terminal(Some(project.id), cx);
            m.open_terminal(Some(project.id), cx);
        });
        window.render_frame(cx);
        let tabs = &model.read(cx).tabs;
        assert_eq!(tabs.len(), 2);
        let first_tab_id = tabs[0].id;
        let second_tab_id = tabs[1].id;

        // Pressing middle mouse on a terminal and releasing outside does not close it.
        let center = window
            .find(("sidebar-terminal", first_tab_id))
            .bounds()
            .center();
        let outside = point(px(1200.0), px(700.0));
        dispatch_middle_mouse(window, center, outside, cx);
        window.render_frame(cx);
        assert_eq!(model.read(cx).tabs.len(), 2);

        // Middle-clicking a terminal row closes it.
        dispatch_middle_mouse(window, center, center, cx);
        window.render_frame(cx);
        let tabs = &model.read(cx).tabs;
        assert_eq!(tabs.len(), 1);
        assert_eq!(tabs[0].id, second_tab_id);
        assert!(
            window
                .try_find(("sidebar-terminal", first_tab_id))
                .is_none()
        );
        assert!(
            window
                .try_find(("sidebar-terminal", second_tab_id))
                .is_some()
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn middle_click_on_code_tab_closes_it(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("a.rs"), "fn a() {}\n").expect("write a.rs");
    std::fs::write(repo_dir.join("b.rs"), "fn b() {}\n").expect("write b.rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    let window = &mut window;

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("a.rs".to_string(), true, win, cx);
            view.open_file("b.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(win.try_find(("code-tab", 0usize)).is_some());
        assert!(win.try_find(("code-tab", 1usize)).is_some());

        // Pressing middle mouse on a tab and releasing outside does not close it.
        let tab0_center = win.find(("code-tab", 0usize)).bounds().center();
        let outside = point(px(900.0), px(650.0));
        dispatch_middle_mouse(win, tab0_center, outside, cx);
        win.render_frame(cx);
        assert!(win.try_find(("code-tab", 0usize)).is_some());
        assert!(win.try_find(("code-tab", 1usize)).is_some());

        // Middle-clicking the first code tab closes it, leaving only one tab.
        dispatch_middle_mouse(win, tab0_center, tab0_center, cx);
        win.render_frame(cx);
        assert!(win.try_find(("code-tab", 0usize)).is_some());
        assert!(win.try_find(("code-tab", 1usize)).is_none());
    });
}

#[gpui_kit::test]
fn right_dock_tabs_are_keyboard_focusable_and_switchable(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.toggle_tools(cx));
        window.render_frame(cx);
        assert!(window.try_find("dock-tab-issues").is_some());
        assert!(window.try_find("dock-tab-prs").is_some());
        assert_eq!(
            window.find("dock-tab-issues").focused(),
            Some(false),
            "dock-tab-issues must track focus"
        );
        assert_eq!(
            window.find("dock-tab-prs").focused(),
            Some(false),
            "dock-tab-prs must track focus"
        );

        // Focus dock-tab-issues and verify it is focused.
        let issues_tab_fh = shell.read(cx).issues_tab_focus_handle().clone();
        issues_tab_fh.focus(window, cx);
        window.render_frame(cx);
        assert_eq!(window.find("dock-tab-issues").focused(), Some(true));
    })
    .expect("update window");

    // Right arrow moves focus to dock-tab-prs.
    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("dock-tab-prs").focused(),
            Some(true),
            "Right arrow must move focus to dock-tab-prs"
        );
    })
    .expect("update window");

    // Enter activates PullRequests tool and focuses PullRequestsSurface.
    cx.simulate_keystrokes(handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool(),
            RightTool::PullRequests,
            "Enter on dock-tab-prs must select PullRequests"
        );
        // Re-focus dock-tab-prs, then Left arrow moves focus back to dock-tab-issues.
        let prs_tab_fh = shell.read(cx).prs_tab_focus_handle().clone();
        prs_tab_fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("update window");

    // Left arrow moves focus back to dock-tab-issues, Space activates Issues tool.
    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("dock-tab-issues").focused(),
            Some(true),
            "Left arrow must move focus back to dock-tab-issues"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool(),
            RightTool::Issues,
            "Space on dock-tab-issues must select Issues"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn titlebar_buttons_are_keyboard_reachable(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.toggle_sidebar(cx);
            m.open_error = Some("Sample error".to_string());
            cx.notify();
        });
        window.render_frame(cx);

        let root_fh = shell.read(cx).focus_handle().clone();
        root_fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("update window");

    let mut reached = std::collections::HashSet::new();
    for _ in 0..16 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for id in [
                "titlebar-show-sidebar",
                "titlebar-error-dismiss",
                "titlebar-open-settings",
                "titlebar-toggle-dock",
            ] {
                if window.find(id).focused() == Some(true) {
                    reached.insert(id);
                }
            }
        })
        .expect("update window");
        if reached.len() == 4 {
            break;
        }
    }
    assert_eq!(
        reached.len(),
        4,
        "Tab traversal must reach all visible titlebar buttons; reached: {reached:?}"
    );
}

#[gpui_kit::test]
fn f6_and_shift_f6_cycle_across_visible_working_regions(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1500., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            m.select_tool(RightTool::Issues, cx);
        });
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // Return focus to the active Terminal to start the cycle.
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        tv.update(cx, |v, cx| v.focus_for_input(window, cx));
        window.render_frame(cx);
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    // F6: Terminal -> Code -> Issues -> Footer -> Terminals -> Files -> Terminal.
    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(
            cv.read(cx).has_focus(window, cx),
            "F6 from Terminal must focus Code half"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("issues-surface").focused(),
            Some(true),
            "F6 from Code half must focus active right dock Surface"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("footer-oxygen").focused(),
            Some(true),
            "F6 from Right dock must focus the Footer"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("sidebar-terminals").focused(),
            Some(true),
            "F6 from the Footer must focus Terminals view"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "F6 from Terminals view must focus Files view"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "F6 from Files view must wrap back to Terminal half"
        );
    })
    .expect("update window");

    // Shift+F6 reverses: Terminal -> Files -> Terminals -> Footer -> Issues -> Code -> Terminal.
    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("sidebar-terminals").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("footer-oxygen").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("issues-surface").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");
}

#[gpui_kit::test]
fn direct_region_shortcuts_expand_hidden_regions_and_toggle_centre_half(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1500., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            m.toggle_sidebar(cx); // hide sidebar
        });
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_sidebar);
    })
    .expect("update window");

    // FocusTerminalsView expands hidden sidebar and focuses Terminals view.
    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-u"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_sidebar);
        assert_eq!(window.find("sidebar-terminals").focused(), Some(true));
    })
    .expect("update window");

    // Hide sidebar again, OpenFiles expands it and focuses Files view.
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.toggle_sidebar(cx));
        window.render_frame(cx);
    })
    .expect("update window");
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_sidebar);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("update window");

    // OpenIssues / OpenPullRequests open right dock and move focus into the Surface.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-i"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_tools());
        assert_eq!(window.find("issues-surface").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, &format!("{mod_shift}-g"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("prs-surface").focused(), Some(true));
    })
    .expect("update window");

    // OpenSettings focuses SettingsView.
    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_settings);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    // Closing Settings restores focus to Terminal.
    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_settings);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    // Maximize Terminal half -> Code half hidden -> FocusCodeHalf reveals and focuses Code half.
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.toggle_maximize_half(Half::Terminal, cx));
        window.render_frame(cx);
        assert!(window.try_find("workspace-code-half").is_none());
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, &format!("{mod_shift}-d"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-code-half").is_some());
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");

    // ToggleCentreHalf bounces between Code half and Terminal half.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-r"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, &format!("{mod_shift}-r"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");
}

#[gpui_kit::test]
fn narrow_window_switches_centre_half_and_focuses_on_toggle_or_direct_jump(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    // 800px wide with sidebar (~240px) leaves < 720px centre -> narrow-half-switcher active.
    let (handle, shell) = open_test_window(cx, 800., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.open_terminal_for_project(project.id, cx));
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Reset to Terminal half in narrow mode.
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.set_last_half(Half::Terminal, cx));
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        tv.update(cx, |v, cx| v.focus_for_input(window, cx));
        window.render_frame(cx);
        assert!(window.try_find("narrow-half-switcher").is_some());
        assert!(window.try_find("workspace-code-half").is_none());
    })
    .expect("update window");

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    // ToggleCentreHalf switches narrow switcher to Code and focuses Code half.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-r"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-code-half").is_some());
        assert!(window.try_find("workspace-terminal-half").is_none());
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");

    // FocusTerminalHalf switches narrow switcher back to Terminal and focuses Terminal.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-j"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-terminal-half").is_some());
        assert!(window.try_find("workspace-code-half").is_none());
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");
}

#[gpui_kit::test]
fn hiding_focused_region_or_closing_last_tab_restores_focus_deterministically(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1500., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.open_terminal_for_project(project.id, cx));
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    // 1. Focus Files view, then hide sidebar -> focus restores to active Terminal.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, &format!("{mod_shift}-b"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_sidebar);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "hiding focused sidebar must restore focus to active Terminal"
        );
    })
    .expect("update window");

    // 2. Focus IssuesSurface, then hide right dock -> focus restores to active Terminal.
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_action(Box::new(oxide_app_lib::shortcuts::OpenIssues), cx);
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("issues-surface").focused(), Some(true));
        window.dispatch_action(Box::new(oxide_app_lib::shortcuts::ToggleTools), cx);
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_tools());
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "hiding focused right dock must restore focus to active Terminal"
        );
    })
    .expect("update window");

    // 3. Focus Code half, then maximize Terminal half -> focus restores to active Terminal.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-d"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.toggle_maximize_half(Half::Terminal, cx));
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-code-half").is_none());
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "maximizing Terminal while Code is focused must restore focus to Terminal"
        );
    })
    .expect("update window");

    // 4. Unmaximize, focus Code half, close last file tab -> focus restores to active Terminal.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-d"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(cv.read(cx).has_focus(window, cx));
        cv.update(cx, |v, cx| v.request_close_tab("main.rs", window, cx));
    })
    .expect("update window");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workspace-code-half").is_none());
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "closing last file tab must restore focus to active Terminal"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn escape_from_non_terminal_landmark_returns_focus_to_active_terminal(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1500., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.open_terminal_for_project(project.id, cx));
        shell.update(cx, |s, cx| {
            s.open_file_in_project(project.id, "main.rs".to_string(), true, window, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    for (label, shortcut) in [
        ("Terminals view", format!("{mod_shift}-u")),
        ("Files view", format!("{mod_shift}-e")),
        ("Pull requests surface", format!("{mod_shift}-g")),
        ("Code half", format!("{mod_shift}-d")),
    ] {
        cx.simulate_keystrokes(handle, &shortcut);
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            assert!(
                !tv.read(cx).has_input_focus(window, cx),
                "{label} should have taken focus away from Terminal"
            );
        })
        .expect("update window");

        cx.simulate_keystrokes(handle, "escape");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            assert!(
                tv.read(cx).has_input_focus(window, cx),
                "Escape from {label} must return focus to active Terminal"
            );
        })
        .expect("update window");
    }

    // Also verify Escape from dock tab returns focus to active Terminal.
    cx.update_window(handle, |_, window, cx| {
        let tab_fh = shell.read(cx).issues_tab_focus_handle().clone();
        tab_fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from dock tab must return focus to active Terminal"
        );
    })
    .expect("update window");
}

fn press_key(cx: &mut TestAppContext, handle: gpui_kit::AnyWindowHandle, key: &'static str) {
    let keystroke = gpui_kit::Keystroke::parse(key).expect("parse keystroke");
    cx.update_window(handle, |_, window, cx| {
        window.dispatch_event(
            gpui_kit::PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                keystroke: keystroke.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke }),
            cx,
        );
    })
    .expect("press key");
    cx.run_until_parked();
}

#[gpui_kit::test]
fn split_button_keyboard_operation(cx: &mut TestAppContext) {
    use gpui_kit::InteractiveElement as _;
    use gpui_kit::component::Root;
    use oxide_app_lib::shared::split_button::{
        SplitButtonProps, render_split_button, render_split_menu_item,
    };

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct SplitHost {
        focus_handle: gpui_kit::FocusHandle,
        primary_clicks: usize,
        selected_option: Option<usize>,
        menu_open: bool,
    }

    impl Render for SplitHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity();
            let e_main = entity.clone();
            let e_open = entity.clone();
            let e_menu = entity;

            div()
                .size_full()
                .track_focus(&self.focus_handle)
                .child(gpui_kit::component::button::Button::new("before-split").label("Before"))
                .child(render_split_button(
                    SplitButtonProps {
                        id_prefix: "test-split".into(),
                        label: "Merge".into(),
                        icon: None,
                        disabled: false,
                        loading: false,
                        menu_disabled: false,
                        risky: false,
                        tooltip: None,
                        menu_open: Some(self.menu_open),
                        on_menu_open_change: Some(Rc::new(move |open, _, cx| {
                            e_open.update(cx, |this, cx| {
                                this.menu_open = open;
                                cx.notify();
                            });
                        })),
                        on_click: Rc::new(move |_, cx| {
                            e_main.update(cx, |this, cx| {
                                this.primary_clicks += 1;
                                cx.notify();
                            });
                        }),
                        menu_content: Rc::new(move |window, cx| {
                            let e0 = e_menu.clone();
                            let e1 = e_menu.clone();
                            div()
                                .flex()
                                .flex_col()
                                .child(render_split_menu_item(
                                    "test-split-opt-0",
                                    "Squash and merge",
                                    "Combine all commits",
                                    true,
                                    false,
                                    false,
                                    Rc::new(move |_, cx| {
                                        e0.update(cx, |this, cx| {
                                            this.selected_option = Some(0);
                                            this.menu_open = false;
                                            cx.notify();
                                        });
                                    }),
                                    window,
                                    cx,
                                ))
                                .child(render_split_menu_item(
                                    "test-split-opt-1",
                                    "Rebase and merge",
                                    "Add all commits",
                                    false,
                                    false,
                                    false,
                                    Rc::new(move |_, cx| {
                                        e1.update(cx, |this, cx| {
                                            this.selected_option = Some(1);
                                            this.menu_open = false;
                                            cx.notify();
                                        });
                                    }),
                                    window,
                                    cx,
                                ))
                                .into_any_element()
                        }),
                    },
                    window,
                    cx,
                ))
        }
    }

    let view_slot: Rc<RefCell<Option<Entity<SplitHost>>>> = Rc::new(RefCell::new(None));
    let view_slot_init = Rc::clone(&view_slot);
    let (handle, _) = open_test_window(cx, 640., 480., move |window, cx| {
        let view = cx.new(|cx| SplitHost {
            focus_handle: cx.focus_handle(),
            primary_clicks: 0,
            selected_option: None,
            menu_open: false,
        });
        *view_slot_init.borrow_mut() = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let view = view_slot.borrow().clone().expect("split host");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let fh = view.read(cx).focus_handle.clone();
        fh.focus(window, cx);
    })
    .expect("init");

    // Tab to "before-split", then Tab to "test-split-main".
    cx.simulate_keystrokes(handle, "tab tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("test-split-main").focused(),
            Some(true),
            "Tab must focus SplitButton main action"
        );
    })
    .expect("main focused");

    // Enter and Space activate primary action.
    press_key(cx, handle, "enter");
    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).primary_clicks, 2);
    })
    .expect("primary activated");

    // Tab to chevron toggle, Enter opens strategy popover.
    cx.simulate_keystrokes(handle, "tab");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).menu_open, "Enter on toggle must open popover");
        assert!(window.try_find("test-split-opt-0").is_some());
    })
    .expect("popover opened");

    // Down/Tab navigates to second option, Enter selects it and closes popover.
    cx.simulate_keystrokes(handle, "down down");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).selected_option, Some(1));
        assert!(!view.read(cx).menu_open);
    })
    .expect("option selected");

    // Re-open with Space, test Space on first option, then re-open and Escape dismisses.
    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).menu_open);
    })
    .expect("reopened");
    cx.simulate_keystrokes(handle, "down");
    press_key(cx, handle, "space");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).selected_option, Some(0));
        assert!(!view.read(cx).menu_open);
    })
    .expect("option selected via space");

    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).menu_open);
    })
    .expect("reopened for escape");
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!view.read(cx).menu_open);
        assert_eq!(
            window.find("test-split-toggle").focused(),
            Some(true),
            "Escape must restore focus to SplitButton toggle"
        );
    })
    .expect("escape restored");
}

#[gpui_kit::test]
fn popup_menu_keyboard_space_and_escape_restore(cx: &mut TestAppContext) {
    use gpui_kit::component::Root;
    use gpui_kit::component::button::Button;
    use gpui_kit::component::menu::ContextMenuExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct MenuHost {
        trigger_focus: gpui_kit::FocusHandle,
        activated: Vec<&'static str>,
    }

    impl Render for MenuHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity();
            div().size_full().child(
                Button::new("menu-trigger")
                    .label("Open Menu")
                    .track_focus(&self.trigger_focus)
                    .context_menu(move |menu, _, _| {
                        let e1 = entity.clone();
                        let e2 = entity.clone();
                        menu.item(context_menu_item(
                            "ctx-first",
                            "First action",
                            Some(IconName::Check),
                            true,
                            move |_, _, cx| {
                                e1.update(cx, |this, _| this.activated.push("first"));
                            },
                        ))
                        .item(context_menu_item(
                            "ctx-second",
                            "Second action",
                            None,
                            true,
                            move |_, _, cx| {
                                e2.update(cx, |this, _| this.activated.push("second"));
                            },
                        ))
                    }),
            )
        }
    }

    let view_slot: Rc<RefCell<Option<Entity<MenuHost>>>> = Rc::new(RefCell::new(None));
    let view_slot_init = Rc::clone(&view_slot);
    let (handle, _) = open_test_window(cx, 640., 480., move |window, cx| {
        let view = cx.new(|cx| MenuHost {
            trigger_focus: cx.focus_handle().tab_stop(true),
            activated: Vec::new(),
        });
        *view_slot_init.borrow_mut() = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let view = view_slot.borrow().clone().expect("menu host");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let fh = view.read(cx).trigger_focus.clone();
        fh.focus(window, cx);
        window.render_frame(cx);
        // Open context menu via right-click at trigger center (no mouse click on menu items).
        let center = window.find("menu-trigger").bounds().center();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: center,
                pressed_button: None,
                modifiers: Default::default(),
            }),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                button: MouseButton::Right,
                position: center,
                click_count: 1,
                modifiers: Default::default(),
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                button: MouseButton::Right,
                position: center,
                click_count: 1,
                modifiers: Default::default(),
            }),
            cx,
        );
    })
    .expect("dispatch right click");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        assert_eq!(
            window.find("popup-menu").focused(),
            Some(true),
            "PopupMenu must receive focus on open"
        );
    })
    .expect("menu opened");

    // Down twice -> second item, Space activates it.
    cx.simulate_keystrokes(handle, "down down space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).activated, vec!["second"]);
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(
            window.find("menu-trigger").focused(),
            Some(true),
            "Focus must restore to trigger after activation"
        );
    })
    .expect("space activated");

    // Re-open context menu and dismiss with Escape -> restores focus to trigger.
    cx.update_window(handle, |_, window, cx| {
        let center = window.find("menu-trigger").bounds().center();
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: center,
                pressed_button: None,
                modifiers: Default::default(),
            }),
            cx,
        );
        window.render_frame(cx);
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                button: MouseButton::Right,
                position: center,
                click_count: 1,
                modifiers: Default::default(),
                first_mouse: false,
            }),
            cx,
        );
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                button: MouseButton::Right,
                position: center,
                click_count: 1,
                modifiers: Default::default(),
            }),
            cx,
        );
    })
    .expect("reopen dispatch");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
    })
    .expect("reopened");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_none());
        assert_eq!(
            window.find("menu-trigger").focused(),
            Some(true),
            "Escape must restore focus to trigger"
        );
    })
    .expect("escape restored");
}

#[gpui_kit::test]
fn popover_keyboard_navigation_and_escape_restore(cx: &mut TestAppContext) {
    use gpui_kit::InteractiveElement as _;
    use gpui_kit::component::Root;
    use gpui_kit::component::button::Button;
    use gpui_kit::component::popover::Popover;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct PopoverHost {
        focus_handle: gpui_kit::FocusHandle,
        popover_focus: gpui_kit::FocusHandle,
        picked: Option<&'static str>,
    }

    impl Render for PopoverHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity();
            let pop_focus = self.popover_focus.clone();
            div().size_full().track_focus(&self.focus_handle).child(
                Popover::new("test-popover")
                    .track_focus(&self.popover_focus)
                    .trigger(Button::new("pop-trigger").label("Filter"))
                    .content(move |_, _, _| {
                        let e1 = entity.clone();
                        let e2 = entity.clone();
                        div()
                            .flex()
                            .flex_col()
                            .track_focus(&pop_focus)
                            .on_key_down(|ev, window, cx| match ev.keystroke.key.as_str() {
                                "down" => {
                                    window.focus_next(cx);
                                    cx.stop_propagation();
                                }
                                "up" => {
                                    window.focus_prev(cx);
                                    cx.stop_propagation();
                                }
                                _ => {}
                            })
                            .child(Button::new("pop-opt-a").label("Alpha").on_click(
                                move |_, _, cx| {
                                    e1.update(cx, |this, _| this.picked = Some("alpha"));
                                },
                            ))
                            .child(Button::new("pop-opt-b").label("Beta").on_click(
                                move |_, _, cx| {
                                    e2.update(cx, |this, _| this.picked = Some("beta"));
                                },
                            ))
                    }),
            )
        }
    }

    let view_slot: Rc<RefCell<Option<Entity<PopoverHost>>>> = Rc::new(RefCell::new(None));
    let view_slot_init = Rc::clone(&view_slot);
    let (handle, _) = open_test_window(cx, 640., 480., move |window, cx| {
        let view = cx.new(|cx| PopoverHost {
            focus_handle: cx.focus_handle(),
            popover_focus: cx.focus_handle(),
            picked: None,
        });
        *view_slot_init.borrow_mut() = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let view = view_slot.borrow().clone().expect("popover host");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let fh = view.read(cx).focus_handle.clone();
        fh.focus(window, cx);
    })
    .expect("init");

    // Tab to trigger, Enter opens popover, Tab/Down navigates to second option, Enter activates.
    cx.simulate_keystrokes(handle, "tab");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pop-opt-a").is_some());
    })
    .expect("popover opened");

    cx.simulate_keystrokes(handle, "down down");
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).picked, Some("beta"));
    })
    .expect("option activated");

    // Escape closes popover and restores focus to trigger.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pop-opt-a").is_none());
        assert_eq!(
            window.find("pop-trigger").focused(),
            Some(true),
            "Escape must restore focus to Popover trigger"
        );
    })
    .expect("escape restored");
}

#[gpui_kit::test]
fn dialog_traps_tab_activates_enter_and_restores_focus_on_escape(cx: &mut TestAppContext) {
    use gpui_kit::component::Root;
    use gpui_kit::component::WindowExt as _;
    use gpui_kit::component::button::Button;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct DialogHost {
        trigger_focus: gpui_kit::FocusHandle,
        confirmed: usize,
    }

    impl Render for DialogHost {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity();
            div()
                .size_full()
                .child(Button::new("outside-btn").label("Outside"))
                .child(
                    Button::new("open-dlg-btn")
                        .label("Open Dialog")
                        .track_focus(&self.trigger_focus)
                        .on_click(move |_, window, cx| {
                            let e_ok = entity.clone();
                            window.open_alert_dialog(cx, move |alert, _, _| {
                                let e_ok = e_ok.clone();
                                alert
                                    .title("Confirm action")
                                    .description("Proceed?")
                                    .confirm()
                                    .ok_text("Confirm")
                                    .on_ok(move |_, _, cx| {
                                        e_ok.update(cx, |this, _| this.confirmed += 1);
                                        true
                                    })
                            });
                        }),
                )
        }
    }

    let view_slot: Rc<RefCell<Option<Entity<DialogHost>>>> = Rc::new(RefCell::new(None));
    let view_slot_init = Rc::clone(&view_slot);
    let (handle, _) = open_test_window(cx, 640., 480., move |window, cx| {
        let view = cx.new(|cx| DialogHost {
            trigger_focus: cx.focus_handle().tab_stop(true),
            confirmed: 0,
        });
        *view_slot_init.borrow_mut() = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let view = view_slot.borrow().clone().expect("dialog host");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let fh = view.read(cx).trigger_focus.clone();
        fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("init");

    // Enter on open-dlg-btn opens dialog.
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
    })
    .expect("dialog opened");

    // Tab several times; focus must NEVER leave the dialog to outside-btn or open-dlg-btn.
    for _ in 0..5 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert_ne!(
                window.find("outside-btn").focused(),
                Some(true),
                "Tab must be trapped inside dialog"
            );
            assert_ne!(
                window.find("open-dlg-btn").focused(),
                Some(true),
                "Tab must not escape back to trigger while dialog is open"
            );
        })
        .expect("tab trapped");
    }

    // Escape cancels dialog and restores focus to open-dlg-btn.
    cx.simulate_keystrokes(handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(
            window.find("open-dlg-btn").focused(),
            Some(true),
            "Escape must restore focus to triggering button"
        );
    })
    .expect("escape restored");

    // Re-open with Space, press Enter to activate primary Confirm action.
    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.has_active_dialog(cx));
    })
    .expect("reopened");

    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        assert_eq!(view.read(cx).confirmed, 1);
        assert_eq!(window.find("open-dlg-btn").focused(), Some(true));
    })
    .expect("enter confirmed");
}

#[gpui_kit::test]
fn code_workbench_popovers_and_unsaved_dialog_keyboard_flow(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
        });
    });
    window.run_until_parked();

    // Make file dirty by typing into the focused editor, trigger request_close_tab -> Unsaved changes dialog.
    window.update(|win, cx| {
        win.render_frame(cx);
        let editor = wb.read(cx).active_editor_state().expect("editor").clone();
        editor.update(cx, |s, cx| s.focus(win, cx));
        win.render_frame(cx);
    });
    window.simulate_input("x");
    window.run_until_parked();
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.request_close_tab("main.rs", win, cx);
        });
        win.render_frame(cx);
        assert!(win.has_active_dialog(cx));
    });

    // Tab stays trapped inside the Unsaved changes dialog (never reaches code-editor-view).
    for _ in 0..4 {
        window.simulate_keystrokes("tab");
        window.update(|win, cx| {
            win.render_frame(cx);
            assert!(win.has_active_dialog(cx));
        });
    }

    // Escape cancels the Unsaved changes dialog and keeps the tab open.
    window.simulate_keystrokes("escape");
    window
        .executor()
        .advance_clock(std::time::Duration::from_millis(300));
    window.run_until_parked();
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(!win.has_active_dialog(cx));
        assert!(win.try_find("code-editor-view").is_some());
    });

    // Re-open Unsaved changes dialog and press Enter -> activates Save & Close.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.request_close_tab("main.rs", win, cx);
        });
        win.render_frame(cx);
        assert!(win.has_active_dialog(cx));
    });

    let enter = gpui_kit::Keystroke::parse("enter").expect("enter");
    window.update(|win, cx| {
        win.dispatch_event(
            gpui_kit::PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                keystroke: enter.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        win.dispatch_event(
            gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke: enter }),
            cx,
        );
    });
    window
        .executor()
        .advance_clock(std::time::Duration::from_millis(300));
    window.run_until_parked();
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(!win.has_active_dialog(cx));
        assert!(
            win.try_find("code-editor-view").is_none(),
            "Enter on Unsaved changes dialog must Save & Close"
        );
    });
}

#[gpui_kit::test]
fn terminals_view_keyboard_navigation_folding_and_scroll_into_view(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1000., 420., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let (proj_id, first_child_id, last_tab_id) = cx
        .update_window(handle, |_, window, cx| {
            let model = shell.read(cx).model().clone();
            let ids = model.update(cx, |m, cx| {
                m.projects = vec![oxide_core::ProjectSummary {
                    id: 10,
                    name: "alpha".into(),
                    path: temp.path().display().to_string(),
                    hidden: false,
                    missing: false,
                    last_used: None,
                }];
                m.open_terminal(Some(10), cx);
                m.open_terminal(Some(10), cx);
                for _ in 0..14 {
                    m.open_terminal(None, cx);
                }
                let first_child = m
                    .tabs
                    .iter()
                    .find(|t| t.project_id == Some(10))
                    .expect("first child")
                    .id;
                let last_tab = m.tabs.last().expect("last tab").id;
                m.select_terminal(first_child, cx);
                (10u32, first_child, last_tab)
            });
            window.render_frame(cx);
            let root_fh = shell.read(cx).focus_handle().clone();
            root_fh.focus(window, cx);
            window.render_frame(cx);
            ids
        })
        .expect("setup");

    let focus_terminals_key = if cfg!(target_os = "macos") {
        "cmd-shift-u"
    } else {
        "ctrl-shift-u"
    };
    press_key(cx, handle, focus_terminals_key);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-terminal", first_child_id)).focused(),
            Some(true),
            "focusing Terminals view must highlight the active Terminal row"
        );
    })
    .expect("terminals view focus");

    // Left on child Terminal jumps to parent Project group header.
    press_key(cx, handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-group", proj_id)).focused(),
            Some(true),
            "Left on child Terminal must jump to parent Project group"
        );
    })
    .expect("jump to parent group");

    // Left on unfolded group folds it; Right unfolds it; Right again steps into first child.
    press_key(cx, handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .model()
                .read(cx)
                .folded_projects
                .contains(&proj_id),
            "Left on unfolded group must fold it"
        );
        assert!(
            window
                .try_find(("sidebar-terminal", first_child_id))
                .is_none()
        );
    })
    .expect("fold group");

    press_key(cx, handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !shell
                .read(cx)
                .model()
                .read(cx)
                .folded_projects
                .contains(&proj_id),
            "Right on folded group must unfold it"
        );
        assert_eq!(
            window.find(("sidebar-group", proj_id)).focused(),
            Some(true)
        );
    })
    .expect("unfold group");

    press_key(cx, handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-terminal", first_child_id)).focused(),
            Some(true),
            "Right on unfolded group must step into first child Terminal"
        );
    })
    .expect("step into first child");

    // End jumps to the bottom row and scrolls it into view; Home jumps back to top.
    press_key(cx, handle, "end");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-terminal", last_tab_id)).focused(),
            Some(true),
            "End must focus the last visible Terminal row"
        );
        let list_bounds = window.find("sidebar-terminals-list").bounds();
        let row_bounds = window.find(("sidebar-terminal", last_tab_id)).bounds();
        assert!(
            row_bounds.bottom() <= list_bounds.bottom() + px(2.0),
            "End must scroll the last row into view: row={row_bounds:?}, list={list_bounds:?}"
        );
    })
    .expect("end and scroll into view");

    press_key(cx, handle, "home");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("sidebar-terminal", 1u32)).focused(),
            Some(true),
            "Home must focus the first visible row"
        );
    })
    .expect("home");

    // Down then Enter selects Terminal and focuses Terminal half.
    press_key(cx, handle, "down");
    press_key(cx, handle, "down");
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).model().read(cx).selected_tab_id,
            Some(first_child_id)
        );
        let tv = shell.read(cx).active_terminal_view(cx).expect("active tv");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Enter on Terminal row must focus its Terminal half"
        );
    })
    .expect("enter selects and focuses terminal");
}

#[gpui_kit::test]
fn terminals_view_f2_inline_rename_commit_cancel_and_blur(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let target_id = cx
        .update_window(handle, |_, window, cx| {
            let model = shell.read(cx).model().clone();
            let id = model.update(cx, |m, cx| {
                m.rename_terminal(1, "Original", cx);
                1u32
            });
            window.render_frame(cx);
            id
        })
        .expect("setup");

    let focus_terminals_key = if cfg!(target_os = "macos") {
        "cmd-shift-u"
    } else {
        "ctrl-shift-u"
    };
    press_key(cx, handle, focus_terminals_key);
    press_key(cx, handle, "f2");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_some());
    })
    .expect("rename input open");

    // Escape cancels and returns focus to the Terminal row without changing name.
    cx.simulate_keystrokes(handle, "Cancelled");
    press_key(cx, handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("terminal-rename-input").is_none());
        let name = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == target_id)
            .expect("tab")
            .name
            .clone();
        assert_eq!(name, "Original");
        assert_eq!(
            window.find(("sidebar-terminal", target_id)).focused(),
            Some(true),
            "Escape from inline rename must return focus to the Terminal row"
        );
    })
    .expect("escape cancels rename");

    // F2 -> type -> Enter commits new name.
    press_key(cx, handle, "f2");
    cx.simulate_keystrokes(handle, "alpha");
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("terminal-rename-input").is_none(),
            "blur must close rename input"
        );
        let name = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == target_id)
            .expect("tab")
            .name
            .clone();
        assert_eq!(name, "alpha");
        assert_eq!(
            window.find(("sidebar-terminal", target_id)).focused(),
            Some(true)
        );
    })
    .expect("enter commits rename");

    // F2 -> type -> Blur (F6 to next region) commits new name.
    press_key(cx, handle, "f2");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("render rename input");
    cx.simulate_keystrokes(handle, "beta");
    cx.simulate_keystrokes(handle, "f6");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("render after blur");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("terminal-rename-input").is_none(),
            "blur must close rename input"
        );
        let name = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .find(|t| t.id == target_id)
            .expect("tab")
            .name
            .clone();
        assert_eq!(name, "beta", "losing focus must commit typed rename");
    })
    .expect("blur commits rename");
}

#[gpui_kit::test]
fn terminals_view_delete_close_and_alt_arrow_reordering_with_session_restore(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.projects = vec![oxide_core::ProjectSummary {
                id: 10,
                name: "alpha".into(),
                path: temp.path().display().to_string(),
                hidden: false,
                missing: false,
                last_used: None,
            }];
            // Tabs: 1 (standalone), 2 (proj 10), 3 (proj 10)
            m.open_terminal(Some(10), cx);
            m.open_terminal(Some(10), cx);
            m.select_terminal(3, cx);
        });
        window.render_frame(cx);
    })
    .expect("setup");

    // Focus row 3 (second child of proj 10) and Alt+Up to move before 2.
    let focus_terminals_key = if cfg!(target_os = "macos") {
        "cmd-shift-u"
    } else {
        "ctrl-shift-u"
    };
    press_key(cx, handle, focus_terminals_key);
    press_key(cx, handle, "alt-up");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ids: Vec<u32> = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, vec![1, 3, 2]);
        assert_eq!(
            window.find(("sidebar-terminal", 3u32)).focused(),
            Some(true)
        );
    })
    .expect("alt-up reorders within group");

    // Left to parent group header (proj 10), then Alt+Up to move group before standalone tab 1.
    press_key(cx, handle, "left");
    press_key(cx, handle, "alt-up");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ids: Vec<u32> = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, vec![3, 2, 1]);
    })
    .expect("alt-up reorders top-level group");

    // Verify Session restore preserves the reordered sequence.
    let restored = cx.new(WorkspaceModel::new);
    cx.run_until_parked();
    restored.read_with(cx, |m, _| {
        let ids: Vec<u32> = m.tabs.iter().map(|t| t.id).collect();
        assert_eq!(ids, vec![3, 2, 1]);
    });

    // Step onto tab 3 and press Delete -> closes tab 3 and keeps focus on neighboring row 2.
    press_key(cx, handle, "right");
    press_key(cx, handle, "delete");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ids: Vec<u32> = shell
            .read(cx)
            .model()
            .read(cx)
            .tabs
            .iter()
            .map(|t| t.id)
            .collect();
        assert_eq!(ids, vec![2, 1]);
        assert_eq!(
            window.find(("sidebar-terminal", 2u32)).focused(),
            Some(true)
        );
    })
    .expect("delete closes focused terminal and preserves row focus");
}

#[gpui_kit::test]
fn terminals_view_shift_f10_context_menu_and_new_terminal_buttons_reachable(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.projects = vec![oxide_core::ProjectSummary {
                id: 10,
                name: "alpha".into(),
                path: temp.path().display().to_string(),
                hidden: false,
                missing: false,
                last_used: None,
            }];
            m.open_terminal(Some(10), cx);
            m.open_terminal(Some(10), cx);
            m.select_terminal(1, cx);
        });
        window.render_frame(cx);
    })
    .expect("setup");

    // Shift+F10 on Terminal row opens row context menu with keyboard focus inside.
    let focus_terminals_key = if cfg!(target_os = "macos") {
        "cmd-shift-u"
    } else {
        "ctrl-shift-u"
    };
    press_key(cx, handle, focus_terminals_key);
    press_key(cx, handle, "shift-f10");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("ctx-term-rename", 1u32)).is_some(),
            "Shift+F10 on Terminal row must open its context menu"
        );
        assert_eq!(
            window.find("popup-menu").focused(),
            Some(true),
            "context menu must take keyboard focus"
        );
    })
    .expect("terminal context menu open");

    press_key(cx, handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("ctx-term-rename", 1u32)).is_none());
        assert_eq!(
            window.find(("sidebar-terminal", 1u32)).focused(),
            Some(true),
            "Escape from context menu must restore focus to Terminal row"
        );
    })
    .expect("escape restores terminal row focus");

    // Down to Project group header, Shift+F10 opens group context menu.
    press_key(cx, handle, "down");
    press_key(cx, handle, "shift-f10");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("ctx-proj-new", 10u32)).is_some(),
            "Shift+F10 on Project group must open group context menu"
        );
    })
    .expect("project context menu open");

    press_key(cx, handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find(("sidebar-group", 10u32)).focused(), Some(true));
    })
    .expect("escape restores group focus");

    // Tab traversal from Project group header reaches group + button; Shift+Tab reaches top New terminal button.
    let mut reached_group_plus = false;
    for _ in 0..4 {
        press_key(cx, handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            if window.find(("group-new", 10u32)).focused() == Some(true) {
                reached_group_plus = true;
            }
        })
        .expect("tab check");
        if reached_group_plus {
            break;
        }
    }
    let mut reached_top = false;
    for _ in 0..4 {
        press_key(cx, handle, "shift-tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            if window.find("sidebar-new-terminal-btn").focused() == Some(true) {
                reached_top = true;
            }
        })
        .expect("shift-tab check");
        if reached_top {
            break;
        }
    }
    assert!(
        reached_top,
        "Top New terminal button must be keyboard-reachable"
    );
    assert!(
        reached_group_plus,
        "Project group + button must be keyboard-reachable"
    );
}

#[gpui_kit::test]
fn terminals_view_direct_jump_and_attention_jump_shortcuts(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.projects = vec![oxide_core::ProjectSummary {
                id: 10,
                name: "alpha".into(),
                path: temp.path().display().to_string(),
                hidden: false,
                missing: false,
                last_used: None,
            }];
            // Sidebar order: [1 (Done), 2 (Failed, proj 10), 3 (NeedsInput, proj 10), 4 (None)]
            m.open_terminal(Some(10), cx);
            m.open_terminal(Some(10), cx);
            m.open_terminal(None, cx);
            m.tabs[0].status = Some(TerminalStatus::Done);
            m.tabs[1].status = Some(TerminalStatus::Failed);
            m.tabs[2].status = Some(TerminalStatus::NeedsInput);
            m.folded_projects.insert(10);
            m.select_terminal(4, cx);
        });
        window.render_frame(cx);
        let root_fh = shell.read(cx).focus_handle().clone();
        root_fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("setup");

    // Mod+2 selects 2nd Terminal in sidebar order (id 2) and unfolds group 10.
    let mod2 = if cfg!(target_os = "macos") {
        "cmd-2"
    } else {
        "ctrl-2"
    };
    press_key(cx, handle, mod2);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let m = shell.read(cx).model().read(cx);
        assert_eq!(m.selected_tab_id, Some(2));
        assert!(!m.folded_projects.contains(&10));
    })
    .expect("direct jump Mod+2");

    // Re-fold group 10 and jump to attention: selects NeedsInput (id 3) and unfolds group 10.
    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.select_terminal(4, cx);
            m.folded_projects.insert(10);
            cx.notify();
        });
        window.render_frame(cx);
    })
    .expect("refold");

    let attention_key = if cfg!(target_os = "macos") {
        "cmd-shift-a"
    } else {
        "ctrl-shift-a"
    };
    press_key(cx, handle, attention_key);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let m = shell.read(cx).model().read(cx);
        assert_eq!(m.selected_tab_id, Some(3));
        assert!(!m.folded_projects.contains(&10));
    })
    .expect("attention jump selects NeedsInput and unfolds");
}

#[gpui_kit::test]
#[allow(
    clippy::disallowed_methods,
    reason = "test fixture initializes a temporary git repository"
)]
fn terminal_branch_popover_keyboard_flow_and_escape_restore(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let run_git = |args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run_git(&["init", "-b", "main"]);
    std::fs::write(repo_dir.join("README.md"), "hello\n").expect("write readme");
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "init"]);
    run_git(&["branch", "alpha"]);
    run_git(&["branch", "zeta"]);

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let summary = core
        .start_block_terminal(Some(project.id))
        .expect("start block terminal");
    wait_until(cx, "core terminal_branches ready", |_| {
        core.terminal_branches(summary.id).is_ok()
    });
    cx.update_window(handle, |_, window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        tv.update(cx, |tv, cx| {
            tv.attach_shell_branch_for_test(
                summary.id,
                oxide_core::TerminalBranch {
                    name: Some("main".to_string()),
                    commit: None,
                    default_branch: Some("main".to_string()),
                    upstream: None,
                    upstream_gone: false,
                    ahead: 0,
                    behind: 0,
                    behind_default: 0,
                    dirty: false,
                    added: 0,
                    removed: 0,
                    operation: None,
                },
                cx,
            );
        });
        window.render_frame(cx);
    })
    .expect("attach shell branch");

    wait_until(cx, "terminal branch chip ready", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find("terminal-branch-chip").is_some()
        })
        .unwrap_or(false)
    });

    cx.update_window(handle, |_, window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "terminal must start focused"
        );
    })
    .expect("initial terminal focus");

    let branch_shortcut = if cfg!(target_os = "macos") {
        "cmd-alt-b"
    } else {
        "ctrl-alt-b"
    };
    cx.simulate_keystrokes(handle, branch_shortcut);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).is_branch_popover_open(),
            "shortcut {branch_shortcut} must open branch popover"
        );
    })
    .expect("branch popover opened");

    wait_until(cx, "branch popover opens with choices", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(("branch-choice", 0usize)).is_some()
        })
        .unwrap_or(false)
    });

    cx.update_window(handle, |_, window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            !tv.read(cx).has_input_focus(window, cx),
            "opening branch popover must move focus out of terminal"
        );
    })
    .expect("popover took focus");

    // Navigate with Down/End/Home and dismiss with Escape -> restores terminal focus.
    cx.simulate_keystrokes(handle, "down end home escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find(("branch-choice", 0usize)).is_none(),
            "Escape must close branch popover"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from branch popover must restore focus to terminal"
        );
    })
    .expect("escape restored terminal focus");

    // Re-open with shortcut, navigate to "alpha" (or "zeta") with End and press Enter to checkout.
    cx.simulate_keystrokes(handle, branch_shortcut);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).is_branch_popover_open(),
            "shortcut {branch_shortcut} must open branch popover"
        );
    })
    .expect("branch popover opened");
    wait_until(cx, "branch popover reopens", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(("branch-choice", 0usize)).is_some()
        })
        .unwrap_or(false)
    });

    cx.simulate_keystrokes(handle, "end enter");
    wait_until(cx, "branch switched to zeta and popover closed", |cx| {
        let head = run_git(&["rev-parse", "--abbrev-ref", "HEAD"]);
        let closed = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.try_find(("branch-choice", 0usize)).is_none()
            })
            .unwrap_or(false);
        head == "zeta" && closed
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "executing branch switch must restore focus to terminal"
        );
    })
    .expect("branch switch restored focus");
}

#[gpui_kit::test]
#[allow(
    clippy::disallowed_methods,
    reason = "test fixture initializes a temporary git repository"
)]
fn terminal_branch_popover_filter_input_keyboard_flow(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let run_git = |args: &[&str]| -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo_dir)
            .env("GIT_AUTHOR_NAME", "T")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "T")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    run_git(&["init", "-b", "main"]);
    std::fs::write(repo_dir.join("README.md"), "hello\n").expect("write readme");
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "init"]);
    for i in 1..=9 {
        run_git(&["branch", &format!("topic-{i:02}")]);
    }

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let summary = core
        .start_block_terminal(Some(project.id))
        .expect("start block terminal");
    wait_until(cx, "core terminal_branches ready", |_| {
        core.terminal_branches(summary.id).is_ok()
    });
    cx.update_window(handle, |_, window, cx| {
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        tv.update(cx, |tv, cx| {
            tv.attach_shell_branch_for_test(
                summary.id,
                oxide_core::TerminalBranch {
                    name: Some("main".to_string()),
                    commit: None,
                    default_branch: Some("main".to_string()),
                    upstream: None,
                    upstream_gone: false,
                    ahead: 0,
                    behind: 0,
                    behind_default: 0,
                    dirty: false,
                    added: 0,
                    removed: 0,
                    operation: None,
                },
                cx,
            );
        });
        window.render_frame(cx);
    })
    .expect("attach shell branch");

    let branch_shortcut = if cfg!(target_os = "macos") {
        "cmd-alt-b"
    } else {
        "ctrl-alt-b"
    };
    cx.simulate_keystrokes(handle, branch_shortcut);
    wait_until(cx, "branch popover opens with >8 branches", |cx| {
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.try_find(("branch-choice", 0usize)).is_some()
        })
        .unwrap_or(false)
    });

    // Filter input is focused: typing filters choices, Enter checks out topic-07.
    cx.simulate_input(handle, "topic-07");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "enter");

    wait_until(
        cx,
        "filtered branch switched to topic-07 and closed",
        |cx| {
            let head = run_git(&["rev-parse", "--abbrev-ref", "HEAD"]);
            let closed = cx
                .update_window(handle, |_, window, cx| {
                    window.render_frame(cx);
                    window.try_find(("branch-choice", 0usize)).is_none()
                })
                .unwrap_or(false);
            head == "topic-07" && closed
        },
    );

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "filtered branch switch must restore focus to terminal"
        );
    })
    .expect("focus restored");
}

#[gpui_kit::test]
fn terminal_history_modal_restores_focus_in_workspace_shell(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("initial focus");

    let history_key = if cfg!(target_os = "macos") {
        "cmd-r"
    } else {
        "ctrl-r"
    };
    cx.simulate_keystrokes(handle, history_key);
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            !tv.read(cx).has_input_focus(window, cx),
            "Ctrl+R modal must take focus from terminal"
        );
    })
    .expect("modal took focus");

    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("active terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from Ctrl+R modal must restore terminal focus"
        );
    })
    .expect("modal escape restored focus");
}
#[gpui_kit::test]
fn files_view_tree_traversal_and_scroll_into_view(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(repo_dir.join("alpha")).expect("create alpha dir");
    std::fs::write(repo_dir.join("alpha/a.rs"), "pub fn a() {}\n").expect("write a.rs");
    std::fs::write(repo_dir.join("alpha/b.rs"), "pub fn b() {}\n").expect("write b.rs");
    std::fs::create_dir_all(repo_dir.join("beta")).expect("create beta dir");
    for i in 0..25 {
        std::fs::write(repo_dir.join(format!("f{i:02}.txt")), "x\n").expect("write file");
    }

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 600., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let term = core
        .start_block_terminal(Some(project.id))
        .expect("start terminal");

    cx.update_window(handle, |_, _, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_at_folder(term.cwd.clone(), cx);
            let tab_id = m.selected_tab().expect("tab").id;
            m.set_terminal_shell_id(tab_id, term.id, cx);
        });
    })
    .expect("open terminal");
    cx.run_until_parked();

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    // Focus Files view via keyboard only.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
        assert!(
            window.try_find("file-row-alpha").is_some(),
            "alpha row must be rendered before pressing down"
        );
    })
    .expect("focus files view");

    // Down selects first visible entry (`alpha`).
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha")
        );
    })
    .expect("select alpha");

    // Right expands `alpha`; Right again moves to its first child `alpha/a.rs`.
    cx.simulate_keystrokes(handle, "right");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("file-row-alpha/a.rs").is_some());
    })
    .expect("expand alpha");

    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha/a.rs")
        );
    })
    .expect("enter first child");

    // Down moves to `alpha/b.rs`; Left jumps to parent `alpha`; Left again collapses `alpha`.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha/b.rs")
        );
    })
    .expect("move to alpha/b.rs");

    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha")
        );
    })
    .expect("jump to parent alpha");

    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("file-row-alpha/a.rs").is_none(),
            "Left on expanded folder must collapse it"
        );
    })
    .expect("collapse alpha");

    // End jumps to last visible row and scrolls it into view; Home jumps back to first.
    cx.simulate_keystrokes(handle, "end");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("f24.txt")
        );
        assert!(
            window.try_find("file-row-f24.txt").is_some(),
            "End must scroll last item into view"
        );
    })
    .expect("end key");

    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha")
        );
        assert!(
            window.try_find("file-row-alpha").is_some(),
            "Home must scroll first item into view"
        );
    })
    .expect("home key");

    // PageDown and PageUp move by a page.
    cx.simulate_keystrokes(handle, "pagedown");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let sel = shell
            .read(cx)
            .files_view()
            .read(cx)
            .selected_path()
            .expect("selected");
        assert_ne!(sel, "alpha", "PageDown must advance selection");
    })
    .expect("pagedown");

    cx.simulate_keystrokes(handle, "pageup");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("alpha")
        );
    })
    .expect("pageup");
}

#[gpui_kit::test]
fn files_view_preview_open_type_ahead_and_escape(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("alpha.rs"), "pub fn alpha() {}\n").expect("write alpha.rs");
    std::fs::write(repo_dir.join("notes.md"), "# Notes\n").expect("write notes.md");
    std::fs::write(repo_dir.join("readme.md"), "# Readme\n").expect("write readme.md");
    std::fs::write(repo_dir.join("zeta.rs"), "pub fn zeta() {}\n").expect("write zeta.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1400., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let term = core
        .start_block_terminal(Some(project.id))
        .expect("start terminal");
    let place = core.terminal_place(term.id).expect("terminal place");
    cx.update_window(handle, |_, _, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            let tab_id = m.selected_tab().expect("tab").id;
            m.set_terminal_shell_id(tab_id, term.id, cx);
            m.update_terminal_place(tab_id, place, cx);
        });
    })
    .expect("open terminal");
    cx.run_until_parked();

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    // Focus Files view via keyboard only.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("focus files view");

    // Type-ahead "rea" jumps to `readme.md`.
    cx.simulate_keystrokes(handle, "r e a");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("readme.md")
        );
    })
    .expect("type-ahead readme.md");

    // Space previews `readme.md` (unpinned) while keeping keyboard focus in Files view.
    cx.simulate_keystrokes(handle, "space");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert_eq!(cv.read(cx).active_path(), Some("readme.md"));
        assert!(
            !cv.read(cx).active_tab_is_pinned(),
            "Space must open file unpinned"
        );
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "Space must keep keyboard focus in Files view"
        );
    })
    .expect("space preview");

    // Down moves to `zeta.rs`; Enter opens it pinned and transfers focus to Code half.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("zeta.rs")
        );
    })
    .expect("select zeta.rs");

    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert_eq!(cv.read(cx).active_path(), Some("zeta.rs"));
        assert!(
            cv.read(cx).active_tab_is_pinned(),
            "Enter must open file pinned"
        );
        assert!(
            cv.read(cx).has_focus(window, cx),
            "Enter must transfer keyboard focus to Code half"
        );
    })
    .expect("enter open pinned");

    // Focus Files view again, then Escape returns focus directly to active Terminal.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("refocus files view");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from Files view must return focus to active Terminal"
        );
    })
    .expect("escape to terminal");
}

#[gpui_kit::test]
fn files_view_keyboard_actions_and_context_menu(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(repo_dir.join("src")).expect("create src dir");
    std::fs::write(repo_dir.join("src/lib.rs"), "pub fn lib() {}\n").expect("write lib.rs");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1400., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let term = core
        .start_block_terminal(Some(project.id))
        .expect("start terminal");
    let place = core.terminal_place(term.id).expect("terminal place");
    cx.update_window(handle, |_, _, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            let tab_id = m.selected_tab().expect("tab").id;
            m.set_terminal_shell_id(tab_id, term.id, cx);
            m.update_terminal_place(tab_id, place, cx);
        });
    })
    .expect("open terminal");
    cx.run_until_parked();

    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };
    let mod_shift = format!("{mod_key}-shift");

    // Focus Files view and select `main.rs` (second row, after `src`).
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.simulate_keystrokes(handle, "down down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).files_view().read(cx).selected_path(),
            Some("main.rs")
        );
    })
    .expect("select main.rs");

    // Shift+F10 opens the context menu for `main.rs` with keyboard focus.
    cx.simulate_keystrokes(handle, "shift-f10");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("ctx-file-copy-main.rs").is_some(),
            "Shift+F10 must open context menu for selected row"
        );
        assert!(
            window.try_find("ctx-file-reveal-main.rs").is_some(),
            "Context menu must include Reveal action"
        );
    })
    .expect("shift-f10 opens context menu");

    // Escape closes the context menu and restores focus to Files view.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("ctx-file-copy-main.rs").is_none());
        assert_eq!(window.find("files-view").focused(), Some(true));
    })
    .expect("escape closes context menu");

    // Mod+C copies full path of `main.rs` to clipboard.
    cx.simulate_keystrokes(handle, &format!("{mod_key}-c"));
    cx.update_window(handle, |_, _, cx| {
        let clip = cx.read_from_clipboard().expect("clipboard");
        let text = clip.text().expect("clipboard text");
        assert!(
            text.ends_with("main.rs") && text.contains("repo"),
            "Mod+C must copy full path, got: {text}"
        );
    })
    .expect("copy path");

    // Mod+Shift+C copies relative path of `main.rs` to clipboard.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-c"));
    cx.update_window(handle, |_, _, cx| {
        let clip = cx.read_from_clipboard().expect("clipboard");
        assert_eq!(clip.text().as_deref(), Some("main.rs"));
    })
    .expect("copy relative path");

    // Shift+F10 -> navigate to "New File…" -> type name -> Escape cancels back to tree.
    cx.simulate_keystrokes(handle, "shift-f10");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("ctx-file-new-file-main.rs").is_some());
    })
    .expect("menu open");
    cx.simulate_keystrokes(handle, "down down enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("files-new-file-input").is_some(),
            "Selecting New File from Shift+F10 menu must open inline input"
        );
    })
    .expect("new file input open");

    cx.simulate_input(handle, "cancelled.txt");
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("files-new-file-input").is_none());
        assert!(!repo_dir.join("cancelled.txt").exists());
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "Escape from inline new-file input must return focus to Files view"
        );
    })
    .expect("escape cancels new file");

    // Alt+N creates a new file on Enter and opens it in Code workspace.
    cx.simulate_keystrokes(handle, "alt-n");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("files-new-file-input").is_some());
    })
    .expect("alt-n opens new file input");

    cx.simulate_input(handle, "created.txt");
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(repo_dir.join("created.txt").exists());
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert_eq!(cv.read(cx).active_path(), Some("created.txt"));
    })
    .expect("enter creates file");

    // Refocus Files view, Alt+Shift+N creates a new folder on Enter and returns focus to tree.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-e"));
    cx.simulate_keystrokes(handle, "alt-shift-n");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("files-new-file-input").is_some());
    })
    .expect("alt-shift-n opens new folder input");

    cx.simulate_input(handle, "newdir");
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(repo_dir.join("newdir").is_dir());
        assert_eq!(
            window.find("files-view").focused(),
            Some(true),
            "Creating a folder must return focus to Files view"
        );
    })
    .expect("enter creates folder");
}
#[gpui_kit::test]
fn code_workspace_file_tab_navigation_pinning_closing_and_context_menu(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("tab-nav-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("a.rs"), "fn a() {}\n").expect("write a.rs");
    std::fs::write(repo_dir.join("b.rs"), "fn b() {}\n").expect("write b.rs");
    std::fs::write(repo_dir.join("c.rs"), "fn c() {}\n").expect("write c.rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("a.rs".to_string(), true, win, cx);
            view.open_file("b.rs".to_string(), false, win, cx);
            view.open_file("c.rs".to_string(), true, win, cx);
        });
        win.render_frame(cx);
        wb.update(cx, |view, cx| {
            view.focus(win, cx);
        });
        win.render_frame(cx);
        assert_eq!(wb.read(cx).active_path(), Some("c.rs"));
        assert_eq!(wb.read(cx).open_tab_count(), 3);
    });
    window.run_until_parked();
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.focus(win, cx);
        });
        win.render_frame(cx);
    });

    // Ctrl+Tab cycles forward (wraps c.rs -> a.rs).
    window.simulate_keystrokes("ctrl-tab");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert_eq!(wb.read(cx).active_path(), Some("a.rs"));
    });

    // Ctrl+Shift+Tab cycles backward (wraps a.rs -> c.rs).
    window.simulate_keystrokes("ctrl-shift-tab");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert_eq!(wb.read(cx).active_path(), Some("c.rs"));
    });

    // Mod+2 jumps to tab 2 (b.rs, which is unpinned).
    window.simulate_keystrokes("secondary-2");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert_eq!(wb.read(cx).active_path(), Some("b.rs"));
        assert!(!wb.read(cx).active_tab_is_pinned());
    });

    // Mod+Alt+P pins the unpinned tab.
    window.simulate_keystrokes("alt-secondary-p");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(wb.read(cx).active_tab_is_pinned());
    });

    // Mod+W closes the active tab (b.rs).
    window.simulate_keystrokes("secondary-w");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert_eq!(wb.read(cx).open_tab_count(), 2);
        assert_ne!(wb.read(cx).active_path(), Some("b.rs"));
    });

    // Focus CodeWorkbenchView container and Tab into the file tab strip, then test Right/Left and Shift+F10.
    window.update(|win, cx| {
        let wb_fh = wb.read(cx).focus_handle().clone();
        wb_fh.focus(win, cx);
        win.render_frame(cx);
    });
    window.simulate_keystrokes("tab");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert_eq!(win.find(("code-tab", 0usize)).focused(), Some(true));
    });
    window.simulate_keystrokes("right");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert_eq!(win.find(("code-tab", 1usize)).focused(), Some(true));
    });
    window.simulate_keystrokes("left");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert_eq!(win.find(("code-tab", 0usize)).focused(), Some(true));
    });
    window.simulate_keystrokes("shift-f10");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(
            win.try_find(("ctx-tab-close", 0usize)).is_some(),
            "Shift+F10 on focused file tab must open tab context menu"
        );
    });
    window.simulate_keystrokes("escape");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(win.try_find(("ctx-tab-close", 0usize)).is_none());
    });
}

#[gpui_kit::test]
fn global_quick_open_respects_terminal_priority_and_restores_focus(cx: &mut TestAppContext) {
    use gpui_kit::component::WindowExt as _;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("qo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("alpha.rs"), "fn alpha() {}\n").expect("write alpha.rs");
    std::fs::write(repo_dir.join("zeta.rs"), "fn zeta() {}\n").expect("write zeta.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1500., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
        });
        window.render_frame(cx);
    })
    .expect("init shell");
    cx.run_until_parked();

    // Terminal priority on Linux/Windows: Ctrl+P inside focused Terminal must NOT open Quick Open.
    if !cfg!(target_os = "macos") {
        cx.update_window(handle, |_, window, cx| {
            let tv = shell
                .read(cx)
                .active_terminal_view(cx)
                .expect("terminal view");
            tv.update(cx, |v, cx| v.focus_for_input(window, cx));
            window.render_frame(cx);
            assert!(tv.read(cx).has_input_focus(window, cx));
        })
        .expect("focus terminal");
        cx.simulate_keystrokes(handle, "secondary-p");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                !window.has_active_dialog(cx),
                "Terminal priority: Ctrl+P must not open Quick Open while Terminal has focus"
            );
        })
        .expect("check terminal priority");
    }

    // Move focus to Files view (outside Code half) and press Mod+P -> Quick Open opens.
    cx.simulate_keystrokes(handle, "shift-secondary-e");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("focus files");

    cx.simulate_keystrokes(handle, "secondary-p");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.has_active_dialog(cx),
            "Mod+P from Files view must open Quick Open"
        );
    })
    .expect("quick open opened");

    // Escape closes Quick Open and restores prior focus (Files view, not Terminal).
    cx.simulate_keystrokes(handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            !tv.read(cx).has_input_focus(window, cx),
            "Escape from Quick Open must restore focus to Files view, not Terminal"
        );
    })
    .expect("escape restored files focus");

    // Open Quick Open again, filter for zeta.rs, press Enter -> opens zeta.rs in Code half.
    cx.simulate_keystrokes(handle, "secondary-p");
    cx.run_until_parked();
    cx.simulate_input(handle, "zeta");
    cx.run_until_parked();
    press_key(cx, handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!window.has_active_dialog(cx));
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert_eq!(cv.read(cx).active_path(), Some("zeta.rs"));
    })
    .expect("quick open opened zeta.rs");
}

#[gpui_kit::test]
fn code_preview_split_focus_switch_and_preview_scrolling(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("split-scroll-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    let mut md = String::from("# Long Document\n\n");
    for i in 1..=120 {
        md.push_str(&format!(
            "Paragraph line {i} with enough text to overflow the viewport.\n\n"
        ));
    }
    std::fs::write(repo_dir.join("README.md"), &md).expect("write README.md");
    let mut csv = String::from("id,name,value\n");
    for i in 1..=120 {
        csv.push_str(&format!("{i},row_{i},{}\n", i * 10));
    }
    std::fs::write(repo_dir.join("data.csv"), &csv).expect("write data.csv");

    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);

    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.set_maximized_code(true, cx);
            view.open_file("README.md".to_string(), true, win, cx);
            view.set_active_view_mode(FileViewMode::Split, win, cx);
            let editor = view.active_editor_state().expect("editor").clone();
            editor.update(cx, |s, cx| s.focus(win, cx));
        });
        win.render_frame(cx);
        assert_eq!(wb.read(cx).active_view_mode(), Some(FileViewMode::Split));
        assert!(!wb.read(cx).split_preview_has_focus(win));
    });
    window.run_until_parked();

    // Mod+Alt+\ switches focus from Code editor to Preview pane.
    window.simulate_keystrokes("alt-secondary-\\");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(
            wb.read(cx).split_preview_has_focus(win),
            "Mod+Alt+\\ must move focus to Preview pane in Split mode"
        );
    });

    // Down / PageDown scroll the Markdown preview.
    let initial_y = window.update(|_, cx| wb.read(cx).active_markdown_scroll_y().unwrap_or(0.0));
    window.simulate_keystrokes("down");
    window
        .executor()
        .advance_clock(std::time::Duration::from_millis(200));
    window.run_until_parked();
    window.update(|win, cx| {
        win.simulate_next_frame(cx);
        win.render_frame(cx);
        let after_down = wb.read(cx).active_markdown_scroll_y().unwrap_or(0.0);
        assert!(
            after_down < initial_y,
            "Down arrow must scroll Markdown preview (before={initial_y}, after={after_down})"
        );
    });

    // Mod+Alt+\ switches focus back to Code editor.
    window.simulate_keystrokes("alt-secondary-\\");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(!wb.read(cx).split_preview_has_focus(win));
        let editor_focused = wb
            .read(cx)
            .active_editor_state()
            .expect("editor")
            .read(cx)
            .focus_handle(cx)
            .is_focused(win);
        assert!(
            editor_focused,
            "Mod+Alt+\\ must return focus to Code editor"
        );
    });

    // CSV preview supports keyboard Down/PageDown scrolling.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("data.csv".to_string(), true, win, cx);
            view.set_active_view_mode(FileViewMode::Preview, win, cx);
            view.focus(win, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();
    let csv_initial_y =
        window.update(|_, cx| wb.read(cx).active_delimited_scroll_y().unwrap_or(0.0));
    window.simulate_keystrokes("pagedown");
    window
        .executor()
        .advance_clock(std::time::Duration::from_millis(300));
    window.run_until_parked();
    window.update(|win, cx| {
        win.simulate_next_frame(cx);
        win.render_frame(cx);
        let csv_after = wb.read(cx).active_delimited_scroll_y().unwrap_or(0.0);
        assert!(
            csv_after < csv_initial_y,
            "PageDown must scroll CSV preview (before={csv_initial_y}, after={csv_after})"
        );
    });
}

#[gpui_kit::test]
fn raster_preview_and_lightbox_keyboard_zoom_pan_and_escape_restore(cx: &mut TestAppContext) {
    use gpui_kit::component::Root;
    use gpui_kit::component::button::Button;

    // Part A: Raster preview zoom & arrow-key panning.
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("raster-kb-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(
        repo_dir.join("sample.png"),
        synthetic_raster_bytes(image::ImageFormat::Png),
    )
    .expect("write sample.png");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("sample.png".to_string(), true, win, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();
    window.update(|win, cx| {
        win.render_frame(cx);
        let insp = wb.read(cx).active_image_inspection().expect("inspection");
        let insp_fh = insp.read(cx).focus_handle().clone();
        insp_fh.focus(win, cx);
        win.render_frame(cx);
    });

    // Zoom in with '+', then pan with ArrowRight / ArrowDown.
    window.simulate_keystrokes("=");
    window.simulate_keystrokes("=");
    window.simulate_keystrokes("=");
    window.update(|win, cx| {
        win.render_frame(cx);
        let insp = wb.read(cx).active_image_inspection().expect("inspection");
        let pan_before = insp.read(cx).pan();
        assert_eq!(pan_before, point(px(0.0), px(0.0)));
    });
    window.simulate_keystrokes("right");
    window.simulate_keystrokes("down");
    window.update(|win, cx| {
        win.render_frame(cx);
        let insp = wb.read(cx).active_image_inspection().expect("inspection");
        let pan_after = insp.read(cx).pan();
        assert!(f32::from(pan_after.x) < 0.0, "ArrowRight must pan x");
        assert!(f32::from(pan_after.y) < 0.0, "ArrowDown must pan y");
    });
    window.simulate_keystrokes("0");
    window.update(|win, cx| {
        win.render_frame(cx);
        let insp = wb.read(cx).active_image_inspection().expect("inspection");
        assert_eq!(insp.read(cx).pan(), point(px(0.0), px(0.0)));
    });

    // Part B: Lightbox Escape dismissal restores focus to triggering button.
    let bytes = synthetic_raster_bytes(image::ImageFormat::Png);
    let image = Arc::new(gpui_kit::Image::from_bytes(
        gpui_kit::ImageFormat::Png,
        bytes,
    ));

    struct LightboxHost {
        trigger_focus: gpui_kit::FocusHandle,
        image: Arc<gpui_kit::Image>,
    }

    impl Render for LightboxHost {
        fn render(&mut self, _: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let img = self.image.clone();
            div().size_full().child(
                Button::new("open-lightbox-btn")
                    .label("Inspect")
                    .track_focus(&self.trigger_focus)
                    .on_click(move |_, window, cx| {
                        oxide_app_lib::shared::images::open_local_image_lightbox(
                            img.clone(),
                            Some((4, 4)),
                            "Sample".to_string(),
                            "sample.png".to_string(),
                            window,
                            cx,
                        );
                    }),
            )
        }
    }

    let host_slot: Rc<RefCell<Option<Entity<LightboxHost>>>> = Rc::new(RefCell::new(None));
    let host_slot_init = Rc::clone(&host_slot);
    let (lb_handle, _) = open_test_window(cx, 800., 600., move |window, cx| {
        let host = cx.new(|cx| LightboxHost {
            trigger_focus: cx.focus_handle().tab_stop(true),
            image: image.clone(),
        });
        *host_slot_init.borrow_mut() = Some(host.clone());
        cx.new(|cx| Root::new(host, window, cx))
    });
    let host = host_slot.borrow().clone().expect("host");

    cx.update_window(lb_handle, |_, window, cx| {
        window.render_frame(cx);
        host.read(cx).trigger_focus.clone().focus(window, cx);
        window.render_frame(cx);
    })
    .expect("focus trigger");
    press_key(cx, lb_handle, "enter");
    cx.update_window(lb_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("github-image-lightbox").is_some());
    })
    .expect("lightbox opened");

    cx.simulate_keystrokes(lb_handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(lb_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("github-image-lightbox").is_none());
        assert_eq!(
            window.find("open-lightbox-btn").focused(),
            Some(true),
            "Escape from image lightbox must restore focus to triggering control"
        );
    })
    .expect("lightbox escape restored focus");
}

#[gpui_kit::test]
fn status_bar_popovers_and_install_banner_keyboard_flow(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let repo_dir = temp.path().join("popover-kb-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, false)
        .expect("restricted mode");

    let (wb, mut window) =
        open_code_workbench_window(&core, UiStorage::in_memory(), project.id, &repo_dir, cx);
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, win, cx);
            view.focus(win, cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();

    // Mod+Alt+L opens Language mode / LSP popover; Escape closes it and restores editor focus.
    window.simulate_keystrokes("alt-secondary-l");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(wb.read(cx).is_language_popover_open());
    });
    window.simulate_keystrokes("escape");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(!wb.read(cx).is_language_popover_open());
        let editor_focused = wb
            .read(cx)
            .active_editor_state()
            .expect("editor")
            .read(cx)
            .focus_handle(cx)
            .is_focused(win);
        assert!(
            editor_focused,
            "Escape from language popover must restore editor focus"
        );
    });

    // Re-open Language popover, Down into list, Enter selects a language and restores editor focus.
    window.simulate_keystrokes("alt-secondary-l");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(wb.read(cx).is_language_popover_open());
    });
    window.simulate_keystrokes("down");
    window.update(|win, cx| {
        win.render_frame(cx);
    });
    let enter = gpui_kit::Keystroke::parse("enter").expect("enter");
    window.update(|win, cx| {
        win.dispatch_event(
            gpui_kit::PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                keystroke: enter.clone(),
                is_held: false,
                prefer_character_input: false,
            }),
            cx,
        );
        win.dispatch_event(
            gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent { keystroke: enter }),
            cx,
        );
    });
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(!wb.read(cx).is_language_popover_open());
        let editor_focused = wb
            .read(cx)
            .active_editor_state()
            .expect("editor")
            .read(cx)
            .focus_handle(cx)
            .is_focused(win);
        assert!(
            editor_focused,
            "Enter on language item must restore editor focus"
        );
    });

    // Mod+Alt+E opens Indentation popover; Escape closes it and restores editor focus.
    window.simulate_keystrokes("alt-secondary-e");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(wb.read(cx).is_indentation_popover_open());
    });
    window.simulate_keystrokes("escape");
    window.update(|win, cx| {
        win.render_frame(cx);
        assert!(!wb.read(cx).is_indentation_popover_open());
        let editor_focused = wb
            .read(cx)
            .active_editor_state()
            .expect("editor")
            .read(cx)
            .focus_handle(cx)
            .is_focused(win);
        assert!(
            editor_focused,
            "Escape from indentation popover must restore editor focus"
        );
    });

    // Language-support install banner: trust project, Tab from Install to Dismiss, Enter dismisses without stranding focus.
    window.update(|win, cx| {
        wb.update(cx, |view, cx| {
            view.trust_project(cx);
        });
        win.render_frame(cx);
    });
    window.run_until_parked();
    let has_banner = window.update(|win, cx| {
        win.render_frame(cx);
        win.try_find("lsp-install-notice-btn").is_some()
    });
    if has_banner {
        for _ in 0..20 {
            let focused = window.update(|win, cx| {
                win.render_frame(cx);
                win.find("lsp-install-notice-btn").focused() == Some(true)
            });
            if focused {
                break;
            }
            window.simulate_keystrokes("shift-tab");
        }
        window.update(|win, cx| {
            win.render_frame(cx);
            assert_eq!(win.find("lsp-install-notice-btn").focused(), Some(true));
        });
        window.simulate_keystrokes("tab");
        window.update(|win, cx| {
            win.render_frame(cx);
            assert_eq!(win.find("lsp-dismiss-notice-btn").focused(), Some(true));
        });
        let enter_dismiss = gpui_kit::Keystroke::parse("enter").expect("enter");
        window.update(|win, cx| {
            win.dispatch_event(
                gpui_kit::PlatformInput::KeyDown(gpui_kit::KeyDownEvent {
                    keystroke: enter_dismiss.clone(),
                    is_held: false,
                    prefer_character_input: false,
                }),
                cx,
            );
            win.dispatch_event(
                gpui_kit::PlatformInput::KeyUp(gpui_kit::KeyUpEvent {
                    keystroke: enter_dismiss,
                }),
                cx,
            );
        });
        window.update(|win, cx| {
            win.render_frame(cx);
            assert!(win.try_find("lsp-dismiss-notice-btn").is_none());
            let editor_focused = wb
                .read(cx)
                .active_editor_state()
                .expect("editor")
                .read(cx)
                .focus_handle(cx)
                .is_focused(win);
            assert!(
                editor_focused,
                "Dismissing language-support install banner must restore focus to editor"
            );
        });
    }
}

fn setup_issues_keyboard_window(
    cx: &mut TestAppContext,
    with_templates: bool,
) -> (
    tempfile::TempDir,
    gpui_kit::AnyWindowHandle,
    Entity<WorkspaceShell>,
    std::path::PathBuf,
) {
    use std::path::Path;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let gh_fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
    for launcher in ["gh", "gh.cmd"] {
        std::fs::copy(gh_fixtures.join(launcher), bin_dir.join(launcher))
            .expect("copy fake gh launcher");
    }

    let state_file = temp.path().join("gh_state.json");
    let log_file = temp.path().join("gh_calls.log");

    let mut initial_issues = Vec::new();
    for i in 1..=20u32 {
        let body = if i == 1 {
            (1..=35)
                .map(|p| {
                    format!("Paragraph {p}: detailed issue description line for scroll testing.")
                })
                .collect::<Vec<_>>()
                .join("\n\n")
        } else {
            format!("Body for issue #{i}.")
        };
        initial_issues.push(serde_json::json!({
            "number": i,
            "title": if i == 1 { "Alpha first issue".to_string() } else { format!("Issue item #{i}") },
            "body": body,
            "state": "OPEN",
            "stateReason": "",
            "author": {"login": if i % 2 == 0 { "me" } else { "alice" }},
            "url": format!("https://github.com/fake/repo/issues/{i}"),
            "createdAt": "2026-01-01T00:00:00Z",
            "comments": if i == 1 {
                serde_json::json!([{
                    "id": "IC_1",
                    "author": {"login": "bob"},
                    "body": "Initial comment on issue 1",
                    "createdAt": "2026-01-02T00:00:00Z",
                    "reactionGroups": []
                }])
            } else {
                serde_json::json!([])
            },
            "assignees": if i == 2 {
                serde_json::json!([{"login": "me"}])
            } else {
                serde_json::json!([{"login": "alice"}])
            },
            "labels": [{"name": "bug", "color": "d73a4a"}],
        }));
    }
    initial_issues.push(serde_json::json!({
        "number": 21,
        "title": "Closed historical issue",
        "body": "Already fixed.",
        "state": "CLOSED",
        "stateReason": "COMPLETED",
        "author": {"login": "alice"},
        "url": "https://github.com/fake/repo/issues/21",
        "createdAt": "2025-12-01T00:00:00Z",
        "comments": [],
        "assignees": [],
        "labels": [],
    }));

    std::fs::write(
        &state_file,
        serde_json::to_string_pretty(&serde_json::json!({
            "issues": initial_issues,
            "next_number": 22,
            "with_templates": with_templates,
        }))
        .expect("serialize state"),
    )
    .expect("write state");

    let fake_gh_py = format!(
        r#"#!/usr/bin/env python3
import base64
import json
import os
import sys

STATE_FILE = {state_path:?}
LOG_FILE = {log_path:?}
args = sys.argv[1:]

with open(LOG_FILE, "a") as lf:
    lf.write(" ".join(args) + "\n")

with open(STATE_FILE, "r") as sf:
    state = json.load(sf)

def save_state():
    with open(STATE_FILE, "w") as sf:
        json.dump(state, sf)

if args[:2] == ["auth", "status"]:
    print("Logged in to github.com account me (keyring)")
    sys.exit(0)
if args[:2] == ["repo", "view"]:
    print(json.dumps({{
        "mergeCommitAllowed": True,
        "squashMergeAllowed": True,
        "rebaseMergeAllowed": True,
        "deleteBranchOnMerge": False,
        "defaultBranchRef": {{"name": "main"}},
    }}))
    sys.exit(0)
if args[:2] == ["api", "user"]:
    print("me")
    sys.exit(0)
if args[:2] == ["api", "graphql"]:
    # Return empty or candidate/reaction ok
    print(json.dumps({{"data": {{"repository": {{
        "assignableUsers": {{"nodes": [{{"login": "me"}}, {{"login": "alice"}}, {{"login": "bob"}}]}},
        "labels": {{"nodes": [{{"name": "bug", "color": "d73a4a"}}, {{"name": "ux", "color": "0e8a16"}}]}},
        "issue": None
    }}}}}}))
    sys.exit(0)
if len(args) >= 2 and args[0] == "api" and ".github/ISSUE_TEMPLATE" in args[1]:
    if not state.get("with_templates"):
        sys.stderr.write("gh: Not Found (HTTP 404)\n")
        sys.exit(1)
    if args[1].endswith(".github/ISSUE_TEMPLATE"):
        print("bug_report.yml")
        sys.exit(0)
    if args[1].endswith("bug_report.yml"):
        tpl = "name: Bug report\ndescription: File a bug\ntitle: \"[Bug]: \"\nbody:\n  - type: input\n    id: repro\n    attributes:\n      label: Reproduction\n    validations:\n      required: false\n"
        print(tpl)
        sys.exit(0)
if args[:2] == ["label", "list"]:
    print(json.dumps([{{"name": "bug", "color": "d73a4a"}}, {{"name": "ux", "color": "0e8a16"}}]))
    sys.exit(0)
if args[:2] == ["issue", "list"]:
    wanted_state = "open"
    assignee = None
    search = ""
    i = 2
    while i < len(args):
        if args[i] == "--state" and i + 1 < len(args):
            wanted_state = args[i + 1].lower()
            i += 2
        elif args[i] == "--author" and i + 1 < len(args):
            assignee = args[i + 1]
            i += 2
        elif args[i] == "--search" and i + 1 < len(args):
            search = args[i + 1].lower()
            i += 2
        else:
            i += 1
    out = []
    for item in state["issues"]:
        if wanted_state != "all" and item["state"].lower() != wanted_state:
            continue
        if assignee == "@me" and not any(a["login"] == "me" for a in item.get("assignees", [])):
            continue
        if search and search not in item["title"].lower() and search not in item["body"].lower():
            continue
        out.append(item)
    print(json.dumps(out))
    sys.exit(0)
if args[:2] == ["issue", "view"]:
    num = int(args[2])
    for item in state["issues"]:
        if item["number"] == num:
            print(json.dumps(item))
            sys.exit(0)
    sys.exit(1)
if args[:2] == ["issue", "create"]:
    title = ""
    body = ""
    i = 2
    while i < len(args):
        if args[i] == "--title" and i + 1 < len(args):
            title = args[i + 1]
            i += 2
        elif args[i] == "--body" and i + 1 < len(args):
            body = args[i + 1]
            i += 2
        else:
            i += 1
    num = state["next_number"]
    state["next_number"] += 1
    url = f"https://github.com/fake/repo/issues/{{num}}"
    state["issues"].insert(0, {{
        "number": num,
        "title": title,
        "body": body,
        "state": "OPEN",
        "stateReason": "",
        "author": {{"login": "me"}},
        "url": url,
        "createdAt": "2026-01-03T00:00:00Z",
        "comments": [],
        "assignees": [],
        "labels": [],
    }})
    save_state()
    print(url)
    sys.exit(0)
if args[:2] == ["issue", "comment"]:
    num = int(args[2])
    body = ""
    i = 3
    while i < len(args):
        if args[i] == "--body" and i + 1 < len(args):
            body = args[i + 1]
            i += 2
        else:
            i += 1
    for item in state["issues"]:
        if item["number"] == num:
            item["comments"].append({{
                "id": f"IC_{{len(item['comments']) + 1}}",
                "author": {{"login": "me"}},
                "body": body,
                "createdAt": "2026-01-03T00:00:00Z",
                "reactionGroups": [],
            }})
    save_state()
    sys.exit(0)
if args[:2] == ["issue", "close"]:
    num = int(args[2])
    for item in state["issues"]:
        if item["number"] == num:
            item["state"] = "CLOSED"
            item["stateReason"] = "COMPLETED"
    save_state()
    sys.exit(0)
if args[:2] == ["issue", "reopen"]:
    num = int(args[2])
    for item in state["issues"]:
        if item["number"] == num:
            item["state"] = "OPEN"
            item["stateReason"] = ""
    save_state()
    sys.exit(0)
sys.exit(0)
"#,
        state_path = state_file.to_string_lossy(),
        log_path = log_file.to_string_lossy(),
    );
    std::fs::write(bin_dir.join("gh.py"), fake_gh_py).expect("write fake gh.py");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    core.set_gh_search_path(Some(vec![bin_dir]));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    core.set_project_trusted(project.id, true)
        .expect("trust project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 640., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.open_terminal(Some(project.id), cx);
        });
        window.render_frame(cx);
        let fh = shell.read(cx).focus_handle().clone();
        fh.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("setup project terminal");

    // Wait for initial prefetch / list load
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
    })
    .unwrap();

    (temp, handle, shell, log_file)
}

#[gpui_kit::test]
fn issues_surface_focus_on_open_and_list_keyboard_navigation(cx: &mut TestAppContext) {
    let (_temp, handle, shell, _log_file) = setup_issues_keyboard_window(cx, false);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    // 1. Mod+Shift+I (OpenIssues) opens right dock and focuses IssuesSurface.
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-u"));
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-i"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_tools());
        assert!(win.try_find("issues-surface").is_some());
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool(),
            RightTool::Issues
        );
        assert_eq!(win.find("issues-surface").focused(), Some(true));
        assert!(win.try_find("issue-row-1").is_some());
    })
    .unwrap();

    // 2. `/` focuses search input; typing filters; first Escape clears query; second Escape returns focus to list.
    cx.simulate_keystrokes(handle, "/");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert!(
            issues_view.read(cx).is_search_focused(win, cx),
            "`/` must focus issues search input"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "a l p h a");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(450));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert_eq!(issues_view.read(cx).search_query(cx), "alpha");
        assert!(win.try_find("issue-row-1").is_some());
        assert!(win.try_find("issue-row-2").is_none());
    })
    .unwrap();

    // First Escape clears search query while keeping search input focused.
    cx.simulate_keystrokes(handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(100));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert_eq!(issues_view.read(cx).search_query(cx), "");
        assert!(
            issues_view.read(cx).is_search_focused(win, cx),
            "first Escape should clear query and stay in search input"
        );
    })
    .unwrap();

    // Second Escape returns focus to the list.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert!(
            !issues_view.read(cx).is_search_focused(win, cx),
            "second Escape must return focus from search to list"
        );
        assert_eq!(win.find("issues-surface").focused(), Some(true));
    })
    .unwrap();

    // 3. Mod+F focuses search input, and Down from search moves focus into the first row.
    cx.simulate_keystrokes(handle, &format!("{mod_key}-f"));
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert!(
            issues_view.read(cx).is_search_focused(win, cx),
            "Mod+F must focus issues search input"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let issues_view = shell.read(cx).issues_view().clone();
        assert!(!issues_view.read(cx).is_search_focused(win, cx));
        assert_eq!(
            issues_view.read(cx).highlighted_issue_number(),
            Some(1),
            "Down from search must highlight first issue"
        );
    })
    .unwrap();

    // 4. Down / j / k / Up / End / Home / PageDown / PageUp move selection & scroll into view.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(2)
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "j");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(3)
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "k");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(2)
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "up");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(1)
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "end");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(20)
        );
        assert!(
            win.try_find("issue-row-20").is_some(),
            "End must scroll issue #20 into view"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "pageup");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let num = shell
            .read(cx)
            .issues_view()
            .read(cx)
            .highlighted_issue_number()
            .expect("highlighted issue");
        assert!(num < 20, "PageUp must move selection up from 20, got {num}");
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number(),
            Some(1)
        );
        assert!(win.try_find("issue-row-1").is_some());
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "pagedown");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let num = shell
            .read(cx)
            .issues_view()
            .read(cx)
            .highlighted_issue_number()
            .expect("highlighted issue");
        assert!(
            num > 1,
            "PageDown must move selection down from 1, got {num}"
        );
    })
    .unwrap();

    // 5. Enter opens the highlighted issue detail.
    let expected_num = cx
        .update_window(handle, |_, _, cx| {
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .highlighted_issue_number()
                .expect("highlighted issue")
        })
        .unwrap();
    cx.simulate_keystrokes(handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell.read(cx).issues_view().read(cx).active_detail_number(),
            Some(expected_num),
            "Enter must open the highlighted issue detail"
        );
        assert!(win.try_find("issue-detail-loaded").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn issues_surface_filter_popover_and_new_issue_button_keyboard(cx: &mut TestAppContext) {
    let (_temp, handle, shell, _log_file) = setup_issues_keyboard_window(cx, false);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-u"));
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-i"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    // Tab from search input reaches issues-filter-trigger.
    cx.simulate_keystrokes(handle, "/");
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            win.find("issues-filter-trigger").focused(),
            Some(true),
            "Tab from search must focus filter trigger"
        );
    })
    .unwrap();

    // Enter opens filter popover; Down navigates to Closed; Enter selects Closed.
    cx.simulate_keystrokes(handle, "space");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            win.try_find("issues-filter-open-btn").is_some(),
            "Enter on filter trigger must open filter popover"
        );
    })
    .unwrap();

    // Down -> Open, Down -> Closed, Enter -> Closed filter active.
    cx.simulate_keystrokes(handle, "down down");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            win.find("issues-filter-closed-btn").focused(),
            Some(true),
            "second Down must focus Closed button (open={:?}, mine={:?})",
            win.find("issues-filter-open-btn").focused(),
            win.find("issues-filter-mine").focused()
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "space");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            shell.read(cx).issues_view().read(cx).is_closed_filter(),
            "Enter on Closed button must enable closed_filter"
        );
        assert!(
            win.try_find("issue-row-21").is_some(),
            "Closed filter must load closed issue #21"
        );
        assert!(win.try_find("issue-row-1").is_none());
    })
    .unwrap();

    // Escape closes filter popover if still open and returns focus to trigger.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(win.try_find("issues-filter-open-btn").is_none());
        assert_eq!(
            win.find("issues-filter-trigger").focused(),
            Some(true),
            "Escape from filter popover must restore focus to trigger"
        );
    })
    .unwrap();

    // Tab from filter trigger reaches New issue button; Enter opens Create mode.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            win.find("issues-new-btn-inner").focused(),
            Some(true),
            "Tab from filter trigger must focus New issue button"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            shell.read(cx).issues_view().read(cx).is_create_mode(),
            "Enter on New issue button must enter Create mode"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn issues_surface_detail_keyboard_scroll_actions_and_comment_composer(cx: &mut TestAppContext) {
    let (_temp, handle, shell, log_file) = setup_issues_keyboard_window(cx, false);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-u"));
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-i"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    // Highlight issue #1 and open it with Enter.
    cx.simulate_keystrokes(handle, "down enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell.read(cx).issues_view().read(cx).active_detail_number(),
            Some(1)
        );
        assert_eq!(
            win.find("issues-surface").focused(),
            Some(true),
            "opening detail must keep focus on issues-surface"
        );
    })
    .unwrap();

    // 1. Keyboard scrolling of the long description: Down, PageDown, Home.
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        win.click("issue-tab-description", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let description_y = cx
        .update_window(handle, |_, win, cx| {
            win.render_frame(cx);
            assert_eq!(
                win.find("issues-surface").focused(),
                Some(true),
                "clicking a tab must keep focus on issues-surface"
            );
            win.find("issue-detail-description").bounds().top()
        })
        .unwrap();

    cx.simulate_keystrokes(handle, "down pagedown");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let top_after = win
            .try_find("issue-detail-description")
            .map(|el| el.bounds().top());
        assert!(
            top_after.is_none_or(|y| y < description_y),
            "Down/PageDown must scroll detail down (initial={description_y:?}, after={top_after:?})"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            win.find("issue-detail-description").bounds().top(),
            description_y,
            "Home must scroll detail back to top"
        );
    })
    .unwrap();

    // 2. Pressing `c` opens the Conversation tab and focuses the composer; Mod+Enter submits.
    cx.simulate_keystrokes(handle, "c");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .is_comment_focused(win, cx),
            "`c` must focus comment composer"
        );
        assert!(
            win.try_find("issue-comment-submit").is_some(),
            "`c` must bring the comment composer into view"
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "H i");
    cx.simulate_keystrokes(handle, &format!("{mod_key}-enter"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    let log = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        log.contains("issue comment 1 --body Hi"),
        "Mod+Enter must submit comment via gh, log was:\n{log}"
    );

    // End brings the composer back after scrolling away.
    cx.simulate_keystrokes(handle, "escape home end");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(win.try_find("issue-comment-submit").is_some());
    })
    .unwrap();

    // 3. Escape from comment composer returns focus to detail surface.
    cx.simulate_keystrokes(handle, "c");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .is_comment_focused(win, cx)
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            !shell
                .read(cx)
                .issues_view()
                .read(cx)
                .is_comment_focused(win, cx)
        );
        assert_eq!(
            win.find("issues-surface").focused(),
            Some(true),
            "Escape from comment composer must restore detail focus"
        );
    })
    .unwrap();

    // 4. Tab from comment composer reaches Submit and Close split button, and Enter closes the issue.
    cx.simulate_keystrokes(handle, "c");
    let mut reached_close = false;
    for _ in 0..8 {
        cx.simulate_keystrokes(handle, "tab");
        let focused = cx
            .update_window(handle, |_, win, cx| {
                win.render_frame(cx);
                win.find("issue-close-split-main").focused() == Some(true)
            })
            .unwrap();
        if focused {
            reached_close = true;
            break;
        }
    }
    assert!(
        reached_close,
        "Tab from comment composer must reach Close split button"
    );
    cx.simulate_keystrokes(handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            win.try_find("issue-reopen-btn").is_some(),
            "Enter on Close split button must close issue and show Reopen button"
        );
    })
    .unwrap();

    // Reopen issue via keyboard so issue #1 stays open in list.
    cx.simulate_keystrokes(handle, "c");
    let mut reached_reopen = false;
    for _ in 0..8 {
        cx.simulate_keystrokes(handle, "tab");
        let focused = cx
            .update_window(handle, |_, win, cx| {
                win.render_frame(cx);
                win.find("issue-reopen-btn").focused() == Some(true)
            })
            .unwrap();
        if focused {
            reached_reopen = true;
            break;
        }
    }
    assert!(reached_reopen, "Tab from composer must reach Reopen button");
    cx.simulate_keystrokes(handle, "enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(win.try_find("issue-close-split-main").is_some());
    })
    .unwrap();

    // 5. Escape from detail returns to list with issue #1 highlighted and focused.
    cx.simulate_keystrokes(handle, "escape");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let iv = shell.read(cx).issues_view().read(cx);
        assert_eq!(iv.active_detail_number(), None);
        assert_eq!(
            iv.highlighted_issue_number(),
            Some(1),
            "Escape from detail must preserve highlight on #1"
        );
        assert_eq!(
            win.find("issues-surface").focused(),
            Some(true),
            "Escape from detail must restore focus to list"
        );
    })
    .unwrap();

    // 6. Open #2 and return with Alt+Left -> preserves highlight on #2.
    cx.simulate_keystrokes(handle, "down enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell.read(cx).issues_view().read(cx).active_detail_number(),
            Some(2)
        );
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "alt-left");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let iv = shell.read(cx).issues_view().read(cx);
        assert_eq!(iv.active_detail_number(), None);
        assert_eq!(
            iv.highlighted_issue_number(),
            Some(2),
            "Alt+Left from detail must preserve highlight on #2"
        );
        assert_eq!(win.find("issues-surface").focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn issues_surface_create_mode_without_templates_focus_tab_submit_and_escape(
    cx: &mut TestAppContext,
) {
    let (_temp, handle, shell, log_file) = setup_issues_keyboard_window(cx, false);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-u"));
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-i"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    // Open Create mode via keyboard: `/` -> `tab` -> `tab` -> `enter`.
    cx.simulate_keystrokes(handle, "/ tab tab enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let iv = shell.read(cx).issues_view().read(cx);
        assert!(iv.is_create_mode());
        assert!(
            iv.is_create_title_focused(win, cx),
            "Create mode without templates must auto-focus title input"
        );
    })
    .unwrap();

    // Escape cancels back to list with focus restored.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(!shell.read(cx).issues_view().read(cx).is_create_mode());
        assert_eq!(
            win.find("issues-surface").focused(),
            Some(true),
            "Escape from Create mode must restore focus to list"
        );
    })
    .unwrap();

    // Re-open Create mode, type title, Tab to Create issue button, then Mod+Enter to submit.
    cx.simulate_keystrokes(handle, "/ tab tab enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();

    cx.simulate_keystrokes(handle, "K e y b o a r d");
    let mut reached_submit = false;
    for _ in 0..24 {
        cx.simulate_keystrokes(handle, "tab");
        let focused = cx
            .update_window(handle, |_, win, cx| {
                win.render_frame(cx);
                win.find("issue-create-submit").focused() == Some(true)
            })
            .unwrap();
        if focused {
            reached_submit = true;
            break;
        }
    }
    assert!(
        reached_submit,
        "Tab in Create mode must reach issue-create-submit"
    );

    cx.simulate_keystrokes(handle, &format!("{mod_key}-enter"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(250));
    cx.run_until_parked();
    let log = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        log.contains("issue create --title Keyboard"),
        "Mod+Enter in Create mode must submit issue, log was:\n{log}"
    );
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(
            shell.read(cx).issues_view().read(cx).active_detail_number(),
            Some(22),
            "Mod+Enter submit must open the newly created issue detail"
        );
        assert_eq!(win.find("issues-surface").focused(), Some(true));
    })
    .unwrap();
}

#[gpui_kit::test]
fn issues_surface_create_mode_with_templates_picker_and_form_keyboard(cx: &mut TestAppContext) {
    let (_temp, handle, shell, _log_file) = setup_issues_keyboard_window(cx, true);
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-u"));
    cx.simulate_keystrokes(handle, &format!("{mod_key}-shift-i"));
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(150));
    cx.run_until_parked();

    // Open Create mode via keyboard.
    cx.simulate_keystrokes(handle, "/ tab tab enter");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        let iv = shell.read(cx).issues_view().read(cx);
        assert!(iv.is_create_mode());
        assert!(win.try_find("issue-tpl-0").is_some());
        assert_eq!(
            win.find("issue-tpl-0").focused(),
            Some(true),
            "Create mode with templates must auto-focus first template"
        );
    })
    .unwrap();

    // Down moves to Blank issue, Up moves back to first template, Enter selects it & focuses title.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert_eq!(win.find("issue-tpl-blank").focused(), Some(true));
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "up enter");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .is_create_title_focused(win, cx),
            "Selecting a template with Enter must focus title input"
        );
    })
    .unwrap();

    // Escape cancels back to list with focus restored.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, win, cx| {
        win.render_frame(cx);
        assert!(!shell.read(cx).issues_view().read(cx).is_create_mode());
        assert_eq!(win.find("issues-surface").focused(), Some(true));
    })
    .unwrap();
}

fn setup_pr_keyboard_harness(
    cx: &mut TestAppContext,
) -> (
    tempfile::TempDir,
    gpui_kit::AnyWindowHandle,
    Entity<WorkspaceShell>,
    std::path::PathBuf,
) {
    use std::path::Path;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("demo-repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let bin_dir = temp.path().join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create bin dir");
    let gh_fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../oxide-core/fixtures/gh");
    for launcher in ["gh", "gh.cmd"] {
        std::fs::copy(gh_fixtures.join(launcher), bin_dir.join(launcher))
            .expect("copy fake gh launcher");
    }

    let log_file = temp.path().join("gh_calls.log");
    let fake_gh_py = r#"#!/usr/bin/env python3
import json
import os
import sys

here = os.path.dirname(os.path.abspath(__file__))
log_path = os.path.join(os.path.dirname(here), "gh_calls.log")
args = sys.argv[1:]
with open(log_path, "a", encoding="utf-8") as f:
    f.write(" ".join(args) + "\n")

long_body = "\n\n".join(
    f"Paragraph {i}: detailed pull request description line for keyboard scroll testing."
    for i in range(1, 40)
)

prs = [
    {
        "number": 100 + i,
        "title": f"PR #{100 + i}: Feature {i}" if i != 3 else "PR #103: Alpha target",
        "body": long_body if i == 1 else f"Body for PR #{100 + i}",
        "url": f"https://github.com/fake/repo/pull/{100 + i}",
        "state": "OPEN",
        "isDraft": False,
        "baseRefName": "main",
        "headRefName": f"feat/branch-{i}",
        "headRefOid": f"{100 + i}abcdef",
        "author": {"login": "alice" if i % 2 == 1 else "bob"},
        "createdAt": "2026-01-01T00:00:00Z",
        "additions": 10 + i,
        "deletions": 2,
        "changedFiles": 1,
        "mergeStateStatus": "CLEAN",
        "reviewDecision": None,
        "statusCheckRollup": [
            {"name": "ci/build", "status": "COMPLETED", "conclusion": "SUCCESS", "detailsUrl": "https://example.com/1"}
        ],
        "reviews": [],
        "reviewRequests": [],
        "assignees": [],
        "labels": [],
        "comments": [
            {
                "id": f"c-{100 + i}",
                "author": {"login": "bob"},
                "body": f"Initial comment on PR #{100 + i}",
                "createdAt": "2026-01-01T01:00:00Z",
            }
        ],
    }
    for i in range(1, 11)
]

if args[:2] == ["auth", "status"]:
    print("Logged in to github.com account alice (keyring)")
    sys.exit(0)
if args[:2] == ["repo", "view"]:
    print(json.dumps({
        "mergeCommitAllowed": True,
        "squashMergeAllowed": True,
        "rebaseMergeAllowed": True,
        "deleteBranchOnMerge": False,
        "defaultBranchRef": {"name": "main"},
        "viewerPermission": "ADMIN",
        "assignableUsers": [{"login": "alice"}, {"login": "bob"}],
        "labels": [{"name": "bug", "color": "d73a4a", "description": ""}],
    }))
    sys.exit(0)
if args[:2] == ["api", "user"]:
    print("alice")
    sys.exit(0)
if args[:2] == ["api", "graphql"]:
    jq = args[args.index("--jq") + 1] if "--jq" in args else ""
    if "pullRequest" in jq and "timelineItems" in " ".join(args):
        print(json.dumps({
            "id": "PR_node_101",
            "url": "https://github.com/fake/repo/pull/101",
            "bodyHTML": "",
            "reactionGroups": [],
            "participants": {"nodes": []},
            "timelineItems": {"pageInfo": {"hasNextPage": False, "endCursor": None}, "nodes": []},
        }))
    elif "viewerDefaultMergeMethod" in jq:
        print("MERGE")
    else:
        print("")
    sys.exit(0)
if args[:2] == ["pr", "list"]:
    out = prs
    if "--author" in args:
        idx = args.index("--author")
        if idx + 1 < len(args):
            author = args[idx + 1]
            if author in ("@me", "alice"):
                out = [p for p in out if p["author"]["login"] == "alice"]
    if "--search" in args:
        idx = args.index("--search")
        if idx + 1 < len(args):
            q = args[idx + 1].lower()
            out = [p for p in out if q in p["title"].lower()]
    print(json.dumps(out))
    sys.exit(0)
if args[:2] == ["pr", "view"]:
    num = int(args[2])
    for item in prs:
        if item["number"] == num:
            print(json.dumps(item))
            sys.exit(0)
    sys.exit(1)
if args[:2] == ["pr", "comment"]:
    print("https://github.com/fake/repo/pull/101#issuecomment-1")
    sys.exit(0)
if args[:2] == ["pr", "create"]:
    print("https://github.com/fake/repo/pull/999")
    sys.exit(0)
if args[:2] == ["pr", "merge"]:
    sys.exit(0)
sys.exit(0)
"#;
    std::fs::write(bin_dir.join("gh.py"), fake_gh_py).expect("write fake gh.py");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    core.set_gh_search_path(Some(vec![bin_dir]));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 640., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.load_projects(cx);
            m.open_terminal(Some(project.id), cx);
        });
        window.render_frame(cx);
    })
    .unwrap();

    cx.run_until_parked();
    (temp, handle, shell, log_file)
}

#[gpui_kit::test]
fn pr_surface_keyboard_open_search_and_list_navigation(cx: &mut TestAppContext) {
    let (_temp, handle, shell, _log_file) = setup_pr_keyboard_harness(cx);

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    // 1. Mod+Shift+G opens the right dock, selects PullRequests, and focuses prs-surface.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-g"));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_tools());
        assert_eq!(
            shell.read(cx).model().read(cx).active_tool(),
            RightTool::PullRequests
        );
        assert_eq!(window.find("prs-surface").focused(), Some(true));
        assert!(window.try_find("pr-row-101").is_some());
    })
    .unwrap();

    // 2. '/' focuses search input, typing filters, Escape clears search and returns focus to prs-surface.
    cx.simulate_keystrokes(handle, "/");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("prs-search").focused(),
            Some(true),
            "'/' must move focus into search input"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "Alpha");
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-row-103").is_some());
        assert!(window.try_find("pr-row-101").is_none());
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-row-101").is_some(),
            "First Escape must clear search (list_focused={}, search_focused={:?}, has_103={})",
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            window.find("prs-search").focused(),
            window.try_find("pr-row-103").is_some(),
        );
        assert_eq!(
            window.find("prs-search").focused(),
            Some(true),
            "First Escape with non-empty query must keep focus in prs-search"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Second Escape with empty search must return focus to prs-surface"
        );
    })
    .unwrap();

    // 3. Mod+F focuses search, Down moves from search into the list (highlighting PR #101).
    cx.simulate_keystrokes(handle, &format!("{mod_key}-f"));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("prs-search").focused(), Some(true));
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Down from search must focus the PR list"
        );
    })
    .unwrap();

    // 4. Down / j / k / Up / End / Home / PageDown / PageUp move selection, Enter opens highlighted PR.
    cx.simulate_keystrokes(handle, "j");
    cx.simulate_keystrokes(handle, "down");
    cx.simulate_keystrokes(handle, "k");
    // Now at index 1 -> PR #102. Enter opens PR #102 detail.
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-detail-loaded").is_some(),
            "Enter must open highlighted PR #102 detail"
        );
    })
    .unwrap();

    // Return to list via Escape, verify End/Home/PageDown/PageUp work.
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "end");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-row-110").is_some(),
            "End must scroll PR #110 into view"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-detail-loaded").is_some());
    })
    .unwrap();

    // Return to list (PR #110 preserved), Home returns to #101, PageDown/PageUp move by page.
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-row-101").is_some());
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "pagedown");
    cx.simulate_keystrokes(handle, "pageup");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-row-101").is_some());
    })
    .unwrap();

    // 5. Tab reaches Mine filter toggle and New pull request button.
    // From prs-surface, Tab visits prs-search, then prs-filter-mine, then prs-new-btn-inner.
    for _ in 0..5 {
        let mine_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("prs-filter-mine").focused() == Some(true)
            })
            .unwrap();
        if mine_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("prs-filter-mine").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-row-102").is_none(),
            "Mine filter must hide bob's PR #102"
        );
        assert!(window.try_find("pr-row-101").is_some());
    })
    .unwrap();
    press_key(cx, handle, "space");

    // Tab to New pull request button and press Enter to open Create mode.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("prs-new-btn-inner").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-create-back").is_some(),
            "Enter on New pull request button must open Create mode"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn pr_surface_keyboard_detail_tabs_scrolling_and_actions(cx: &mut TestAppContext) {
    let (_temp, handle, shell, _log_file) = setup_pr_keyboard_harness(cx);

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };

    // Open PR surface and open PR #101 detail via Enter.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-g"));
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-detail-loaded").is_some());
        assert!(window.try_find("pr-overview-people").is_some());
    })
    .unwrap();

    // 1. Switch tabs via '2' (Description), '3' (Conversation), '1' (Overview).
    cx.simulate_keystrokes(handle, "2");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-desc-body").is_some(),
            "'2' must switch to Description tab"
        );
        assert!(window.try_find("pr-overview-people").is_none());
    })
    .unwrap();

    // Keyboard scrolling in Description tab: Down / PageDown / End / Home / Up.
    let top_y = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.find("pr-desc-body").bounds().top()
        })
        .unwrap();
    cx.simulate_keystrokes(handle, "pagedown");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let scrolled_y = window
            .try_find("pr-desc-body")
            .map(|el| el.bounds().top());
        assert!(
            scrolled_y.is_none_or(|y| y < top_y),
            "PageDown must scroll Description tab body down (top={top_y:?}, scrolled={scrolled_y:?})"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let home_y = window.find("pr-desc-body").bounds().top();
        assert_eq!(home_y, top_y, "Home must scroll Description back to top");
    })
    .unwrap();

    cx.simulate_keystrokes(handle, "3");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-comment-submit").is_some(),
            "'3' must switch to Conversation tab"
        );
    })
    .unwrap();

    // 2. Focus detail tab bar via Tab and switch with Left / Right.
    for _ in 0..10 {
        let tabs_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-detail-tabs").focused() == Some(true)
            })
            .unwrap();
        if tabs_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-detail-tabs").focused(), Some(true));
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-desc-body").is_some(),
            "Left on detail tab bar must switch from Conversation to Description"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-overview-people").is_some(),
            "Left on detail tab bar must switch from Description to Overview"
        );
    })
    .unwrap();

    // 3. Branch copy pill is keyboard-focusable and copies on Enter.
    for _ in 0..10 {
        let head_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-detail-head").focused() == Some(true)
            })
            .unwrap();
        if head_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "shift-tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-detail-head").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cx.read_from_clipboard().and_then(|c| c.text()),
            Some("feat/branch-1".to_string()),
            "Enter on head branch pill must copy branch name"
        );
    })
    .unwrap();

    // 4. CI checks row is keyboard-focusable and expands on Enter.
    for _ in 0..25 {
        let ci_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-merge-row-ci").focused() == Some(true)
            })
            .unwrap();
        if ci_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("pr-merge-row-ci").focused(),
            Some(true),
            "base={:?}, tabs={:?}, close={:?}, merge_toggle={:?}, rev={:?}",
            window.find("pr-detail-base").focused(),
            window.find("pr-detail-tabs").focused(),
            window.find("pr-close-btn").focused(),
            window.find("pr-merge-split-toggle").focused(),
            window
                .try_find("pr-detail-reviewers-edit")
                .map(|e| e.focused()),
        );
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).prs_view().read(cx).checks_open(),
            "Enter on CI checks row must expand check jobs"
        );
    })
    .unwrap();

    // 5. Merge split-button chevron opens strategy popover, Down + Enter selects Squash.
    for _ in 0..25 {
        let toggle_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-merge-split-toggle").focused() == Some(true)
            })
            .unwrap();
        if toggle_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-merge-split-toggle").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-method-opt-0").is_some(),
            "Enter on merge split toggle must open strategy popover"
        );
    })
    .unwrap();

    // 6. Alt+Left returns to list with PR #101 preserved and focused.
    cx.simulate_keystrokes(handle, "escape");
    cx.simulate_keystrokes(handle, "alt-left");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-row-101").is_some(),
            "Alt+Left must return to PR list"
        );
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Returning to list must focus prs-surface"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn pr_surface_keyboard_comment_composer_and_popovers(cx: &mut TestAppContext) {
    let (_temp, handle, shell, log_file) = setup_pr_keyboard_harness(cx);

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    // Open PR surface and open PR #101 detail (starts on Overview).
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-g"));
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();

    // 1. Pressing 'c' switches to Conversation tab and focuses comment composer.
    cx.simulate_keystrokes(handle, "c");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-comment-submit").is_some(),
            "'c' must switch to Conversation tab"
        );
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .comment_input_focused(window, cx),
            "'c' must focus the comment composer textarea"
        );
    })
    .unwrap();

    // Type a comment, Shift+Tab to Preview button, toggle Preview and back to Write.
    cx.simulate_keystrokes(handle, "LGTM");
    for _ in 0..15 {
        let preview_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-comment-md-tab-preview").focused() == Some(true)
            })
            .unwrap();
        if preview_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "shift-tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("pr-comment-md-tab-preview").focused(),
            Some(true)
        );
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-comment-md-preview-box").is_some(),
            "Enter on Preview button must render markdown preview"
        );
    })
    .unwrap();

    // Switch back to Write, focus composer with 'c', and submit with Mod+Enter.
    cx.simulate_keystrokes(handle, "shift-tab");
    press_key(cx, handle, "enter");
    cx.simulate_keystrokes(handle, "c");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .comment_input_focused(window, cx),
            "'c' must re-focus comment composer"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, &format!("{mod_key}-enter"));
    cx.run_until_parked();
    let log = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        log.contains("pr comment 101"),
        "Mod+Enter in comment composer must submit comment; log={log}"
    );

    // 2. Escape in comment composer returns focus to detail surface without leaving detail.
    cx.simulate_keystrokes(handle, "c");
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-detail-loaded").is_some(),
            "Escape from composer must stay in PR detail"
        );
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Escape from composer must return focus to detail surface"
        );
    })
    .unwrap();

    // 3. Description reactions popover is keyboard-reachable and operable.
    cx.simulate_keystrokes(handle, "2");
    cx.simulate_keystrokes(handle, "end");
    for _ in 0..15 {
        let react_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-desc-react-add").focused() == Some(true)
            })
            .unwrap();
        if react_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-desc-react-add").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-desc-add-react-0").is_some(),
            "Enter on add-reaction button must open reactions popover"
        );
    })
    .unwrap();
    cx.simulate_keystrokes(handle, "escape");

    // 4. Overview metadata labels popover is keyboard-reachable and operable.
    cx.simulate_keystrokes(handle, "1");
    for _ in 0..20 {
        let labels_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-detail-labels-edit").focused() == Some(true)
            })
            .unwrap();
        if labels_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-detail-labels-edit").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-detail-labels-opt-0").is_some(),
            "Enter on labels edit button must open labels popover"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn pr_surface_keyboard_create_mode_traversal_submit_and_escape(cx: &mut TestAppContext) {
    let (temp, handle, shell, log_file) = setup_pr_keyboard_harness(cx);
    let repo_dir = temp.path().join("demo-repo");

    // Initialize a real git repo with main and a feature branch ahead by 1 commit
    // so pull_request_draft populates head/base branches and enables submit.
    let run_git = |args: &[&str]| {
        let out = oxide_platform::command::os_command("git")
            .current_dir(&repo_dir)
            .args(args)
            .output()
            .expect("git");
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["init", "-b", "main"]);
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);
    let bare_remote = temp.path().join("remote.git");
    let init_bare = oxide_platform::command::os_command("git")
        .args(["init", "--bare"])
        .arg(&bare_remote)
        .output()
        .expect("git init bare");
    assert!(init_bare.status.success());
    run_git(&["remote", "add", "origin", bare_remote.to_str().unwrap()]);
    std::fs::write(repo_dir.join("README.md"), "hello\n").expect("write readme");
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "init"]);
    run_git(&["push", "-u", "origin", "main"]);
    run_git(&["checkout", "-b", "feat/keyboard-pr"]);
    std::fs::write(repo_dir.join("feature.txt"), "feature\n").expect("write feature");
    run_git(&["add", "."]);
    run_git(&["commit", "-m", "feat: keyboard PR"]);

    let mod_shift = if cfg!(target_os = "macos") {
        "cmd-shift"
    } else {
        "ctrl-shift"
    };
    let mod_key = if cfg!(target_os = "macos") {
        "cmd"
    } else {
        "ctrl"
    };

    // Open PR surface, tab to New pull request, and open Create mode.
    cx.simulate_keystrokes(handle, &format!("{mod_shift}-g"));
    cx.run_until_parked();
    for _ in 0..5 {
        let new_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("prs-new-btn-inner").focused() == Some(true)
            })
            .unwrap();
        if new_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    press_key(cx, handle, "enter");
    cx.run_until_parked();

    // 1. Create mode auto-focuses the first interactive field (head select or title).
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("pr-create-back").is_some());
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .create_first_field_focused(window, cx),
            "Create mode must auto-focus the first interactive control"
        );
    })
    .unwrap();

    // 2. Tab reaches title, draft checkbox, submit button; Shift+Tab reaches back button.
    for _ in 0..10 {
        let title_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-create-title").focused() == Some(true)
            })
            .unwrap();
        if title_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-create-title").focused(), Some(true));
    })
    .unwrap();

    for _ in 0..20 {
        let draft_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("pr-create-draft-toggle").focused() == Some(true)
            })
            .unwrap();
        if draft_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-create-draft-toggle").focused(), Some(true));
    })
    .unwrap();
    press_key(cx, handle, "space");

    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("pr-create-submit").focused(), Some(true));
    })
    .unwrap();

    // 3. Mod+Enter submits from Create mode.
    cx.simulate_keystrokes(handle, &format!("{mod_key}-enter"));
    cx.run_until_parked();
    let log = std::fs::read_to_string(&log_file).unwrap_or_default();
    assert!(
        log.contains("pr create"),
        "Mod+Enter in Create mode must submit PR creation; log={log}"
    );

    // 4. Return to list via Escape, re-open Create mode, and press Escape -> returns to list with prs-surface focused.
    cx.simulate_keystrokes(handle, "escape");
    cx.run_until_parked();
    for _ in 0..5 {
        let new_focused = cx
            .update_window(handle, |_, window, cx| {
                window.render_frame(cx);
                window.find("prs-new-btn-inner").focused() == Some(true)
            })
            .unwrap();
        if new_focused {
            break;
        }
        cx.simulate_keystrokes(handle, "tab");
    }
    press_key(cx, handle, "enter");
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("pr-create-back").is_none(),
            "Escape in Create mode must return to list"
        );
        assert!(
            shell
                .read(cx)
                .prs_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Escape from Create mode must restore focus to prs-surface"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_open_and_escape_restores_terminal_focus(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, _window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };

    // 1. Mod+, opens Settings and focuses SettingsView.
    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_settings);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    // 2. Escape closes Settings and restores focus to active Terminal.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_settings);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from Settings must restore focus to active Terminal"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn settings_section_rail_keyboard_navigation(cx: &mut TestAppContext) {
    use oxide_app_lib::settings::view::SettingsSectionId;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, _shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };

    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Appearance as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    // Up/Down/Home/End navigate the section rail.
    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Projects as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Terminal as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "up");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Projects as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "end");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Updates as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "home");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Appearance as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    // Right enters section controls; Left returns to rail.
    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("theme-system").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    // Enter enters section controls; Shift+Tab returns to rail.
    cx.simulate_keystrokes(handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("theme-system").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    // Tab enters section controls; Shift+Tab returns to rail.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("theme-system").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");
}

#[gpui_kit::test]
fn settings_custom_controls_keyboard_operation(cx: &mut TestAppContext) {
    use oxide_app_lib::settings::view::SettingsSectionId;
    use oxide_app_lib::theme::{Appearance, OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT};

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage.clone(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };

    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    // 1. Theme cards: Right/Left navigate, Enter/Space select.
    cx.simulate_keystrokes(handle, "right right enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("theme-oxide-dark").focused(), Some(true));
        assert_eq!(OxideTheme::read(cx).appearance.theme_name, THEME_OXIDE_DARK);
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "right space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("theme-oxide-light").focused(), Some(true));
        assert_eq!(
            OxideTheme::read(cx).appearance.theme_name,
            THEME_OXIDE_LIGHT
        );
    })
    .expect("update window");

    // 2. Pill switch: Tab from last theme card reaches show-all-system-fonts switch; Space toggles it.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("show-all-system-fonts").focused(),
            Some(true),
            "Tab from last theme card must focus show-all-system-fonts switch"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // Escape from inside section controls? No, Left returns to rail; first verify Select dropdown.
        assert!(shell.read(cx).model().read(cx).show_settings);
    })
    .expect("update window");

    // 3. Select dropdown: Tab to first font Select, Enter opens dropdown, Escape closes dropdown without closing Settings.
    cx.simulate_keystrokes(handle, "tab enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).model().read(cx).show_settings);
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).model().read(cx).show_settings,
            "Escape inside an open Select dropdown must not close Settings"
        );
    })
    .expect("update window");

    // 4. Button: Tab to Restore defaults button and press Enter to restore default Appearance.
    let mut reached_restore = false;
    for _ in 0..35 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            if window.find("appearance-restore-defaults-btn").focused() == Some(true) {
                reached_restore = true;
            }
        })
        .expect("update window");
        if reached_restore {
            break;
        }
    }
    assert!(
        reached_restore,
        "Tab must reach appearance-restore-defaults-btn"
    );

    cx.simulate_keystrokes(handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(OxideTheme::read(cx).appearance, Appearance::default());
    })
    .expect("update window");

    // 5. Session section: Left returns to rail, navigate to Session, Right enters switch, Space/Enter toggle.
    cx.simulate_keystrokes(handle, "left");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    for _ in 0..(SettingsSectionId::Session as usize) {
        cx.simulate_keystrokes(handle, "down");
    }
    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Session as usize
                ))
                .is_some()
        );
        assert_eq!(
            window.find("settings-restore-session-switch").focused(),
            Some(true)
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !oxide_app_lib::preferences::restore_session(&storage),
            "Space must toggle restore-session switch off"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            oxide_app_lib::preferences::restore_session(&storage),
            "Enter must toggle restore-session switch back on"
        );
    })
    .expect("update window");

    // 6. Escape closes Settings.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!shell.read(cx).model().read(cx).show_settings);
    })
    .expect("update window");
}

#[gpui_kit::test]
fn settings_shortcuts_keyboard_only_recording(cx: &mut TestAppContext) {
    use oxide_app_lib::settings::view::SettingsSectionId;
    use oxide_app_lib::shortcuts::{ShortcutActionId, ShortcutsGlobal};

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    let mod_shift_y = if cfg!(target_os = "macos") {
        "cmd-shift-y"
    } else {
        "ctrl-shift-y"
    };

    // Open Settings and navigate to Shortcuts section.
    cx.simulate_keystrokes(handle, mod_comma);
    for _ in 0..(SettingsSectionId::Shortcuts as usize) {
        cx.simulate_keystrokes(handle, "down");
    }
    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Shortcuts as usize
                ))
                .is_some()
        );
    })
    .expect("update window");

    // Tab from shortcut_search -> sc-bind-Navigation-0, then Down x2 -> sc-bind-Navigation-2 (FocusNextRegion).
    cx.simulate_keystrokes(handle, "tab down down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("sc-bind-Navigation-2").focused(),
            Some(true),
            "Tab + Down x2 must focus sc-bind-Navigation-2"
        );
    })
    .expect("update window");

    // 1. Enter starts recording; Escape cancels recording without closing Settings and restores row focus.
    cx.simulate_keystrokes(handle, "enter");
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).model().read(cx).show_settings,
            "Escape while recording must not close Settings"
        );
        assert_eq!(
            window.find("sc-bind-Navigation-2").focused(),
            Some(true),
            "Escape from recording must restore focus to the shortcut row"
        );
        assert_eq!(
            cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::FocusNextRegion),
            "F6"
        );
    })
    .expect("update window");

    // 2. Space starts recording; pressing a conflicting global shortcut (Mod+,) keeps recording
    //    without triggering OpenSettings, then an unbound combo (Mod+Shift+Y) saves and restores focus.
    cx.simulate_keystrokes(handle, "space");
    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).model().read(cx).show_settings,
            "Conflicting Mod+, while recording must not close Settings"
        );
        assert_eq!(
            cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::FocusNextRegion),
            "F6"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, mod_shift_y);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::FocusNextRegion),
            "Mod+Shift+Y"
        );
        assert_eq!(
            window.find("sc-bind-Navigation-2").focused(),
            Some(true),
            "Saving a shortcut must restore focus to the shortcut row"
        );
    })
    .expect("update window");

    // 3. Tab reaches per-shortcut Reset button; Enter resets the shortcut to default.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("sc-reset-Navigation-2").focused(),
            Some(true),
            "Tab from customized shortcut must reach sc-reset-Navigation-2"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::FocusNextRegion),
            "F6"
        );
    })
    .expect("update window");

    // 4. Focus is already restored on sc-bind-Navigation-2; Enter starts recording and Backspace unbinds it.
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("sc-bind-Navigation-2").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "enter backspace");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cx.global::<ShortcutsGlobal>()
                .binding(ShortcutActionId::FocusNextRegion),
            ""
        );
        assert_eq!(window.find("sc-bind-Navigation-2").focused(), Some(true));
    })
    .expect("update window");

    // 5. Shift+Tab back to shortcuts-reset-all and press Enter to reset all overrides.
    cx.simulate_keystrokes(handle, "shift-tab shift-tab shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("shortcuts-reset-all").focused(),
            Some(true),
            "Shift+Tab from first shortcut row must reach shortcuts-reset-all"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(cx.global::<ShortcutsGlobal>().overrides.is_empty());
    })
    .expect("update window");
}

#[gpui_kit::test]
fn command_palette_opens_from_terminal_and_other_landmarks_and_escape_restores_prior_focus(
    cx: &mut TestAppContext,
) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, _window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(tv.read(cx).has_input_focus(window, cx));
    })
    .expect("update window");

    let mod_shift_p = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };
    let mod_comma = if cfg!(target_os = "macos") {
        "cmd-,"
    } else {
        "ctrl-,"
    };
    let mod_shift_e = if cfg!(target_os = "macos") {
        "cmd-shift-e"
    } else {
        "ctrl-shift-e"
    };

    // 1. From focused Terminal: Mod+Shift+P opens Command Palette, Escape restores Terminal focus.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("command-palette").is_some(),
            "Mod+Shift+P must open Command Palette from focused Terminal"
        );
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            !tv.read(cx).has_input_focus(window, cx),
            "Command Palette input must take focus from Terminal"
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        let tv = shell
            .read(cx)
            .active_terminal_view(cx)
            .expect("terminal view");
        assert!(
            tv.read(cx).has_input_focus(window, cx),
            "Escape from Command Palette must restore focus to Terminal"
        );
    })
    .expect("update window");

    // 2. From Files view: Mod+Shift+P opens Command Palette, Escape restores Files view focus.
    cx.simulate_keystrokes(handle, mod_shift_e);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .files_view()
                .read(cx)
                .focus_handle()
                .is_focused(window)
        );
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_some());
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        assert!(
            shell
                .read(cx)
                .files_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Escape from Command Palette must restore focus to Files view"
        );
    })
    .expect("update window");

    // 3. From Settings: Mod+Shift+P opens Command Palette, Escape restores Settings focus.
    cx.simulate_keystrokes(handle, mod_comma);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-view").focused(), Some(true));
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_some());
    })
    .expect("update window");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        assert_eq!(
            window.find("settings-view").focused(),
            Some(true),
            "Escape from Command Palette must restore focus to Settings"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn command_palette_fuzzy_search_lists_all_categories_with_live_shortcut_overrides(
    cx: &mut TestAppContext,
) {
    use oxide_app_lib::shortcuts::{
        ShortcutActionId, ShortcutsGlobal, apply_keybindings_and_menus,
    };

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, _window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            m.open_terminal_for_project(project.id, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        cv.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.reveal_code_half(cx));

        // Override FocusNextRegion to F7 so we can verify live shortcut hints update.
        let mut overrides = cx.global::<ShortcutsGlobal>().overrides.clone();
        overrides.insert(ShortcutActionId::FocusNextRegion, "F7".to_string());
        cx.set_global(ShortcutsGlobal::from_overrides(overrides));
        apply_keybindings_and_menus(cx);
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        cv.update(cx, |view, cx| view.focus(window, cx));
        window.render_frame(cx);
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");

    let mod_shift_p = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };

    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_some());
        assert!(
            window
                .try_find("command-palette-row-focus-next-region")
                .is_some()
        );
        assert!(
            window
                .try_find("command-palette-shortcut-focus-next-region-F7")
                .is_some(),
            "Command Palette must display live user override F7"
        );
    })
    .expect("update window");

    // Filter across each category: open Terminals, Files, Code, GitHub, Settings, Appearance.
    for (query, expected_id) in [
        ("switch terminal", "command-palette-row-switch-terminal-1"),
        ("quick open", "command-palette-row-quick-open"),
        ("language mode", "command-palette-row-code-language-popover"),
        ("new issue", "command-palette-row-new-issue"),
        (
            "settings shortcuts",
            "command-palette-row-settings-section-shortcuts",
        ),
        ("check for updates", "command-palette-row-check-for-updates"),
    ] {
        cx.update_window(handle, |_, window, cx| {
            // Clear and type query via keyboard simulation after clearing
            window.render_frame(cx);
        })
        .expect("update window");
        // Select all in input and type query
        let select_all = if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        };
        cx.simulate_keystrokes(handle, &format!("{select_all} {query}"));
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find(expected_id).is_some(),
                "fuzzy query '{query}' must surface '{expected_id}'"
            );
        })
        .expect("update window");
    }
}

#[gpui_kit::test]
fn command_palette_keyboard_navigation_and_execution_transfers_focus(cx: &mut TestAppContext) {
    use oxide_app_lib::settings::view::SettingsSectionId;

    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");
    std::fs::write(repo_dir.join("main.rs"), "fn main() {}\n").expect("write main.rs");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, _window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
        });
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        cv.update(cx, |view, cx| {
            view.open_file("main.rs".to_string(), true, window, cx);
        });
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| m.reveal_code_half(cx));
    })
    .expect("update window");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        cv.update(cx, |view, cx| view.focus(window, cx));
        window.render_frame(cx);
        assert!(cv.read(cx).has_focus(window, cx));
    })
    .expect("update window");

    let mod_shift_p = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };

    // 1. Open palette and exercise Down, Up, PageDown, PageUp, End, Home.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_some());
    })
    .expect("update window");

    // End jumps to the bottom item (Check for Updates…) and scrolls it into view; Enter executes it!
    cx.simulate_keystrokes(handle, "down up pagedown pageup end enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        assert!(shell.read(cx).model().read(cx).show_settings);
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Updates as usize
                ))
                .is_some(),
            "Executing Check for Updates from End must open Settings on Updates"
        );
    })
    .expect("update window");

    // 2. Open palette, filter to "settings shortcuts", Enter -> opens Settings on Shortcuts & focuses it.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.simulate_keystrokes(handle, "settings shortcuts enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-palette").is_none());
        assert!(shell.read(cx).model().read(cx).show_settings);
        assert_eq!(window.find("settings-view").focused(), Some(true));
        assert!(
            window
                .try_find((
                    "settings-active-section",
                    SettingsSectionId::Shortcuts as usize
                ))
                .is_some(),
            "Command Palette must jump straight to Settings Shortcuts section"
        );
    })
    .expect("update window");

    // Close Settings with Escape.
    cx.simulate_keystrokes(handle, "escape");

    // 3. Open palette, filter to "open issues", Enter -> opens Issues surface and focuses it.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.simulate_keystrokes(handle, "open issues enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .issues_view()
                .read(cx)
                .focus_handle()
                .is_focused(window),
            "Executing Open Issues must transfer focus to IssuesSurface"
        );
    })
    .expect("update window");

    // 4. Open palette, filter to "focus code half", Enter -> focuses CodeWorkbenchView.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.simulate_keystrokes(handle, "focus code half enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(
            cv.read(cx).has_focus(window, cx),
            "Executing Focus Code Half must transfer focus to CodeWorkbenchView"
        );
    })
    .expect("update window");

    // 5. Open palette, filter to "language mode", Enter -> opens Language popover in CodeWorkbenchView.
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.simulate_keystrokes(handle, "language mode enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let cv = shell.read(cx).active_code_view(cx).expect("code view");
        assert!(
            cv.read(cx).is_language_popover_open(),
            "Executing Open Language Mode & LSP Popover must open the popover"
        );
        // Reset theme back to dark for cleanliness
        let mut next = OxideTheme::read(cx).appearance.clone();
        next.theme_name = THEME_OXIDE_DARK.to_string();
        oxide_app_lib::theme::apply_theme(next, cx);
    })
    .expect("update window");
}

#[gpui_kit::test]
fn titlebar_all_actions_and_ssh_upload_popover_keyboard_operable(cx: &mut TestAppContext) {
    use std::cell::Cell;

    use gpui_kit::{FocusHandle, InteractiveElement as _};
    use oxide_app_lib::platform_ui::{TitlebarProps, render_titlebar};
    use oxide_app_lib::terminal::session_view::SshUploadStatusSnapshot;

    struct Harness {
        root_focus: FocusHandle,
        ssh_open: bool,
        cancelled_tab: Rc<Cell<Option<u32>>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity_toggle = cx.entity().downgrade();
            let cancelled = Rc::clone(&self.cancelled_tab);
            div()
                .size_full()
                .track_focus(&self.root_focus)
                .child(render_titlebar(
                    TitlebarProps {
                        sidebar_visible: false,
                        settings_open: false,
                        dock_visible: true,
                        ssh_uploads: vec![SshUploadStatusSnapshot {
                            tab_id: 1,
                            file_name: "photo.png".to_string(),
                            file_index: 1,
                            file_count: 1,
                            bytes_sent: 512,
                            total_bytes: 1024,
                        }],
                        ssh_upload_popover_open: self.ssh_open,
                        error_text: Some("Sample error"),
                        update_available_version: Some("9.9.9"),
                        update_installing: false,
                        update_restart_ready: false,
                        update_tooltip: None,
                        menu_bar: None,
                        on_toggle_sidebar: Box::new(|_, _| {}),
                        on_toggle_settings: Box::new(|_, _| {}),
                        on_toggle_dock: Box::new(|_, _| {}),
                        on_toggle_ssh_upload_popover: Box::new(move |open, _, cx| {
                            let _updated = entity_toggle.update(cx, |this, cx| {
                                this.ssh_open = open;
                                cx.notify();
                            });
                        }),
                        on_cancel_ssh_upload: Box::new(move |tab_id, _, _| {
                            cancelled.set(Some(tab_id));
                        }),
                        on_click_update: Box::new(|_, _| {}),
                        on_dismiss_error: Box::new(|_, _| {}),
                        on_close_window: Box::new(|_, _| {}),
                    },
                    cx,
                ))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let cancelled_tab = Rc::new(Cell::new(None));
    let cancelled_for_view = Rc::clone(&cancelled_tab);
    let (handle, view) = open_test_window(cx, 1280., 800., move |_, cx| {
        cx.new(|cx| Harness {
            root_focus: cx.focus_handle(),
            ssh_open: false,
            cancelled_tab: cancelled_for_view,
        })
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let root_focus = view.read(cx).root_focus.clone();
        root_focus.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("update window");

    let expected = [
        "titlebar-show-sidebar",
        "titlebar-error-dismiss",
        "titlebar-update",
        "titlebar-ssh-upload",
        "titlebar-open-settings",
        "titlebar-toggle-dock",
    ];
    let mut reached = std::collections::HashSet::new();
    for _ in 0..24 {
        cx.simulate_keystrokes(handle, "tab");
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            for id in expected {
                if window.find(id).focused() == Some(true) {
                    reached.insert(id);
                }
            }
        })
        .expect("update window");
        if reached.len() == expected.len() {
            break;
        }
    }
    assert_eq!(
        reached.len(),
        expected.len(),
        "Tab traversal must reach all 6 titlebar buttons; reached: {reached:?}"
    );

    // Move focus onto titlebar-ssh-upload via Shift+Tab / Tab without clicking.
    for _ in 0..12 {
        let mut on_ssh = false;
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            on_ssh = window.find("titlebar-ssh-upload").focused() == Some(true);
        })
        .expect("update window");
        if on_ssh {
            break;
        }
        cx.simulate_keystrokes(handle, "shift-tab");
    }
    cx.update_window(handle, |_, window, _cx| {
        assert_eq!(window.find("titlebar-ssh-upload").focused(), Some(true));
    })
    .expect("ssh upload button focused");

    // Open SSH upload popover with Space, move to Cancel with Down, activate with Enter.
    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).ssh_open, "Space must open SSH upload popover");
    })
    .expect("ssh popover opened");

    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find(("titlebar-ssh-upload-cancel", 1_u32)).focused(),
            Some(true),
            "Down inside SSH upload popover must focus the Cancel button"
        );
    })
    .expect("cancel button focused");

    cx.simulate_keystrokes(handle, "space");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            cancelled_tab.get(),
            Some(1),
            "Space on Cancel button inside SSH upload popover must cancel upload"
        );
    })
    .expect("cancel invoked");

    // Escape closes the popover and restores focus to titlebar-ssh-upload.
    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            !view.read(cx).ssh_open,
            "Escape must close SSH upload popover"
        );
        assert_eq!(
            window.find("titlebar-ssh-upload").focused(),
            Some(true),
            "Escape from SSH upload popover must restore focus to titlebar-ssh-upload"
        );
    })
    .expect("ssh popover closed");
}

#[gpui_kit::test]
fn command_palette_titlebar_error_dismiss_restores_focus(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let repo_dir = temp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).expect("create repo dir");

    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project = core
        .add_project(repo_dir.to_str().expect("utf8 path"))
        .expect("add project");
    let storage = UiStorage::in_memory();

    cx.update(|cx| init_app(&core, storage, cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });

    cx.update_window(handle, |_, window, cx| {
        let model = shell.read(cx).model().clone();
        model.update(cx, |m, cx| {
            m.open_terminal_for_project(project.id, cx);
            m.open_error = Some("Sample error".to_string());
            cx.notify();
        });
        window.render_frame(cx);
        if let Some(tv) = shell.read(cx).active_terminal_view(cx) {
            tv.update(cx, |v, cx| v.focus_for_input(window, cx));
        }
        window.render_frame(cx);
    })
    .expect("update window");

    let mod_shift_p = if cfg!(target_os = "macos") {
        "cmd-shift-p"
    } else {
        "ctrl-shift-p"
    };
    cx.simulate_keystrokes(handle, mod_shift_p);
    cx.simulate_keystrokes(handle, "dismiss error enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).model().read(cx).open_error.is_none(),
            "Command Palette Dismiss Error Banner must clear open_error"
        );
        assert!(
            window.focused(cx).is_some(),
            "Dismissing titlebar error via Command Palette must restore workspace focus"
        );
    })
    .expect("update window");
}

#[gpui_kit::test]
fn people_picker_popover_keyboard_arrow_and_enter_activation(cx: &mut TestAppContext) {
    use std::cell::RefCell;

    use gpui_kit::component::input::InputState;
    use gpui_kit::{FocusHandle, InteractiveElement as _};
    use oxide_app_lib::shared::people::{PeopleCardProps, render_people_card};
    use oxide_core::{PullRequestCandidates, PullRequestLabel};

    struct Harness {
        root_focus: FocusHandle,
        assignee_filter: Entity<InputState>,
        label_filter: Entity<InputState>,
        candidates: Arc<PullRequestCandidates>,
        labels: Vec<PullRequestLabel>,
        toggled: Rc<RefCell<Vec<(String, bool)>>>,
    }

    impl Render for Harness {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity().downgrade();
            let toggled = Rc::clone(&self.toggled);
            div()
                .size_full()
                .track_focus(&self.root_focus)
                .child(render_people_card(
                    PeopleCardProps {
                        id_prefix: "test",
                        project_id: None,
                        editable: true,
                        busy: false,
                        viewer: "alice",
                        author: "alice",
                        assignees: &[],
                        labels: &self.labels,
                        reviewers: None,
                        show_convert_to_draft: false,
                        candidates: Some(&self.candidates),
                        reviewer_filter: None,
                        assignee_filter: &self.assignee_filter,
                        label_filter: &self.label_filter,
                        on_toggle_reviewer: None,
                        on_toggle_assignee: Rc::new(|_, _, _| {}),
                        on_toggle_label: Rc::new(move |name, on, cx| {
                            toggled.borrow_mut().push((name.clone(), on));
                            let _updated = entity.update(cx, |this, cx| {
                                if on {
                                    this.labels.push(PullRequestLabel {
                                        name,
                                        color: "d73a4a".to_string(),
                                    });
                                } else {
                                    this.labels.retain(|l| l.name != name);
                                }
                                cx.notify();
                            });
                        }),
                        on_convert_to_draft: None,
                    },
                    cx,
                ))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let toggled = Rc::new(RefCell::new(Vec::new()));
    let toggled_for_view = Rc::clone(&toggled);
    let (handle, view) = open_test_window(cx, 1280., 800., move |window, cx| {
        cx.new(|cx| Harness {
            root_focus: cx.focus_handle(),
            assignee_filter: cx.new(|cx| InputState::new(window, cx)),
            label_filter: cx.new(|cx| InputState::new(window, cx)),
            candidates: Arc::new(PullRequestCandidates {
                users: vec!["alice".to_string()],
                labels: vec![PullRequestLabel {
                    name: "bug".to_string(),
                    color: "d73a4a".to_string(),
                }],
            }),
            labels: Vec::new(),
            toggled: toggled_for_view,
        })
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let root_focus = view.read(cx).root_focus.clone();
        root_focus.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("update window");

    // Tab to the labels picker trigger without clicking.
    for _ in 0..8 {
        cx.simulate_keystrokes(handle, "tab");
        let mut on_labels = false;
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            on_labels = window.find("test-labels-edit").focused() == Some(true);
        })
        .expect("update window");
        if on_labels {
            break;
        }
    }
    cx.update_window(handle, |_, window, _cx| {
        assert_eq!(window.find("test-labels-edit").focused(), Some(true));
    })
    .expect("labels trigger focused");

    // Open popover with Enter, Down into opt-0, Enter + Space to toggle, Escape to close.
    cx.simulate_keystrokes(handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("test-labels-opt-0").is_some(),
            "Enter on labels trigger must open labels popover"
        );
    })
    .expect("labels popover opened");

    cx.simulate_keystrokes(handle, "down");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("test-labels-opt-0").focused(),
            Some(true),
            "Down from filter input must focus first label option row"
        );
    })
    .expect("opt-0 focused");

    cx.simulate_keystrokes(handle, "enter");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            toggled.borrow().as_slice(),
            &[("bug".to_string(), true)],
            "Enter on label option row must toggle label on"
        );
    })
    .expect("toggled on via enter");

    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            toggled.borrow().as_slice(),
            &[("bug".to_string(), true), ("bug".to_string(), false)],
            "Space on label option row must toggle label off"
        );
    })
    .expect("toggled off via space");

    cx.simulate_keystrokes(handle, "escape");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("test-labels-opt-0").is_none(),
            "Escape must close labels popover"
        );
        assert_eq!(
            window.find("test-labels-edit").focused(),
            Some(true),
            "Escape from labels popover must restore focus to test-labels-edit"
        );
    })
    .expect("labels popover closed");
}

#[gpui_kit::test]
fn new_terminal_picker_enter_opens_single_terminal(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let project_dir = temp.path().join("alpha");
    std::fs::create_dir_all(&project_dir).expect("create project dir");
    let project = core
        .add_project(project_dir.to_str().expect("utf8 path"))
        .expect("add project");

    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();

    // Start from 1 initial tab, open NewTerminalPicker (search input focused),
    // highlight the project with `down`, and press `enter`.
    let initial_tabs = cx
        .update_window(handle, |_, window, cx| {
            let count = shell.read(cx).model().read(cx).tabs.len();
            window.dispatch_action(Box::new(oxide_app_lib::shortcuts::NewTerminalPicker), cx);
            count
        })
        .expect("dispatch NewTerminalPicker");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_some());
        assert_eq!(window.find("picker-search").focused(), Some(true));
    })
    .expect("picker rendered");

    cx.simulate_keystrokes(handle, "a l p h a enter");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("new-terminal-picker").is_none());
        let model = shell.read(cx).model().read(cx);
        assert_eq!(
            model.tabs.len(),
            initial_tabs + 1,
            "pressing Enter in NewTerminalPicker must open exactly one terminal"
        );
        assert_eq!(
            model.tabs.last().and_then(|t| t.project_id),
            Some(project.id),
            "opened terminal must belong to the selected project"
        );
    })
    .expect("single terminal opened");
}

#[gpui_kit::test]
fn sidebar_close_button_clicks_even_with_pointer_jitter(cx: &mut TestAppContext) {
    use gpui_kit::{Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PlatformInput};

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));
    let (handle, shell) = open_test_window(cx, 1280., 800., |window, cx| {
        cx.new(|cx| WorkspaceShell::new_without_pty(window, cx))
    });
    cx.run_until_parked();

    let tab_id = cx
        .update_window(handle, |_, window, cx| {
            let tab_id = shell
                .read(cx)
                .model()
                .read(cx)
                .selected_tab_id
                .expect("initial tab");
            window.render_frame(cx);
            window.hover(("sidebar-terminal", tab_id), cx);
            window.render_frame(cx);
            let close_center = window
                .find(("sidebar-close-terminal", tab_id))
                .bounds()
                .center();
            let jittered = point(close_center.x + px(3.0), close_center.y + px(2.0));
            window.dispatch_event(
                PlatformInput::MouseDown(MouseDownEvent {
                    button: MouseButton::Left,
                    position: close_center,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                    first_mouse: false,
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseMove(MouseMoveEvent {
                    position: jittered,
                    pressed_button: Some(MouseButton::Left),
                    modifiers: Modifiers::none(),
                }),
                cx,
            );
            window.dispatch_event(
                PlatformInput::MouseUp(MouseUpEvent {
                    button: MouseButton::Left,
                    position: jittered,
                    modifiers: Modifiers::none(),
                    click_count: 1,
                }),
                cx,
            );
            tab_id
        })
        .expect("hover row and click close button with jitter");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let model = shell.read(cx).model().read(cx);
        assert!(
            !model.tabs.iter().any(|t| t.id == tab_id),
            "clicking close button with slight pointer jitter must close the terminal instead of starting a row drag"
        );
    })
    .expect("terminal closed");
}
