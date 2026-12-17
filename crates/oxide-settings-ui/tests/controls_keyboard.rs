//! UI integration tests for Settings `switch` and `button` controls: native accessibility roles,
//! pointer click, Space/Enter keyboard activation, disabled non-responsiveness, and focus traversal.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::Root;
use gpui_kit::component::v_flex;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, IntoElement, ParentElement as _, Render, Role,
    Styled as _, TestAppContext, Window, WindowBounds, WindowOptions, px, size,
};
use oxide_settings_ui::components::{ButtonKind, button, button_focus_handle, switch};
use oxide_ui::theme::{Appearance, OxideTheme, apply_theme};

fn init_theme(cx: &mut gpui_kit::App) {
    gpui_kit::init(cx);
    apply_theme(Appearance::default(), cx);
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
fn settings_switch_exposes_native_role_and_activates_by_pointer_and_keyboard(
    cx: &mut TestAppContext,
) {
    struct SwitchHarness {
        checked: bool,
        checked_state: Rc<Cell<bool>>,
    }

    impl Render for SwitchHarness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let p = OxideTheme::read(cx).palette;
            let view = cx.entity();
            v_flex().p_4().child(switch(
                p,
                "settings-test-switch",
                self.checked,
                move |next, _, cx| {
                    view.update(cx, |this, cx| {
                        this.checked = next;
                        this.checked_state.set(next);
                        cx.notify();
                    });
                },
                window,
                cx,
            ))
        }
    }

    cx.update(init_theme);
    let checked_state = Rc::new(Cell::new(false));
    let (handle, _) = open_test_window(cx, 400., 200., {
        let checked_state = Rc::clone(&checked_state);
        move |window, cx| {
            let harness = cx.new(|_| SwitchHarness {
                checked: false,
                checked_state,
            });
            cx.new(|cx| Root::new(harness, window, cx))
        }
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let snap = window.find("settings-test-switch");
        assert_eq!(snap.role(), Some(Role::Switch));
        assert_eq!(snap.checked(), Some(false));
    })
    .expect("initial switch snapshot");

    // Pointer click toggles switch on.
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-test-switch", cx);
    })
    .expect("click switch");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-test-switch").checked(), Some(true));
    })
    .expect("switch checked after click");
    assert!(checked_state.get());

    // Focus via Tab traversal and toggle with Space and Enter.
    press_key(cx, handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-test-switch").focused(), Some(true));
    })
    .expect("focus switch");

    press_key(cx, handle, "space");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-test-switch").checked(), Some(false));
    })
    .expect("switch unchecked after space");

    press_key(cx, handle, "enter");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("settings-test-switch").checked(), Some(true));
    })
    .expect("switch checked after enter");
}

#[gpui_kit::test]
fn settings_button_exposes_native_role_and_handles_click_keyboard_and_disabled(
    cx: &mut TestAppContext,
) {
    struct ButtonHarness {
        normal_clicks: Rc<Cell<usize>>,
        primary_clicks: Rc<Cell<usize>>,
        disabled_clicks: Rc<Cell<usize>>,
        normal_focus: Rc<std::cell::RefCell<Option<gpui_kit::FocusHandle>>>,
        primary_focus: Rc<std::cell::RefCell<Option<gpui_kit::FocusHandle>>>,
        disabled_focus: Rc<std::cell::RefCell<Option<gpui_kit::FocusHandle>>>,
    }

    impl Render for ButtonHarness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let p = OxideTheme::read(cx).palette;
            let normal = Rc::clone(&self.normal_clicks);
            let primary = Rc::clone(&self.primary_clicks);
            let disabled = Rc::clone(&self.disabled_clicks);
            *self.normal_focus.borrow_mut() =
                Some(button_focus_handle("settings-btn-normal", window, cx));
            *self.primary_focus.borrow_mut() =
                Some(button_focus_handle("settings-btn-primary", window, cx));
            *self.disabled_focus.borrow_mut() =
                Some(button_focus_handle("settings-btn-disabled", window, cx));
            v_flex()
                .p_4()
                .gap_2()
                .child(button(
                    p,
                    "settings-btn-normal",
                    "Normal",
                    ButtonKind::Normal,
                    false,
                    Box::new(move |_, _, _| normal.set(normal.get() + 1)),
                    window,
                    cx,
                ))
                .child(button(
                    p,
                    "settings-btn-primary",
                    "Primary",
                    ButtonKind::Primary,
                    false,
                    Box::new(move |_, _, _| primary.set(primary.get() + 1)),
                    window,
                    cx,
                ))
                .child(button(
                    p,
                    "settings-btn-disabled",
                    "Disabled",
                    ButtonKind::Normal,
                    true,
                    Box::new(move |_, _, _| disabled.set(disabled.get() + 1)),
                    window,
                    cx,
                ))
        }
    }

    let normal_clicks = Rc::new(Cell::new(0));
    let primary_clicks = Rc::new(Cell::new(0));
    let disabled_clicks = Rc::new(Cell::new(0));
    let normal_focus = Rc::new(std::cell::RefCell::new(None));
    let primary_focus = Rc::new(std::cell::RefCell::new(None));
    let disabled_focus = Rc::new(std::cell::RefCell::new(None));

    cx.update(init_theme);
    let (handle, _) = open_test_window(cx, 400., 300., {
        let normal_clicks = Rc::clone(&normal_clicks);
        let primary_clicks = Rc::clone(&primary_clicks);
        let disabled_clicks = Rc::clone(&disabled_clicks);
        let normal_focus = Rc::clone(&normal_focus);
        let primary_focus = Rc::clone(&primary_focus);
        let disabled_focus = Rc::clone(&disabled_focus);
        move |window, cx| {
            let harness = cx.new(|_| ButtonHarness {
                normal_clicks,
                primary_clicks,
                disabled_clicks,
                normal_focus,
                primary_focus,
                disabled_focus,
            });
            cx.new(|cx| Root::new(harness, window, cx))
        }
    });

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("settings-btn-normal").role(),
            Some(Role::Button)
        );
        assert_eq!(
            window.find("settings-btn-primary").role(),
            Some(Role::Button)
        );
        let disabled_snap = window.find("settings-btn-disabled");
        assert_eq!(disabled_snap.role(), Some(Role::Button));
        assert_eq!(disabled_snap.disabled(), Some(true));
    })
    .expect("button roles");

    // Pointer clicks.
    cx.update_window(handle, |_, window, cx| {
        window.click("settings-btn-normal", cx);
        window.click("settings-btn-primary", cx);
        window.click("settings-btn-disabled", cx);
    })
    .expect("click buttons");
    cx.run_until_parked();
    assert_eq!(normal_clicks.get(), 1);
    assert_eq!(primary_clicks.get(), 1);
    assert_eq!(disabled_clicks.get(), 0);

    // Keyboard activation on normal button.
    cx.update_window(handle, |_, window, cx| {
        let focus = normal_focus.borrow().clone().expect("normal focus");
        window.focus(&focus, cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-btn-normal").focused(), Some(true));
    })
    .expect("focus normal button");
    press_key(cx, handle, "space");
    press_key(cx, handle, "enter");
    assert_eq!(normal_clicks.get(), 3);

    // Keyboard activation on primary button.
    cx.update_window(handle, |_, window, cx| {
        let focus = primary_focus.borrow().clone().expect("primary focus");
        window.focus(&focus, cx);
        window.render_frame(cx);
        assert_eq!(window.find("settings-btn-primary").focused(), Some(true));
    })
    .expect("focus primary button");
    press_key(cx, handle, "space");
    press_key(cx, handle, "enter");
    assert_eq!(primary_clicks.get(), 3);

    // Disabled button ignores keyboard activation too.
    cx.update_window(handle, |_, window, cx| {
        let focus = disabled_focus.borrow().clone().expect("disabled focus");
        window.focus(&focus, cx);
        window.render_frame(cx);
    })
    .expect("focus disabled button");
    press_key(cx, handle, "space");
    press_key(cx, handle, "enter");
    assert_eq!(disabled_clicks.get(), 0);
}

#[gpui_kit::test]
fn settings_controls_focus_traversal_and_disabled_skip(cx: &mut TestAppContext) {
    struct TraversalHarness;

    impl Render for TraversalHarness {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let p = OxideTheme::read(cx).palette;
            v_flex()
                .p_4()
                .gap_2()
                .child(switch(p, "trav-switch-1", false, |_, _, _| {}, window, cx))
                .child(button(
                    p,
                    "trav-btn-enabled",
                    "Enabled",
                    ButtonKind::Normal,
                    false,
                    Box::new(|_, _, _| {}),
                    window,
                    cx,
                ))
                .child(button(
                    p,
                    "trav-btn-disabled",
                    "Disabled",
                    ButtonKind::Normal,
                    true,
                    Box::new(|_, _, _| {}),
                    window,
                    cx,
                ))
                .child(switch(p, "trav-switch-2", true, |_, _, _| {}, window, cx))
        }
    }

    cx.update(init_theme);
    let (handle, _) = open_test_window(cx, 400., 300., |window, cx| {
        let harness = cx.new(|_| TraversalHarness);
        cx.new(|cx| Root::new(harness, window, cx))
    });

    press_key(cx, handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("trav-switch-1").focused(), Some(true));
    })
    .expect("focus first switch");

    press_key(cx, handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("trav-btn-enabled").focused(), Some(true));
    })
    .expect("tab to enabled button");

    press_key(cx, handle, "tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_ne!(window.find("trav-btn-disabled").focused(), Some(true));
        assert_eq!(window.find("trav-switch-2").focused(), Some(true));
    })
    .expect("tab skips disabled button to second switch");

    press_key(cx, handle, "shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("trav-btn-enabled").focused(), Some(true));
    })
    .expect("shift-tab back to enabled button");

    press_key(cx, handle, "shift-tab");
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("trav-switch-1").focused(), Some(true));
    })
    .expect("shift-tab back to first switch");
}
