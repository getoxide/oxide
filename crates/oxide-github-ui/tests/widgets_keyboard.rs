//! UI integration tests of the GitHub-only widgets, driven by the keyboard. Flows that cross a
//! capability (the Surfaces inside the shell's right dock) stay in `oxide-app`'s tests.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
    TestAppContext, Window, WindowBounds, WindowOptions, div, px, size,
};
use oxide_core::Core;
use oxide_ui::storage::UiStorage;

fn init_app(core: &Arc<Core>, storage: UiStorage, cx: &mut gpui_kit::App) {
    oxide_ui::init(core, storage, |_| false, cx);
    oxide_github_ui::init(cx);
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
    use oxide_github_ui::widgets::split_button::{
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
fn people_picker_popover_keyboard_arrow_and_enter_activation(cx: &mut TestAppContext) {
    use std::cell::RefCell;

    use gpui_kit::component::input::InputState;
    use gpui_kit::{FocusHandle, InteractiveElement as _};
    use oxide_core::{PullRequestCandidates, PullRequestLabel};
    use oxide_github_ui::widgets::people::{PeopleCardProps, render_people_card};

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
                        target: None,
                        editable: true,
                        busy: false,
                        converting_to_draft: false,
                        assigning_self: false,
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
                repository: "acme/app".to_string(),
                viewer: "me".to_string(),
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
fn markdown_editor_preserves_undo_across_failed_submit_and_guards_duplicate_submit(
    cx: &mut TestAppContext,
) {
    use gpui_kit::component::Root;
    use gpui_kit::component::input::TextareaState;
    use oxide_github_ui::widgets::markdown_editor::{MarkdownEditorProps, render_markdown_editor};
    use oxide_ui::widgets::markdown::MarkdownContext;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct EditorHost {
        textarea: Entity<TextareaState>,
        preview: bool,
        disabled: bool,
        submit_count: usize,
    }

    impl Render for EditorHost {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity_preview = cx.entity();
            let entity_submit = cx.entity();
            let md = MarkdownContext {
                project_id: None,
                repo_slug: None,
                signed_images: &[],
                text_views: None,
                on_link_click: None,
            };
            div().size_full().p_4().child(render_markdown_editor(
                MarkdownEditorProps {
                    id_prefix: "test-md",
                    label: "Comment",
                    textarea: &self.textarea,
                    preview_active: self.preview,
                    disabled: self.disabled,
                    md,
                    on_toggle_preview: Arc::new(move |preview, _, cx| {
                        entity_preview.update(cx, |this, cx| {
                            this.preview = preview;
                            cx.notify();
                        });
                    }),
                    on_submit: Some(Arc::new(move |_, cx| {
                        entity_submit.update(cx, |this, cx| {
                            this.submit_count += 1;
                            this.disabled = true;
                            cx.notify();
                        });
                    })),
                },
                cx,
            ))
        }
    }

    let view_slot: Rc<RefCell<Option<Entity<EditorHost>>>> = Rc::new(RefCell::new(None));
    let view_slot_init = Rc::clone(&view_slot);
    let (handle, _) = open_test_window(cx, 700.0, 400.0, move |window, cx| {
        let textarea = cx.new(|cx| TextareaState::new(window, cx));
        let view = cx.new(|_| EditorHost {
            textarea,
            preview: false,
            disabled: false,
            submit_count: 0,
        });
        *view_slot_init.borrow_mut() = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let view = view_slot.borrow().clone().expect("editor host");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let ta = view.read(cx).textarea.clone();
        ta.update(cx, |s, cx| s.focus(window, cx));
        window.render_frame(cx);
    })
    .expect("focus textarea");

    cx.simulate_keystrokes(handle, "first");
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(600));
    cx.run_until_parked();
    cx.simulate_keystrokes(handle, "second");
    cx.run_until_parked();

    cx.update_window(handle, |_, _, cx| {
        assert_eq!(view.read(cx).textarea.read(cx).value(), "firstsecond");
    })
    .expect("typed text");

    let mod_enter = if cfg!(target_os = "macos") {
        "cmd-enter"
    } else {
        "ctrl-enter"
    };
    let mod_redo = if cfg!(target_os = "macos") {
        "cmd-shift-z"
    } else {
        "ctrl-y"
    };

    // First submit enters disabled/submitting state.
    cx.simulate_keystrokes(handle, mod_enter);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).submit_count, 1);
        assert!(view.read(cx).disabled);
    })
    .expect("first submit recorded");

    // Duplicate submit while in flight is blocked.
    cx.simulate_keystrokes(handle, mod_enter);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).submit_count,
            1,
            "duplicate Mod+Enter submit while disabled must be ignored"
        );
    })
    .expect("duplicate submit blocked");

    // Simulate submission failure: re-enable editor without touching textarea.
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |this, cx| {
            this.disabled = false;
            cx.notify();
        });
        window.render_frame(cx);
    })
    .expect("re-enable after failed submit");

    let mod_undo = if cfg!(target_os = "macos") {
        "cmd-z"
    } else {
        "ctrl-z"
    };
    // Undo must still reverse the prior edit made before submission, and Redo must restore it.
    cx.simulate_keystrokes(handle, mod_undo);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let value = view.read(cx).textarea.read(cx).value();
        assert_ne!(
            value, "firstsecond",
            "Undo after failed submit must still revert prior edits (got {value:?})"
        );
    })
    .expect("undo preserved");

    cx.simulate_keystrokes(handle, mod_redo);
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).textarea.read(cx).value(),
            "firstsecond",
            "Redo after failed submit must restore prior edits"
        );
    })
    .expect("redo preserved");
}

#[gpui_kit::test]
fn markdown_editor_write_preview_toggle_group_switches_and_exposes_a11y_label(
    cx: &mut TestAppContext,
) {
    use gpui_kit::InteractiveElement as _;
    use gpui_kit::VisualContext as _;
    use gpui_kit::component::Root;
    use gpui_kit::component::input::TextareaState;
    use oxide_github_ui::widgets::markdown_editor::{MarkdownEditorProps, render_markdown_editor};
    use oxide_ui::widgets::markdown::MarkdownContext;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct ToggleHost {
        root_focus: gpui_kit::FocusHandle,
        textarea: Entity<TextareaState>,
        preview: bool,
    }

    impl Render for ToggleHost {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let entity = cx.entity();
            let md = MarkdownContext {
                project_id: None,
                repo_slug: None,
                signed_images: &[],
                text_views: None,
                on_link_click: None,
            };
            div()
                .size_full()
                .p_4()
                .track_focus(&self.root_focus)
                .child(render_markdown_editor(
                    MarkdownEditorProps {
                        id_prefix: "test-tg",
                        label: "Comment",
                        textarea: &self.textarea,
                        preview_active: self.preview,
                        disabled: false,
                        md,
                        on_toggle_preview: Arc::new(move |preview, _, cx| {
                            entity.update(cx, |this, cx| {
                                this.preview = preview;
                                cx.notify();
                            });
                        }),
                        on_submit: None,
                    },
                    cx,
                ))
        }
    }

    let view_slot: Rc<RefCell<Option<Entity<ToggleHost>>>> = Rc::new(RefCell::new(None));
    let view_slot_init = Rc::clone(&view_slot);
    let (_, visual_cx) = cx.add_window_view(move |window, cx| {
        let textarea = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx);
            state.set_value("**hello**", window, cx);
            state
        });
        let view = cx.new(|cx| ToggleHost {
            root_focus: cx.focus_handle(),
            textarea,
            preview: false,
        });
        *view_slot_init.borrow_mut() = Some(view.clone());
        Root::new(view, window, cx)
    });
    let view = view_slot.borrow().clone().expect("toggle host");
    let handle = visual_cx.window_handle();

    visual_cx.simulate_accessibility_activation();
    visual_cx.update(|window, cx| {
        window.render_frame(cx);
        let write_btn = window.find("test-tg-tab-write");
        assert!(
            write_btn
                .path()
                .iter()
                .any(|id| format!("{id:?}").contains("test-tg-mode-toggle")),
            "Write toggle must live inside test-tg-mode-toggle ToggleGroup"
        );
        let tree = window
            .debug_a11y_tree_json()
            .expect("accessibility tree captured");
        assert!(
            tree.contains("\"Toolbar\"") && tree.contains("\"Markdown editor mode\""),
            "ToggleGroup must expose Toolbar role and accessibility label: {tree}"
        );
        assert!(window.try_find("test-tg-preview-box").is_none());
        let rf = view.read(cx).root_focus.clone();
        rf.focus(window, cx);
        window.render_frame(cx);
    });

    // Switch to Preview via keyboard (Tab to ToggleGroup single tab stop, Right to Preview, Enter).
    for _ in 0..8 {
        visual_cx.simulate_keystrokes("tab");
        let mut focused = false;
        visual_cx.update(|window, cx| {
            window.render_frame(cx);
            focused = window.find("test-tg-tab-write").focused() == Some(true);
        });
        if focused {
            break;
        }
    }
    visual_cx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("test-tg-tab-write").focused(), Some(true));
    });
    visual_cx.simulate_keystrokes("right");
    visual_cx.update(|window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("test-tg-tab-preview").focused(), Some(true));
    });
    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).preview);
        assert!(window.try_find("test-tg-preview-box").is_some());
    })
    .expect("switched to preview");

    // Switch back to Write via click.
    cx.update_window(handle, |_, window, cx| {
        window.click("test-tg-tab-write", cx);
        window.render_frame(cx);
    })
    .expect("click write toggle");
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!view.read(cx).preview);
        assert!(window.try_find("test-tg-preview-box").is_none());
    })
    .expect("switched back to write");
}

#[gpui_kit::test]
fn detail_tabs_has_single_tab_stop(cx: &mut TestAppContext) {
    use gpui_kit::InteractiveElement as _;
    use gpui_kit::component::Root;
    use gpui_kit::component::button::Button;
    use oxide_github_ui::widgets::detail_tabs::{DetailTab, DetailTabsProps, render_detail_tabs};
    use oxide_ui::assets::LucideIcon;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct TabsHost {
        tabs_focus: gpui_kit::FocusHandle,
        surface_focus: gpui_kit::FocusHandle,
        selected: usize,
    }

    impl Render for TabsHost {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let e_select = cx.entity();
            div()
                .size_full()
                .p_4()
                .track_focus(&self.surface_focus)
                .child(Button::new("before-tabs").label("Before"))
                .child(render_detail_tabs(
                    DetailTabsProps {
                        id: "test-detail-tabs",
                        tabs: vec![
                            DetailTab {
                                id: "tab-0",
                                icon_id: "tab-0-icon",
                                icon: LucideIcon::ListChecks,
                                label: "Overview",
                                count: None,
                            },
                            DetailTab {
                                id: "tab-1",
                                icon_id: "tab-1-icon",
                                icon: LucideIcon::BookMarked,
                                label: "Description",
                                count: None,
                            },
                        ],
                        selected: self.selected,
                        compact: false,
                        focus: self.tabs_focus.clone(),
                        surface_focus: self.surface_focus.clone(),
                        on_select: Rc::new(move |ix, cx| {
                            e_select.update(cx, |this, cx| {
                                this.selected = ix;
                                cx.notify();
                            });
                        }),
                        on_compact_change: Rc::new(|_, _| {}),
                    },
                    window,
                    cx,
                ))
                .child(Button::new("after-tabs").label("After"))
        }
    }

    let view_slot: Rc<RefCell<Option<Entity<TabsHost>>>> = Rc::new(RefCell::new(None));
    let view_slot_init = Rc::clone(&view_slot);
    let (handle, _) = open_test_window(cx, 700.0, 400.0, move |window, cx| {
        let view = cx.new(|cx| TabsHost {
            tabs_focus: cx.focus_handle().tab_stop(true),
            surface_focus: cx.focus_handle(),
            selected: 0,
        });
        *view_slot_init.borrow_mut() = Some(view.clone());
        cx.new(|cx| Root::new(view, window, cx))
    });
    let view = view_slot.borrow().clone().expect("tabs host");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let sf = view.read(cx).surface_focus.clone();
        sf.focus(window, cx);
        window.render_frame(cx);
    })
    .expect("focus surface");
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("before-tabs").focused(), Some(true));
    })
    .expect("focus before-tabs");

    // First Tab enters the outer detail tabs focus wrapper.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("test-detail-tabs").focused(), Some(true));
    })
    .expect("first Tab focuses outer detail tabs");

    // Right arrow switches tab on the outer focus wrapper.
    cx.simulate_keystrokes(handle, "right");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(view.read(cx).selected, 1);
    })
    .expect("Right arrow selects second tab");

    // Next Tab must jump directly to after-tabs with no redundant inner tab stop.
    cx.simulate_keystrokes(handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("after-tabs").focused(),
            Some(true),
            "Tab from test-detail-tabs must land directly on after-tabs without an inner tab stop"
        );
    })
    .expect("single tab stop verified");
}

#[gpui_kit::test]
fn timeline_cards_contain_text_selection(cx: &mut TestAppContext) {
    use gpui_kit::base::TextSelectionLayer;
    use gpui_kit::{Modifiers, MouseButton};
    use oxide_core::{TimelineComment, TimelineItem};
    use oxide_github_ui::widgets::timeline::{
        TimelineCallbacks, TimelineItemProps, render_timeline_item,
    };
    use oxide_ui::widgets::markdown::MarkdownViewCache;
    use std::collections::HashSet;

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    let storage = UiStorage::in_memory();
    cx.update(|cx| init_app(&core, storage, cx));

    struct TimelineHost {
        items: Vec<TimelineItem>,
        collapsed: HashSet<String>,
        text_views: Rc<RefCell<MarkdownViewCache>>,
        callbacks: TimelineCallbacks,
    }

    impl Render for TimelineHost {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let props = TimelineItemProps {
                id_prefix: "test-tl",
                target: None,
                repo_slug: None,
                root_author: "alice",
                viewer: "bob",
                signed_images: &[],
                text_views: Some(Rc::clone(&self.text_views)),
                editing_comment: None,
                collapsed_comments: &self.collapsed,
                submitting: false,
                callbacks: &self.callbacks,
            };
            let total = self.items.len();
            let rows: Vec<_> = self
                .items
                .iter()
                .enumerate()
                .map(|(idx, item)| render_timeline_item(idx, total, item, &props, cx))
                .collect();
            div()
                .size_full()
                .p_4()
                .child(TextSelectionLayer)
                .children(rows)
        }
    }

    let (_, window) = cx.add_window_view(|_, _| TimelineHost {
        items: vec![
            TimelineItem::Comment(TimelineComment {
                id: "c1".to_string(),
                author: "alice".to_string(),
                body: "Alpha comment unique text".to_string(),
                created_at: "2026-01-01T00:00:00Z".to_string(),
                reactions: None,
            }),
            TimelineItem::Comment(TimelineComment {
                id: "c2".to_string(),
                author: "bob".to_string(),
                body: "Beta comment forbidden text".to_string(),
                created_at: "2026-01-01T00:01:00Z".to_string(),
                reactions: None,
            }),
        ],
        collapsed: HashSet::new(),
        text_views: Rc::new(RefCell::new(MarkdownViewCache::default())),
        callbacks: TimelineCallbacks {
            on_toggle_reaction: Arc::new(|_, _, _, _| {}),
            on_start_edit_comment: Arc::new(|_, _, _, _| {}),
            on_save_edit_comment: Arc::new(|_, _, _| {}),
            on_cancel_edit_comment: Arc::new(|_| {}),
            on_toggle_edit_preview: Arc::new(|_, _, _| {}),
            on_delete_comment: Arc::new(|_, _| {}),
            on_toggle_comment_collapse: Arc::new(|_, _, _| {}),
            on_open_reference: Arc::new(|_, _, _| {}),
        },
    });

    let mut first_bounds = Bounds::default();
    let mut second_bounds = Bounds::default();
    window.update(|window, cx| {
        window.render_frame(cx);
        first_bounds = window.find("test-tl-body-0").bounds();
        second_bounds = window.find("test-tl-body-1").bounds();
    });

    let start = gpui_kit::point(first_bounds.left() + px(12.0), first_bounds.center().y);
    let end = gpui_kit::point(second_bounds.right() - px(12.0), second_bounds.center().y);

    window.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());

    let copy_key = if cfg!(target_os = "macos") {
        "cmd-c"
    } else {
        "ctrl-c"
    };
    window.simulate_keystrokes(copy_key);
    let copied = cx.read_from_clipboard().and_then(|c| c.text());
    let copied_text = copied.unwrap_or_default();
    assert!(
        copied_text.contains("Alpha"),
        "Selection starting inside first card must select its text (got {copied_text:?})"
    );
    assert!(
        !copied_text.contains("Beta"),
        "Selection starting inside first card must not leak into second card (got {copied_text:?})"
    );
}

/// A Markdown editor alone in a window, with the focus in its text field.
fn open_format_editor(
    cx: &mut TestAppContext,
    disabled: bool,
) -> (
    gpui_kit::AnyWindowHandle,
    Entity<gpui_kit::component::input::TextareaState>,
) {
    use gpui_kit::component::Root;
    use gpui_kit::component::input::TextareaState;
    use oxide_github_ui::widgets::markdown_editor::{MarkdownEditorProps, render_markdown_editor};
    use oxide_ui::widgets::markdown::MarkdownContext;

    struct FormatHost {
        textarea: Entity<TextareaState>,
        disabled: bool,
    }

    impl Render for FormatHost {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().p_4().child(render_markdown_editor(
                MarkdownEditorProps {
                    id_prefix: "test-fmt",
                    label: "Comment",
                    textarea: &self.textarea,
                    preview_active: false,
                    disabled: self.disabled,
                    md: MarkdownContext {
                        project_id: None,
                        repo_slug: None,
                        signed_images: &[],
                        text_views: None,
                        on_link_click: None,
                    },
                    on_toggle_preview: Arc::new(|_, _, _| {}),
                    on_submit: None,
                },
                cx,
            ))
        }
    }

    let temp = tempfile::tempdir().expect("tempdir");
    let core = Arc::new(Core::open(temp.path()).expect("open core"));
    cx.update(|cx| init_app(&core, UiStorage::in_memory(), cx));

    let slot: Rc<RefCell<Option<Entity<TextareaState>>>> = Rc::new(RefCell::new(None));
    let slot_init = Rc::clone(&slot);
    let (handle, _) = open_test_window(cx, 700.0, 400.0, move |window, cx| {
        let textarea = cx.new(|cx| TextareaState::new(window, cx));
        *slot_init.borrow_mut() = Some(textarea.clone());
        let view = cx.new(|_| FormatHost { textarea, disabled });
        cx.new(|cx| Root::new(view, window, cx))
    });
    let textarea = slot.borrow().clone().expect("textarea");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        textarea.update(cx, |s, cx| s.focus(window, cx));
        window.render_frame(cx);
    })
    .expect("focus textarea");
    (handle, textarea)
}

#[gpui_kit::test]
fn markdown_shortcuts_format_while_typing(cx: &mut TestAppContext) {
    let (handle, textarea) = open_format_editor(cx, false);
    let value = |cx: &mut TestAppContext| cx.read_entity(&textarea, |s, _| s.value().to_string());

    cx.simulate_input(handle, "say ");
    cx.simulate_keystrokes(handle, "secondary-b");
    cx.simulate_input(handle, "hi there ");
    cx.simulate_keystrokes(handle, "secondary-b");
    cx.simulate_input(handle, "and ");
    cx.simulate_keystrokes(handle, "secondary-i");
    cx.simulate_input(handle, "bye");
    cx.simulate_keystrokes(handle, "secondary-i");
    assert_eq!(value(cx), "say **hi there** and *bye*");
}

#[gpui_kit::test]
fn every_markdown_shortcut_formats_the_selection_and_undoes_in_one_step(cx: &mut TestAppContext) {
    let block_keys = |key: &str| {
        if cfg!(target_os = "macos") {
            format!("alt-secondary-{key}")
        } else {
            format!("alt-{key}")
        }
    };
    let (handle, textarea) = open_format_editor(cx, false);
    for (keys, expected, selection) in [
        ("secondary-b".to_string(), "one **two**", 6..9),
        ("secondary-i".to_string(), "one *two*", 5..8),
        ("secondary-e".to_string(), "one `two`", 5..8),
        ("secondary-k".to_string(), "one [two](url)", 10..13),
        (block_keys("3"), "### one two", 8..11),
        (block_keys("."), "> one two", 6..9),
        (block_keys("7"), "1. one two", 7..10),
        (block_keys("8"), "- one two", 6..9),
        (block_keys("9"), "- [ ] one two", 10..13),
    ] {
        cx.update_window(handle, |_, window, cx| {
            textarea.update(cx, |s, cx| {
                s.set_value("one two", window, cx);
                s.set_selected_range(4..7, cx);
            });
            window.render_frame(cx);
        })
        .expect("reset text");

        cx.simulate_keystrokes(handle, &keys);
        cx.read_entity(&textarea, |s, _| {
            assert_eq!(s.value(), expected, "{keys}");
            assert_eq!(s.selected_range(), selection, "{keys}");
        });

        cx.simulate_keystrokes(handle, "secondary-z");
        cx.read_entity(&textarea, |s, _| {
            assert_eq!(s.value(), "one two", "undo after {keys}");
            assert_eq!(s.selected_range(), 4..7, "undo after {keys}");
        });
    }
}

#[gpui_kit::test]
fn the_markdown_toolbar_formats_the_selection_and_keeps_undo(cx: &mut TestAppContext) {
    let (handle, textarea) = open_format_editor(cx, false);
    cx.simulate_input(handle, "one two");
    cx.update_window(handle, |_, window, cx| {
        textarea.update(cx, |s, cx| s.set_selected_range(0..3, cx));
        window.render_frame(cx);
        window.click("test-fmt-fmt-1", cx);
        window.render_frame(cx);
    })
    .expect("click Bold");
    cx.read_entity(&textarea, |s, _| {
        assert_eq!(s.value(), "**one** two");
        assert_eq!(s.selected_range(), 2..5);
    });

    // The click gave the focus back, so the keyboard goes on from there.
    cx.simulate_keystrokes(handle, "secondary-z");
    cx.read_entity(&textarea, |s, _| assert_eq!(s.value(), "one two"));
}

#[gpui_kit::test]
fn markdown_shortcuts_leave_a_disabled_editor_alone(cx: &mut TestAppContext) {
    let (handle, textarea) = open_format_editor(cx, true);
    cx.simulate_keystrokes(handle, "secondary-b secondary-i");
    cx.read_entity(&textarea, |s, _| assert_eq!(s.value(), ""));
}
