//! UI integration tests of Settings: the window they fill, their pages, search, resets and keys.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::io;
use std::sync::Arc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, App, AppContext as _, Bounds, Entity, TestAppContext, Window, WindowBounds,
    WindowOptions, px, size,
};
use oxide_app_lib::init_app;
use oxide_app_lib::workspace::shell::WorkspaceShell;
use oxide_core::{Core, SleepAssertion};
use oxide_ui::preferences::{self, CursorMovement, OxygenMode, cursor_movement};
use oxide_ui::shortcuts::{CloseTerminal, ShortcutActionId, ShortcutsGlobal};
use oxide_ui::storage::{UiStorage, keys};
use oxide_ui::theme::{Appearance, OxideTheme, THEME_OXIDE_DARK, THEME_OXIDE_LIGHT, apply_theme};

const OPEN_SETTINGS: &str = if cfg!(target_os = "macos") {
    "cmd-,"
} else {
    "ctrl-,"
};
const FIND: &str = if cfg!(target_os = "macos") {
    "cmd-f"
} else {
    "ctrl-f"
};
const PALETTE: &str = if cfg!(target_os = "macos") {
    "cmd-shift-p"
} else {
    "ctrl-shift-p"
};
/// Keys no action uses.
const FREE_KEYS: &str = if cfg!(target_os = "macos") {
    "cmd-shift-y"
} else {
    "ctrl-shift-y"
};

const PAGES: [(&str, &str); 8] = [
    ("settings-tab-general", "General"),
    ("settings-tab-appearance", "Appearance"),
    ("settings-tab-shortcuts", "Shortcuts"),
    ("settings-tab-terminal", "Terminal"),
    ("settings-tab-code", "Code"),
    ("settings-tab-languages", "Languages"),
    ("settings-tab-projects", "Projects"),
    ("settings-tab-github", "GitHub"),
];

/// A computer that can be kept awake, or not.
struct FakePower {
    available: bool,
}

impl oxide_core::System for FakePower {
    fn can_prevent_idle_sleep(&self) -> bool {
        self.available
    }

    fn prevent_idle_sleep(&self) -> io::Result<SleepAssertion> {
        if self.available {
            Ok(Box::new(()))
        } else {
            Err(io::ErrorKind::Unsupported.into())
        }
    }
}

struct Harness {
    storage: UiStorage,
    _core: Arc<Core>,
    handle: AnyWindowHandle,
    shell: Entity<WorkspaceShell>,
    _home: tempfile::TempDir,
}

fn harness_with(cx: &mut TestAppContext, width: f32, height: f32, power: bool) -> Harness {
    use std::future::Future as _;
    let home = tempfile::tempdir().expect("tempdir");
    let user_home = home.path().join("user");
    std::fs::create_dir_all(&user_home).expect("create the user's home");
    let core = Arc::new(Core::open_with_user_home(home.path(), &user_home).expect("open core"));
    core.set_system(Arc::new(FakePower { available: power }));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage.clone(), cx));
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
            |window, cx| cx.new(|cx| WorkspaceShell::new_without_pty(window, cx)),
        )
    });
    cx.run_until_parked();
    let mut task = std::pin::pin!(task);
    let (handle, shell) = match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(result) => result.expect("open test window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    };
    Harness {
        storage,
        _core: core,
        handle,
        shell,
        _home: home,
    }
}

fn harness_sized(cx: &mut TestAppContext, width: f32, height: f32) -> Harness {
    harness_with(cx, width, height, true)
}

fn harness(cx: &mut TestAppContext) -> Harness {
    harness_sized(cx, 1280., 800.)
}

impl Harness {
    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        run: impl FnOnce(&mut Window, &mut App) -> R,
    ) -> R {
        cx.run_until_parked();
        let result = cx
            .update_window(self.handle, |_, window, cx| {
                window.render_frame(cx);
                run(window, cx)
            })
            .expect("update window");
        cx.run_until_parked();
        result
    }

    fn click(&self, cx: &mut TestAppContext, id: &'static str) {
        self.update(cx, |window, cx| window.click(id, cx));
        self.update(cx, |_, _| {});
    }

    /// Presses and releases each key, as controls that act on release need.
    fn press(&self, cx: &mut TestAppContext, keys: &str) {
        for key in keys.split(' ') {
            let key: &'static str = Box::leak(key.to_owned().into_boxed_str());
            let keystroke = gpui_kit::Keystroke::parse(key).expect("parse keystroke");
            self.update(cx, |window, cx| {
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
            });
        }
        self.update(cx, |_, _| {});
    }

    fn search(&self, cx: &mut TestAppContext, text: &str) {
        self.press(cx, FIND);
        cx.simulate_input(self.handle, text);
        self.update(cx, |_, _| {});
    }

    fn shown(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        self.update(cx, |window, _| window.try_find(id).is_some())
    }

    fn focused(&self, cx: &mut TestAppContext, id: &'static str) -> bool {
        self.update(cx, |window, _| {
            window
                .try_find(id)
                .is_some_and(|found| found.focused() == Some(true))
        })
    }

    #[track_caller]
    fn assert_focused(&self, cx: &mut TestAppContext, id: &'static str) {
        assert!(self.focused(cx, id), "{id} should have the focus");
    }

    #[track_caller]
    fn assert_page(&self, cx: &mut TestAppContext, name: &str) {
        self.update(cx, |window, _| {
            let title = window.find("settings-page-title");
            assert_eq!(title.label(), Some(name));
        });
    }

    fn open(&self, cx: &mut TestAppContext) -> bool {
        self.shown(cx, "settings-view")
    }

    fn keys(&self, cx: &mut TestAppContext, id: ShortcutActionId) -> String {
        cx.update(|cx| cx.global::<ShortcutsGlobal>().binding(id).to_string())
    }
}

#[gpui_kit::test]
fn settings_cover_the_sidebar_and_the_dock_and_give_them_back(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let model = harness.update(cx, |_, cx| harness.shell.read(cx).model().clone());
    harness.update(cx, |_, cx| {
        model.update(cx, |model, cx| {
            model.toggle_tools(cx);
            model.set_sidebar_width(Some(300.0), cx);
        });
    });
    assert!(harness.shown(cx, "workspace-tools-dock"));

    harness.press(cx, OPEN_SETTINGS);
    assert!(harness.open(cx));
    assert!(!harness.shown(cx, "workspace-sidebar"));
    assert!(!harness.shown(cx, "workspace-tools-dock"));
    assert!(!harness.shown(cx, "titlebar-toggle-sidebar"));
    assert!(harness.shown(cx, "titlebar-open-settings"));
    assert!(harness.shown(cx, "workspace-footer"));

    harness.click(cx, "settings-back");
    assert!(!harness.open(cx));
    assert!(harness.shown(cx, "workspace-sidebar"));
    assert!(harness.shown(cx, "workspace-tools-dock"));
    harness.update(cx, |_, cx| {
        assert_eq!(model.read(cx).sidebar_width, Some(300.0));
    });

    // The shortcut that shows the sidebar works from Settings too.
    harness.press(cx, OPEN_SETTINGS);
    harness.update(cx, |_, cx| {
        model.update(cx, |model, cx| model.toggle_sidebar(cx));
    });
    assert!(!harness.open(cx));
    assert!(harness.shown(cx, "workspace-sidebar"));
}

#[gpui_kit::test]
fn a_sidebar_hidden_before_settings_stays_hidden_after(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.update(cx, |_, cx| {
        let model = harness.shell.read(cx).model().clone();
        model.update(cx, |model, cx| model.toggle_sidebar(cx));
    });
    harness.press(cx, OPEN_SETTINGS);
    harness.press(cx, "escape");
    assert!(!harness.open(cx));
    assert!(!harness.shown(cx, "workspace-sidebar"));
}

#[gpui_kit::test]
fn closing_settings_gives_the_focus_back_to_what_had_it(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let files_focused = |cx: &mut TestAppContext| {
        harness.update(cx, |window, cx| {
            harness
                .shell
                .read(cx)
                .files_view()
                .read(cx)
                .focus_handle()
                .contains_focused(window, cx)
        })
    };
    harness.update(cx, |window, cx| {
        let files = harness.shell.read(cx).files_view().clone();
        files.update(cx, |files, cx| files.focus(window, cx));
    });
    assert!(files_focused(cx));

    for close in ["escape", OPEN_SETTINGS] {
        harness.press(cx, OPEN_SETTINGS);
        harness.assert_focused(cx, "settings-tab-general");
        harness.press(cx, close);
        assert!(!harness.open(cx));
        assert!(files_focused(cx), "closed with {close}");
    }

    // From the command palette too, whose own field had the focus in between.
    harness.press(cx, PALETTE);
    cx.simulate_input(harness.handle, "settings: code");
    harness.press(cx, "enter");
    harness.assert_page(cx, "Code");
    harness.press(cx, "escape");
    assert!(!harness.open(cx));
    assert!(files_focused(cx), "closed after the palette");
}

#[gpui_kit::test]
fn escape_closes_settings_also_when_the_focus_is_outside_them(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.click(cx, "settings-tab-code");
    harness.search(cx, "tab");
    // An empty part of the title bar takes the focus out of Settings.
    let position = gpui_kit::point(px(640.0), px(20.0));
    harness.update(cx, |window, cx| {
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseDown(gpui_kit::MouseDownEvent {
                button: gpui_kit::MouseButton::Left,
                position,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
        window.dispatch_event(
            gpui_kit::PlatformInput::MouseUp(gpui_kit::MouseUpEvent {
                button: gpui_kit::MouseButton::Left,
                position,
                click_count: 1,
                ..Default::default()
            }),
            cx,
        );
    });
    harness.update(cx, |window, cx| {
        let root = harness.shell.read(cx).focus_handle();
        assert!(root.is_focused(window), "the click should leave Settings");
    });
    harness.press(cx, "escape");
    harness.assert_page(cx, "Code");
    harness.press(cx, "escape");
    harness.press(cx, "escape");
    assert!(!harness.open(cx));
}

/// Opens Settings over a focused Terminal, does `meanwhile` and expects the visible Terminal to
/// have the keyboard once Esc has closed them.
fn the_terminal_gets_the_keyboard(
    cx: &mut TestAppContext,
    before: impl FnOnce(&Harness, &mut TestAppContext),
    meanwhile: impl FnOnce(&Harness, &mut TestAppContext),
) {
    let harness = harness(cx);
    harness.update(cx, |_, cx| {
        let model = harness.shell.read(cx).model().clone();
        model.update(cx, |model, cx| {
            model.open_terminal(None, cx);
            model.open_terminal(None, cx);
        });
    });
    let typing = |cx: &mut TestAppContext| {
        harness.update(cx, |window, cx| {
            let terminal = harness.shell.read(cx).active_terminal_view(cx);
            terminal.is_some_and(|terminal| terminal.read(cx).has_input_focus(window, cx))
        })
    };
    assert!(typing(cx), "a new Terminal has the keyboard");
    before(&harness, cx);
    harness.press(cx, OPEN_SETTINGS);
    assert!(harness.open(cx));
    meanwhile(&harness, cx);
    for _ in 0..2 {
        if harness.open(cx) {
            harness.press(cx, "escape");
        }
    }
    assert!(!harness.open(cx));
    assert!(typing(cx), "the visible Terminal should have the keyboard");
}

#[gpui_kit::test]
fn a_terminal_closed_behind_settings_leaves_the_keyboard_to_the_next(cx: &mut TestAppContext) {
    the_terminal_gets_the_keyboard(
        cx,
        |_, _| {},
        |harness, cx| {
            harness.update(cx, |window, cx| {
                window.dispatch_action(Box::new(CloseTerminal), cx);
            });
        },
    );
}

#[gpui_kit::test]
fn settings_opened_from_the_oxygen_choices_give_the_terminal_the_keyboard(cx: &mut TestAppContext) {
    the_terminal_gets_the_keyboard(
        cx,
        |harness, cx| harness.click(cx, "footer-oxygen"),
        |_, _| {},
    );
}

#[gpui_kit::test]
fn settings_opened_while_renaming_give_the_terminal_the_keyboard(cx: &mut TestAppContext) {
    the_terminal_gets_the_keyboard(
        cx,
        |harness, cx| {
            harness.update(cx, |window, cx| {
                harness.shell.update(cx, |shell, cx| {
                    let id = shell.model().read(cx).selected_tab_id.expect("Terminal");
                    shell.start_rename_tab(id, window, cx);
                });
            });
        },
        |_, _| {},
    );
}

#[gpui_kit::test]
fn the_navigation_lists_the_pages_and_moves_with_the_arrows(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.update(cx, |window, _| {
        let mut above = window.find("settings-back").bounds().bottom();
        let search = window.find("settings-search").bounds();
        assert!(search.top() >= above);
        above = search.bottom();
        for (id, name) in PAGES {
            let entry = window.find(id);
            assert_eq!(entry.label(), Some(name));
            assert!(entry.bounds().top() >= above, "{name} is out of order");
            above = entry.bounds().bottom();
        }
    });

    harness.assert_focused(cx, "settings-tab-general");
    for (id, name) in &PAGES[1..] {
        harness.press(cx, "down");
        harness.assert_page(cx, name);
        harness.assert_focused(cx, id);
    }
    harness.press(cx, "down");
    harness.assert_page(cx, "GitHub");
    harness.press(cx, "up");
    harness.assert_page(cx, "Projects");
    harness.press(cx, "home");
    harness.assert_page(cx, "General");
    harness.press(cx, "end");
    harness.assert_page(cx, "GitHub");

    // Right and Tab enter the page, Left and Shift+Tab leave it.
    harness.press(cx, "home right");
    harness.assert_focused(cx, "settings-RestoreSession");
    harness.press(cx, "left");
    harness.assert_focused(cx, "settings-tab-general");

    // The last page stays open the next time.
    harness.press(cx, "end escape");
    assert!(!harness.open(cx));
    harness.press(cx, OPEN_SETTINGS);
    harness.assert_page(cx, "GitHub");
}

#[gpui_kit::test]
fn the_page_title_is_larger_than_group_titles_and_the_column_is_centred(cx: &mut TestAppContext) {
    let harness = harness_sized(cx, 1800., 900.);
    harness.press(cx, OPEN_SETTINGS);
    harness.update(cx, |window, _| {
        let title = window.find("settings-page-title").bounds();
        let group = window.find("settings-group-Updates").bounds();
        assert!(title.size.height > group.size.height * 1.4);

        let content = window.find("settings-content").bounds();
        let row = window.find("settings-row-ShowFooter").bounds();
        assert!(row.size.width < px(800.0), "{row:?}");
        let (left, right) = (row.left() - content.left(), content.right() - row.right());
        assert!((left - right).abs() <= px(1.0), "{left:?} {right:?}");
    });
}

#[gpui_kit::test]
fn nothing_is_cut_in_the_smallest_window_at_any_interface_size(cx: &mut TestAppContext) {
    let harness = harness_sized(cx, 1064., 560.);
    harness.press(cx, OPEN_SETTINGS);
    for font_size in [10, 13, 22] {
        harness.update(cx, |_, cx| {
            let mut appearance = OxideTheme::read(cx).appearance.clone();
            appearance.typography.ui.size = font_size;
            apply_theme(appearance, cx);
        });
        for (tab, name) in PAGES {
            harness.press(cx, "home");
            for _ in 1..PAGES.len() {
                if harness.focused(cx, tab) {
                    break;
                }
                harness.press(cx, "down");
            }
            harness.assert_focused(cx, tab);
            harness.update(cx, |window, _| {
                let content = window.find("settings-content").bounds();
                assert_eq!(content.right(), px(1064.0));
                assert_eq!(content.bottom(), px(560.0));
                let title = window.find("settings-page-title").bounds();
                assert!(title.left() >= content.left() && title.right() <= content.right());
                let navigation = window.find("settings-navigation").bounds();
                assert!(navigation.right() <= content.left());
                let entry = window.find(tab).bounds();
                assert!(
                    entry.top() >= navigation.top() && entry.bottom() <= navigation.bottom(),
                    "{name} is out of view at {font_size} px"
                );
                for option in oxide_settings_ui::catalogue::OPTIONS {
                    let row = window.try_find(gpui_kit::SharedString::from(format!(
                        "settings-row-{:?}",
                        option.id
                    )));
                    let control = window.try_find(gpui_kit::SharedString::from(format!(
                        "settings-{:?}",
                        option.id
                    )));
                    let (Some(row), Some(control)) = (row, control) else {
                        continue;
                    };
                    let (row, control) = (row.bounds(), control.bounds());
                    assert!(
                        row.right() <= content.right()
                            && control.left() >= row.left()
                            && control.right() <= row.right() + px(0.5)
                            && control.bottom() <= row.bottom() + px(0.5),
                        "{:?} overflows at {font_size} px: {control:?} in {row:?}",
                        option.id
                    );
                }
            });
        }
        harness.press(cx, "home down right");
        for _ in 0..4 {
            if harness.focused(cx, "settings-InterfaceFont") {
                break;
            }
            harness.press(cx, "tab");
        }
        harness.press(cx, "enter");
        harness.update(cx, |window, _| {
            let panel = window.find("settings-font-panel").bounds();
            let size = window.find("settings-font-larger").bounds();
            assert!(panel.top() >= px(0.0), "{panel:?} at {font_size} px");
            assert!(size.bottom() <= px(560.0), "{size:?} at {font_size} px");
        });
        // Back to the navigation, for the next size.
        harness.press(cx, "escape left end");
        // Reopened on the last page, the navigation shows it.
        harness.press(cx, OPEN_SETTINGS);
        harness.press(cx, OPEN_SETTINGS);
        harness.update(cx, |window, _| {
            let list = window.find("settings-pages").bounds();
            let page = window.find("settings-tab-github").bounds();
            assert!(
                page.top() >= list.top() && page.bottom() <= list.bottom(),
                "{page:?} in {list:?} at {font_size} px"
            );
        });
    }
}

#[gpui_kit::test]
fn escape_closes_the_menu_then_the_search_then_settings(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.click(cx, "settings-tab-appearance");
    harness.search(cx, "interface font");
    assert!(harness.shown(cx, "settings-results"));

    harness.click(cx, "settings-InterfaceFont");
    assert!(harness.shown(cx, "settings-font-panel"));
    harness.press(cx, "escape");
    assert!(!harness.shown(cx, "settings-font-panel"));
    harness.assert_focused(cx, "settings-InterfaceFont");
    assert!(harness.shown(cx, "settings-results"));

    harness.press(cx, "escape");
    assert!(!harness.shown(cx, "settings-results"));
    harness.assert_page(cx, "Appearance");

    harness.press(cx, "escape");
    assert!(!harness.open(cx));
}

#[gpui_kit::test]
fn escape_in_an_open_choice_menu_closes_only_the_menu(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.click(cx, "settings-tab-code");
    harness.click(cx, "settings-LineHeight");
    harness.press(cx, "down");
    harness.press(cx, "escape");
    assert!(harness.open(cx));
    harness.assert_page(cx, "Code");
    harness.press(cx, "escape");
    assert!(!harness.open(cx));
}

#[gpui_kit::test]
fn search_shows_working_options_from_every_page(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.search(cx, "word wrap");
    assert!(harness.shown(cx, "settings-row-WordWrap"));
    assert!(!harness.shown(cx, "settings-page-title"));
    assert!(!harness.shown(cx, "settings-row-ShowFooter"));

    // A shortcut found by name can be changed where it is.
    harness.press(cx, "escape");
    harness.search(cx, "find in file");
    assert!(harness.shown(cx, "sc-bind-FindInFile"));
    harness.click(cx, "sc-bind-FindInFile");
    harness.press(cx, FREE_KEYS);
    assert_eq!(
        harness.keys(cx, ShortcutActionId::FindInFile),
        "Mod+Shift+Y"
    );

    // The Find shortcut leads back to the field from there.
    harness.press(cx, FIND);
    harness.press(cx, "escape");
    harness.search(cx, "servers outside");
    harness.click(cx, "settings-ServersOutside");
    assert!(cx.update(|cx| preferences::servers_outside(cx)));

    harness.press(cx, FIND);
    harness.press(cx, "escape");
    harness.search(cx, "zzzz");
    harness.update(cx, |window, _| {
        assert_eq!(
            window.find("settings-no-results").label(),
            Some("No settings match “zzzz”")
        );
    });
    harness.press(cx, "escape");
    harness.assert_page(cx, "General");
}

#[gpui_kit::test]
fn a_changed_option_is_reset_alone_and_a_page_as_a_whole(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    assert!(!harness.shown(cx, "settings-reset-page"));
    harness.click(cx, "settings-RestoreSession");
    harness.click(cx, "settings-Oxygen-2");
    harness.update(cx, |window, cx| {
        assert!(!preferences::restore_session(&harness.storage));
        assert_eq!(preferences::oxygen(cx), OxygenMode::Always);
        assert_eq!(
            window.find("settings-reset-Oxygen").label(),
            Some("Reset Oxygen to Off")
        );
        assert_eq!(
            window.find("settings-reset-RestoreSession").label(),
            Some("Reset Reopen Terminals and files at launch to On")
        );
    });

    harness.click(cx, "settings-reset-Oxygen");
    assert!(!harness.shown(cx, "settings-reset-Oxygen"));
    assert!(harness.shown(cx, "settings-reset-RestoreSession"));
    assert_eq!(cx.update(|cx| preferences::oxygen(cx)), OxygenMode::Off);

    harness.click(cx, "settings-tab-appearance");
    harness.click(cx, "settings-Theme-1");
    harness.click(cx, "settings-tab-general");
    harness.click(cx, "settings-reset-page");
    assert!(!harness.shown(cx, "settings-reset-page"));
    harness.update(cx, |_, cx| {
        assert!(preferences::restore_session(&harness.storage));
        assert_eq!(
            OxideTheme::read(cx).appearance.theme_name,
            THEME_OXIDE_LIGHT,
            "another page keeps its changes"
        );
    });
}

#[gpui_kit::test]
fn the_appearance_page_works_from_the_keyboard(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.press(cx, "down right");
    let theme = |cx: &mut TestAppContext| {
        cx.update(|cx| OxideTheme::read(cx).appearance.theme_name.clone())
    };
    // The arrows move the choice, as in any group of radio buttons.
    harness.press(cx, "right");
    let first = theme(cx);
    harness.press(cx, "right");
    assert_ne!(theme(cx), first);
    harness.press(cx, "enter");

    // Tab leaves the group for the first font; Enter opens its panel.
    let mut reached = false;
    for _ in 0..6 {
        harness.press(cx, "tab");
        if harness.focused(cx, "settings-InterfaceFont") {
            reached = true;
            break;
        }
    }
    assert!(reached, "Tab must reach the interface font");
    harness.press(cx, "enter");
    assert!(harness.shown(cx, "settings-font-panel"));
    harness.press(cx, "down enter");
    harness.update(cx, |_, cx| {
        assert_ne!(OxideTheme::read(cx).appearance.fonts.ui, "Inter");
    });
    assert!(harness.shown(cx, "settings-font-panel"), "stays open");
    harness.click(cx, "settings-font-larger");
    harness.update(cx, |window, cx| {
        assert_eq!(OxideTheme::read(cx).appearance.typography.ui.size, 14);
        assert_eq!(window.find("settings-font-size").label(), Some("14 px"));
    });
    harness.press(cx, "escape");
    assert!(!harness.shown(cx, "settings-font-panel"));

    harness.click(cx, "settings-reset-page");
    harness.update(cx, |_, cx| {
        assert_eq!(OxideTheme::read(cx).appearance, Appearance::default());
        assert_eq!(Appearance::default().theme_name, THEME_OXIDE_DARK);
    });
}

#[gpui_kit::test]
fn appearance_leads_to_the_other_fonts(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    for (button, page) in [
        ("settings-to-terminal-font", "Terminal"),
        ("settings-to-editor-font", "Code"),
    ] {
        harness.click(cx, "settings-tab-appearance");
        harness.click(cx, button);
        harness.assert_page(cx, page);
    }
}

#[gpui_kit::test]
fn the_auto_save_delay_shows_only_with_saving_after_a_pause(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.click(cx, "settings-tab-code");
    assert!(!harness.shown(cx, "settings-row-AutoSaveDelay"));
    harness.click(cx, "settings-AutoSave-1");
    harness.update(cx, |_, _| {
        assert_eq!(
            preferences::code_editor(&harness.storage).auto_save,
            preferences::AutoSaveOption::AfterDelay
        );
    });
    assert!(harness.shown(cx, "settings-row-AutoSaveDelay"));
    harness.click(cx, "settings-reset-AutoSave");
    assert!(!harness.shown(cx, "settings-row-AutoSaveDelay"));

    // Search finds it all the same, under the name it had.
    harness.search(cx, "auto save");
    assert!(harness.shown(cx, "settings-row-AutoSaveDelay"));
}

#[gpui_kit::test]
fn oxygen_and_outside_servers_agree_with_the_footer(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.click(cx, "settings-Oxygen-1");
    harness.update(cx, |window, _| {
        assert_eq!(
            window.find("footer-oxygen").label(),
            Some("Oxygen: While working")
        );
    });
    harness.click(cx, "footer-oxygen");
    harness.click(cx, "footer-oxygen-mode-always");
    harness.update(cx, |window, _| {
        assert_eq!(window.find("settings-Oxygen-2").checked(), Some(true));
    });

    // With the Footer hidden the switch still works.
    harness.click(cx, "settings-ShowFooter");
    assert!(!harness.shown(cx, "workspace-footer"));
    harness.click(cx, "settings-ServersOutside");
    assert!(cx.update(|cx| preferences::servers_outside(cx)));
}

#[gpui_kit::test]
fn settings_say_when_the_computer_cannot_be_kept_awake(cx: &mut TestAppContext) {
    let harness = harness_with(cx, 1280., 800., false);
    harness.press(cx, OPEN_SETTINGS);
    harness.update(cx, |window, _| {
        assert_eq!(
            window.find("settings-note-Oxygen").label(),
            Some("This computer can't be kept awake.")
        );
    });
    // The choice is still kept, as in the Footer.
    harness.click(cx, "settings-Oxygen-2");
    assert_eq!(cx.update(|cx| preferences::oxygen(cx)), OxygenMode::Always);
}

#[gpui_kit::test]
fn shortcuts_are_recorded_reset_and_refused_from_the_keyboard(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.click(cx, "settings-tab-shortcuts");
    const ROW: &str = "sc-bind-FocusNextRegion";
    let id = ShortcutActionId::FocusNextRegion;
    let mut reached = false;
    harness.press(cx, "right tab");
    for _ in 0..12 {
        if harness.focused(cx, ROW) {
            reached = true;
            break;
        }
        harness.press(cx, "down");
    }
    assert!(reached, "the arrows must reach {ROW}");

    // Esc only ends the recording.
    harness.press(cx, "enter escape");
    assert!(harness.open(cx));
    harness.assert_focused(cx, ROW);
    assert_eq!(harness.keys(cx, id), "F6");

    // Keys in use name the action that has them and are not saved.
    harness.press(cx, "enter");
    harness.press(cx, OPEN_SETTINGS);
    assert!(harness.open(cx));
    harness.update(cx, |window, _| {
        let error = window.find("settings-shortcut-error");
        assert!(
            error.label().unwrap().contains("Open Settings"),
            "{:?}",
            error.label()
        );
    });
    assert_eq!(harness.keys(cx, id), "F6");

    harness.press(cx, FREE_KEYS);
    assert_eq!(harness.keys(cx, id), "Mod+Shift+Y");
    harness.assert_focused(cx, ROW);

    // The reset button comes right before the keys and gives the focus back to them.
    harness.press(cx, "shift-tab");
    harness.assert_focused(cx, "sc-reset-FocusNextRegion");
    harness.press(cx, "enter");
    assert_eq!(harness.keys(cx, id), "F6");
    harness.assert_focused(cx, ROW);

    harness.press(cx, "enter backspace");
    assert_eq!(harness.keys(cx, id), "");
    harness.click(cx, "settings-reset-page");
    assert_eq!(harness.keys(cx, id), "F6");
}

#[gpui_kit::test]
fn the_message_on_keys_in_use_is_in_view(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.click(cx, "settings-tab-shortcuts");
    // The last row on screen, half below the edge.
    harness.click(cx, "sc-bind-ToggleTools");
    harness.press(cx, OPEN_SETTINGS);
    harness.update(cx, |window, _| {
        let content = window.find("settings-content").bounds();
        let error = window.find("settings-shortcut-error").bounds();
        assert!(error.bottom() <= content.bottom(), "{error:?} {content:?}");
    });
}

#[gpui_kit::test]
fn numbered_shortcuts_open_into_nine_rows(cx: &mut TestAppContext) {
    let harness = harness_sized(cx, 1280., 1400.);
    harness.press(cx, OPEN_SETTINGS);
    harness.click(cx, "settings-tab-shortcuts");
    assert!(harness.shown(cx, "settings-range-FileTabs"));

    // The category filter leaves out the other groups.
    harness.click(cx, "settings-shortcut-filter-2");
    assert!(!harness.shown(cx, "settings-range-FileTabs"));

    assert!(!harness.shown(cx, "sc-bind-SelectTerminal3"));
    harness.click(cx, "settings-range-Terminals");
    assert!(harness.shown(cx, "sc-bind-SelectTerminal9"));
    assert!(!harness.shown(cx, "settings-range-changed-Terminals"));

    harness.click(cx, "sc-bind-SelectTerminal3");
    harness.press(cx, FREE_KEYS);
    assert_eq!(
        harness.keys(cx, ShortcutActionId::SelectTerminal3),
        "Mod+Shift+Y"
    );
    harness.click(cx, "settings-range-Terminals");
    assert!(!harness.shown(cx, "sc-bind-SelectTerminal3"));
    assert!(harness.shown(cx, "settings-range-changed-Terminals"));
}

#[gpui_kit::test]
fn opening_a_surface_or_a_terminal_closes_settings(cx: &mut TestAppContext) {
    let harness = harness(cx);
    let pull_requests = if cfg!(target_os = "macos") {
        "cmd-shift-g"
    } else {
        "ctrl-shift-g"
    };
    harness.press(cx, OPEN_SETTINGS);
    harness.press(cx, pull_requests);
    assert!(!harness.open(cx));
    assert!(harness.shown(cx, "prs-surface"));

    // Not by its keys: on Linux and Windows, debug builds of `gpui-component` take `ctrl-shift-i`
    // for their inspector.
    harness.press(cx, OPEN_SETTINGS);
    harness.update(cx, |window, cx| {
        window.dispatch_action(Box::new(oxide_ui::shortcuts::OpenIssues), cx);
    });
    assert!(!harness.open(cx));
    assert!(harness.shown(cx, "issues-surface"));

    harness.press(cx, OPEN_SETTINGS);
    harness.update(cx, |_, cx| {
        let model = harness.shell.read(cx).model().clone();
        model.update(cx, |model, cx| model.open_terminal(None, cx));
    });
    assert!(!harness.open(cx));
}

#[gpui_kit::test]
fn the_palette_has_one_entry_for_each_page(cx: &mut TestAppContext) {
    let harness = harness(cx);
    for (_, name) in PAGES {
        harness.press(cx, PALETTE);
        cx.simulate_input(harness.handle, &format!("Settings: {name}"));
        harness.press(cx, "enter");
        harness.assert_page(cx, name);
    }
}

#[gpui_kit::test]
fn a_new_language_server_is_confirmed_or_cancelled(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.click(cx, "settings-tab-languages");
    assert!(!harness.shown(cx, "settings-lsp-save"));
    harness.click(cx, "settings-lsp-add");
    assert!(harness.shown(cx, "settings-lsp-save"));
    harness.click(cx, "settings-lsp-cancel");
    assert!(!harness.shown(cx, "settings-lsp-save"));
    harness.assert_focused(cx, "settings-lsp-add");
}

const MOVEMENTS: [&str; 4] = [
    "settings-CursorMovement-0",
    "settings-CursorMovement-1",
    "settings-CursorMovement-2",
    "settings-CursorMovement-3",
];

impl Harness {
    /// Checks that *Cursor movement* shows, names and stores the choice `checked`.
    #[track_caller]
    fn assert_cursor_movement(&self, cx: &mut TestAppContext, checked: usize) {
        self.update(cx, |window, cx| {
            for (index, id) in MOVEMENTS.into_iter().enumerate() {
                let radio = window.find(id);
                assert_eq!(radio.role(), Some(gpui_kit::Role::RadioButton), "{id}");
                assert_eq!(radio.label(), Some(CursorMovement::ALL[index].label()));
                assert_eq!(radio.checked(), Some(index == checked), "{id}");
            }
            assert_eq!(cursor_movement(cx), CursorMovement::ALL[checked]);
        });
    }
}

#[gpui_kit::test]
fn cursor_movement_lists_its_four_choices_each_with_its_explanation(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.click(cx, "settings-tab-terminal");
    harness.assert_cursor_movement(cx, 1);
    harness.update(cx, |window, _| {
        let explanations = [
            "Goes straight to the next position.",
            "Slides on every move, like VS Code's editor.",
            "Stretches towards where it is going.",
            "Instant while you type, slides on longer moves.",
        ];
        let mut above = px(0.0);
        for (index, explanation) in explanations.into_iter().enumerate() {
            let choice = window.find(MOVEMENTS[index]).bounds();
            assert!(
                choice.top() >= above,
                "choice {index} is below the one before"
            );
            above = choice.bottom();
            let id: &'static str =
                Box::leak(format!("settings-explanation-CursorMovement-{index}").into_boxed_str());
            let shown = window.find(id);
            assert_eq!(shown.label(), Some(explanation));
            assert!(
                shown.bounds().top() >= choice.top(),
                "inside choice {index}"
            );
            assert!(
                shown.bounds().bottom() <= choice.bottom(),
                "inside choice {index}"
            );
        }
    });
}

#[gpui_kit::test]
fn cursor_movement_is_changed_from_the_keyboard_and_reset(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    harness.press(cx, "down down down right");
    harness.assert_page(cx, "Terminal");

    // Tab reaches the chosen choice, the group's one stop; the arrows change it.
    let mut reached = false;
    for _ in 0..10 {
        if harness.focused(cx, MOVEMENTS[1]) {
            reached = true;
            break;
        }
        harness.press(cx, "tab");
    }
    assert!(reached, "Tab reaches Cursor movement");
    harness.press(cx, "up");
    harness.assert_cursor_movement(cx, 0);
    harness.assert_focused(cx, MOVEMENTS[0]);
    for (chosen, stored) in [(1, "smooth"), (2, "elastic"), (3, "snappy")] {
        harness.press(cx, "down");
        harness.assert_cursor_movement(cx, chosen);
        harness.assert_focused(cx, MOVEMENTS[chosen]);
        assert_eq!(
            harness.storage.read_value(keys::CURSOR_MOVEMENT),
            Some(serde_json::json!(stored))
        );
    }

    harness.update(cx, |window, _| {
        assert_eq!(
            window.find("settings-reset-CursorMovement").label(),
            Some("Reset Cursor movement to Smooth")
        );
    });
    harness.click(cx, "settings-reset-CursorMovement");
    harness.assert_cursor_movement(cx, 1);
    assert!(!harness.shown(cx, "settings-reset-CursorMovement"));

    harness.click(cx, MOVEMENTS[2]);
    harness.click(cx, "settings-reset-page");
    harness.assert_cursor_movement(cx, 1);
    assert!(!harness.shown(cx, "settings-reset-page"));
}

#[gpui_kit::test]
fn search_finds_cursor_movement_and_changes_it_there(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.press(cx, OPEN_SETTINGS);
    for word in ["cursor", "animation", "smooth"] {
        harness.search(cx, word);
        assert!(harness.shown(cx, "settings-row-CursorMovement"), "{word}");
        harness.press(cx, "escape");
    }
    harness.search(cx, "animation");
    harness.click(cx, MOVEMENTS[0]);
    harness.assert_cursor_movement(cx, 0);
}

#[gpui_kit::test]
fn focus_mode_can_be_rebound_and_restores_the_panels(cx: &mut TestAppContext) {
    let h = harness_sized(cx, 1280., 1050.);
    let default = if cfg!(target_os = "macos") {
        "cmd-shift-m"
    } else {
        "ctrl-shift-m"
    };
    h.click(cx, "titlebar-toggle-dock");
    h.click(cx, "dock-tab-prs");
    h.press(cx, default);
    assert!(!h.shown(cx, "workspace-sidebar"));
    assert!(!h.shown(cx, "workspace-tools-dock"));
    assert!(preferences::sidebar_visible(&h.storage));
    h.press(cx, default);
    assert!(h.shown(cx, "workspace-sidebar"));
    assert!(h.shown(cx, "prs-surface"));

    h.press(cx, OPEN_SETTINGS);
    h.click(cx, "settings-tab-shortcuts");
    h.click(cx, "sc-bind-ToggleFocusMode");
    h.press(cx, FREE_KEYS);
    assert_eq!(h.keys(cx, ShortcutActionId::ToggleFocusMode), "Mod+Shift+Y");
    h.press(cx, "escape");
    h.press(cx, default);
    assert!(h.shown(cx, "workspace-sidebar"));
    h.press(cx, FREE_KEYS);
    assert!(!h.shown(cx, "workspace-sidebar"));
    assert!(!h.shown(cx, "workspace-tools-dock"));
    h.click(cx, "titlebar-toggle-sidebar");
    assert!(h.shown(cx, "workspace-sidebar"));
    assert!(!h.shown(cx, "workspace-tools-dock"));

    h.press(cx, FREE_KEYS);
    h.click(cx, "titlebar-toggle-dock");
    assert!(!h.shown(cx, "workspace-sidebar"));
    assert!(h.shown(cx, "prs-surface"));
}

#[gpui_kit::test]
fn compact_panel_buttons_reveal_the_requested_side(cx: &mut TestAppContext) {
    let h = harness_sized(cx, 900., 800.);
    for _ in 0..2 {
        h.click(cx, "titlebar-toggle-dock");
        assert!(!h.shown(cx, "workspace-sidebar"));
        assert!(h.shown(cx, "workspace-tools-dock"));
        h.click(cx, "titlebar-toggle-sidebar");
        assert!(h.shown(cx, "workspace-sidebar"));
        assert!(!h.shown(cx, "workspace-tools-dock"));
    }
    assert!(preferences::sidebar_visible(&h.storage));
}

impl Harness {
    fn move_pointer(&self, cx: &mut TestAppContext, x: f32, y: f32) {
        self.update(cx, |window, cx| {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                    position: gpui_kit::point(px(x), px(y)),
                    pressed_button: None,
                    modifiers: Default::default(),
                }),
                cx,
            );
        });
    }

    fn advance(&self, cx: &mut TestAppContext, ms: u64) {
        cx.executor()
            .advance_clock(std::time::Duration::from_millis(ms));
        self.update(cx, |_, _| {});
    }
}

#[gpui_kit::test]
fn hover_previews_leave_focus_mode_and_terminal_bounds_intact(cx: &mut TestAppContext) {
    let h = harness(cx);
    let focus = if cfg!(target_os = "macos") {
        "cmd-shift-m"
    } else {
        "ctrl-shift-m"
    };
    h.press(cx, focus);
    let centre = h.update(cx, |w, _| w.find("workspace-centre").bounds());
    h.move_pointer(cx, 2., 200.);
    h.advance(cx, 100);
    assert!(!h.shown(cx, "workspace-sidebar"));
    h.move_pointer(cx, 500., 200.);
    h.advance(cx, 200);
    assert!(!h.shown(cx, "workspace-sidebar"));
    h.move_pointer(cx, 2., 200.);
    h.advance(cx, 150);
    h.advance(cx, 90);
    h.update(cx, |w, _| {
        let moving = w.find("panel-preview").bounds();
        assert!(moving.left() < centre.left() && moving.right() > centre.left());
    });
    h.advance(cx, 90);
    assert!(h.shown(cx, "workspace-sidebar"));
    assert!(h.shown(cx, "workspace-footer"));
    h.update(cx, |w, cx| {
        assert_eq!(w.find("workspace-centre").bounds(), centre);
        assert_eq!(w.find("panel-preview").bounds().left(), centre.left());
        let terminal = h.shell.read(cx).active_terminal_view(cx).unwrap();
        assert!(terminal.read(cx).has_input_focus(w, cx));
    });
    h.move_pointer(cx, 600., 300.);
    h.advance(cx, 200);
    h.move_pointer(cx, 140., 300.);
    h.advance(cx, 500);
    assert!(h.shown(cx, "workspace-sidebar"));
    h.move_pointer(cx, 600., 300.);
    h.advance(cx, 300);
    h.advance(cx, 151);
    assert!(!h.shown(cx, "workspace-sidebar"));

    h.move_pointer(cx, 1278., 300.);
    h.advance(cx, 151);
    h.advance(cx, 181);
    h.click(cx, "dock-tab-prs");
    assert!(h.shown(cx, "prs-surface"));
    assert!(h.shown(cx, "panel-preview"));
    h.update(cx, |w, _| {
        assert_eq!(w.find("workspace-centre").bounds(), centre)
    });
    h.press(cx, focus);
    assert!(h.shown(cx, "workspace-sidebar"));
    assert!(!h.shown(cx, "workspace-tools-dock"));
    assert!(preferences::sidebar_visible(&h.storage));
}

#[gpui_kit::test]
fn hover_settings_are_independent_and_the_titlebar_pins_a_preview(cx: &mut TestAppContext) {
    let h = harness_sized(cx, 1280., 1200.);
    h.click(cx, "titlebar-toggle-sidebar");
    h.press(cx, OPEN_SETTINGS);
    h.click(cx, "settings-HoverSidebar");
    let stored = h
        .storage
        .read::<preferences::PanelHover>(keys::PANEL_HOVER)
        .unwrap();
    assert!(!stored.sidebar && stored.dock);
    h.press(cx, "escape");
    h.move_pointer(cx, 1., 400.);
    h.advance(cx, 400);
    assert!(!h.shown(cx, "workspace-sidebar"));
    h.move_pointer(cx, 1279., 10.);
    h.advance(cx, 400);
    assert!(!h.shown(cx, "workspace-tools-dock"));
    h.move_pointer(cx, 1279., 400.);
    h.advance(cx, 151);
    h.advance(cx, 181);
    assert!(h.shown(cx, "panel-preview"));
    h.click(cx, "titlebar-toggle-dock");
    h.move_pointer(cx, 555., 400.);
    h.advance(cx, 600);
    assert!(h.shown(cx, "workspace-tools-dock"));
    assert!(!h.shown(cx, "panel-preview"));
    assert!(!preferences::sidebar_visible(&h.storage));
    h.click(cx, "titlebar-toggle-dock");
    h.press(cx, OPEN_SETTINGS);
    h.click(cx, "settings-HoverDock");
    h.press(cx, "escape");
    h.move_pointer(cx, 1279., 400.);
    h.advance(cx, 400);
    assert!(!h.shown(cx, "workspace-tools-dock"));
}

#[gpui_kit::test]
fn hover_respects_reduced_motion_drags_and_sidebar_menus(cx: &mut TestAppContext) {
    let h = harness(cx);
    cx.update(|cx| cx.set_reduce_motion(true));
    h.click(cx, "titlebar-toggle-sidebar");
    h.update(cx, |w, cx| {
        w.dispatch_event(
            gpui_kit::PlatformInput::MouseMove(gpui_kit::MouseMoveEvent {
                position: gpui_kit::point(px(1.), px(200.)),
                pressed_button: Some(gpui_kit::MouseButton::Left),
                modifiers: Default::default(),
            }),
            cx,
        );
    });
    h.advance(cx, 500);
    assert!(!h.shown(cx, "workspace-sidebar"));
    h.move_pointer(cx, 2., 200.);
    h.advance(cx, 150);
    h.update(cx, |w, cx| {
        assert_eq!(w.find("panel-preview").bounds().left(), px(0.));
        w.right_click(("sidebar-terminal", 1u32), cx);
    });
    h.move_pointer(cx, 505., 300.);
    h.advance(cx, 500);
    h.update(cx, |w, _| {
        assert!(w.try_find(("ctx-term-rename", 1u32)).is_some())
    });
    h.press(cx, "escape");
    h.advance(cx, 300);
    assert!(!h.shown(cx, "workspace-sidebar"));

    h.move_pointer(cx, 2., 200.);
    h.advance(cx, 150);
    h.update(cx, |w, cx| {
        h.shell.update(cx, |s, cx| s.start_rename_tab(1, w, cx));
    });
    h.move_pointer(cx, 600., 300.);
    h.advance(cx, 500);
    assert!(h.shown(cx, "terminal-rename-input"));
    h.press(cx, "escape");
    h.advance(cx, 300);
    assert!(!h.shown(cx, "workspace-sidebar"));
}

#[gpui_kit::test]
fn hover_switches_edges_reverses_dismissal_and_closes_on_window_exit(cx: &mut TestAppContext) {
    let h = harness(cx);
    h.click(cx, "titlebar-toggle-sidebar");
    let exit = |cx: &mut TestAppContext| {
        h.update(cx, |window, cx| {
            window.dispatch_event(
                gpui_kit::PlatformInput::MouseExited(gpui_kit::MouseExitEvent {
                    position: gpui_kit::point(px(-1.), px(300.)),
                    pressed_button: None,
                    modifiers: Default::default(),
                }),
                cx,
            );
        });
    };

    // Outside the six-pixel strip and a brief pass through it must both be inert.
    h.move_pointer(cx, 7., 300.);
    h.advance(cx, 500);
    assert!(!h.shown(cx, "panel-preview"));
    h.move_pointer(cx, 1., 300.);
    h.advance(cx, 100);
    exit(cx);
    h.advance(cx, 500);
    assert!(!h.shown(cx, "panel-preview"));

    h.move_pointer(cx, 1., 300.);
    h.advance(cx, 150);
    h.advance(cx, 180);
    assert!(h.shown(cx, "workspace-sidebar"));
    h.move_pointer(cx, 1279., 300.);
    h.advance(cx, 150);
    h.advance(cx, 180);
    assert!(!h.shown(cx, "workspace-sidebar"));
    assert!(h.shown(cx, "workspace-tools-dock"));

    h.move_pointer(cx, 600., 300.);
    h.advance(cx, 300);
    h.advance(cx, 75);
    let closing = h.update(cx, |w, _| w.find("panel-preview").bounds());
    assert!(closing.right() > px(1280.) && closing.left() < px(1280.));
    h.move_pointer(cx, 1278., 300.);
    h.advance(cx, 180);
    h.update(cx, |w, _| {
        assert_eq!(w.find("panel-preview").bounds().right(), px(1280.))
    });
    exit(cx);
    h.advance(cx, 300);
    h.advance(cx, 150);
    assert!(!h.shown(cx, "panel-preview"));
    assert!(!preferences::sidebar_visible(&h.storage));
}

#[gpui_kit::test]
fn hover_in_a_compact_window_preserves_the_pinned_panel_and_settings_cancel_it(
    cx: &mut TestAppContext,
) {
    let h = harness_sized(cx, 900., 800.);
    h.click(cx, "titlebar-toggle-dock");
    let dock = h.update(cx, |w, _| w.find("workspace-tools-dock").bounds());
    h.move_pointer(cx, 1., 450.);
    h.advance(cx, 150);
    h.advance(cx, 180);
    assert!(h.shown(cx, "workspace-sidebar"));
    h.update(cx, |w, _| {
        assert_eq!(w.find("workspace-tools-dock").bounds(), dock)
    });
    h.press(cx, OPEN_SETTINGS);
    h.move_pointer(cx, 1., 450.);
    h.advance(cx, 600);
    assert!(!h.shown(cx, "panel-preview"));
    h.press(cx, "escape");
    assert!(!h.shown(cx, "workspace-sidebar"));
    assert!(h.shown(cx, "workspace-tools-dock"));
    assert!(preferences::sidebar_visible(&h.storage));
}

#[test]
fn focus_mode_uses_command_on_macos_and_control_on_windows_and_linux() {
    let id = ShortcutActionId::ToggleFocusMode;
    let defaults = ShortcutsGlobal::from_overrides(Default::default());
    let custom = ShortcutsGlobal::from_overrides([(id, "Mod+Shift+Y".into())].into());
    for (is_mac, default_key, custom_key) in [
        (true, "cmd-shift-m", "cmd-shift-y"),
        (false, "ctrl-shift-m", "ctrl-shift-y"),
    ] {
        let default_key = gpui_kit::Keystroke::parse(default_key).unwrap();
        let custom_key = gpui_kit::Keystroke::parse(custom_key).unwrap();
        let original = defaults.parsed_binding(id).unwrap();
        let rebound = custom.parsed_binding(id).unwrap();
        assert!(original.matches_keystroke(&default_key, is_mac));
        assert!(!original.is_terminal_conflict(is_mac));
        assert!(!rebound.matches_keystroke(&default_key, is_mac));
        assert!(rebound.matches_keystroke(&custom_key, is_mac));
        assert!(!rebound.is_terminal_conflict(is_mac));
        assert!(
            !defaults
                .parsed()
                .iter()
                .any(|(other, binding)| { *other != id && binding.same_on_os(original, is_mac) })
        );
    }
}
