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
