//! UI integration tests of the Footer's SSH host form validation and error presentation.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::future::Future as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::base::test_support::{TextSnapshot, texts};
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AnyWindowHandle, AppContext as _, Bounds, Entity, TestAppContext, WindowBounds, WindowOptions,
    px, size,
};
use oxide_core::{Core, SshAuthMode, SshHost};
use oxide_footer_ui::FooterView;
use oxide_ui::storage::UiStorage;

const CONFIG: &str = "Host prod\n  HostName prod.example.com\n";

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        drop(std::fs::remove_dir_all(&path));
        std::fs::create_dir_all(&path).expect("create tempdir");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        drop(std::fs::remove_dir_all(&self.0));
    }
}

struct Harness {
    core: Arc<Core>,
    handle: AnyWindowHandle,
    footer: Entity<FooterView>,
    _user_home: TempDir,
    _home: TempDir,
}

fn harness(cx: &mut TestAppContext) -> Harness {
    let home = TempDir::new("oxide-footer-ssh-home");
    let user_home = TempDir::new("oxide-footer-ssh-user");
    std::fs::create_dir(user_home.path().join(".ssh")).unwrap();
    std::fs::write(user_home.path().join(".ssh/config"), CONFIG).unwrap();
    let core =
        Arc::new(Core::open_with_user_home(home.path(), user_home.path()).expect("open core"));
    cx.update(|cx| {
        gpui_kit::init(cx);
        oxide_ui::init(&core, UiStorage::in_memory(), |_| true, cx);
    });
    let (handle, footer) = open_window(cx);
    Harness {
        core,
        handle,
        footer,
        _user_home: user_home,
        _home: home,
    }
}

fn open_window(cx: &mut TestAppContext) -> (AnyWindowHandle, Entity<FooterView>) {
    let task = cx.update(|cx| {
        gpui_kit::open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    Default::default(),
                    size(px(800.), px(600.)),
                ))),
                ..Default::default()
            },
            cx,
            |_, cx| cx.new(|cx| FooterView::new(Vec::new(), |_, _, _| {}, |_, _, _| {}, cx)),
        )
    });
    cx.run_until_parked();
    let mut task = std::pin::pin!(task);
    match task
        .as_mut()
        .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
    {
        std::task::Poll::Ready(result) => result.expect("open test window"),
        std::task::Poll::Pending => panic!("open_window task did not finish"),
    }
}

impl Harness {
    fn update<R>(
        &self,
        cx: &mut TestAppContext,
        run: impl FnOnce(&mut gpui_kit::Window, &mut gpui_kit::App) -> R,
    ) -> R {
        let result = cx
            .update_window(self.handle, |_, window, cx| {
                window.render_frame(cx);
                run(window, cx)
            })
            .expect("update window");
        cx.run_until_parked();
        result
    }

    fn press(&self, cx: &mut TestAppContext, keystrokes: &str) {
        cx.simulate_keystrokes(self.handle, keystrokes);
        self.update(cx, |_, _| {});
    }

    fn type_text(&self, cx: &mut TestAppContext, text: &str) {
        cx.simulate_input(self.handle, text);
        self.update(cx, |_, _| {});
    }

    fn open_add_form(&self, cx: &mut TestAppContext) {
        self.update(cx, |window, cx| {
            self.footer
                .update(cx, |footer, cx| footer.add_ssh_host(window, cx));
        });
        self.update(cx, |window, _| {
            assert!(window.try_find("ssh-host-form").is_some());
        });
    }

    fn saved(&self) -> Vec<SshHost> {
        self.core.oxide_ssh_hosts().unwrap()
    }
}

fn find_rendered_text(window: &gpui_kit::Window, target: &str) -> Option<TextSnapshot> {
    texts(window)
        .into_iter()
        .find(|snapshot| snapshot.visible() && snapshot.text() == target)
}

fn input_value(window: &mut gpui_kit::Window, id: &'static str) -> Option<String> {
    window
        .within(id)
        .elements()
        .into_iter()
        .find_map(|element| element.value().map(str::to_owned))
}

fn select_all_keys() -> &'static str {
    if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    }
}

#[gpui_kit::test]
fn client_validation_errors_appear_inline_on_fields_and_clear_on_correction(
    cx: &mut TestAppContext,
) {
    let harness = harness(cx);
    harness.open_add_form(cx);

    // Submitting with empty alias and address reports inline errors on both fields, without
    // showing the form-level alert banner.
    harness.press(cx, "enter");
    harness.update(cx, |window, _| {
        assert!(
            window.try_find("ssh-host-error").is_none(),
            "client-side field errors must not render in the alert banner"
        );
        let alias_err = find_rendered_text(window, "Alias is required.")
            .expect("alias field error should be rendered");
        let address_err = find_rendered_text(window, "Address is required.")
            .expect("address field error should be rendered");
        let alias_bounds = window.find("ssh-host-alias").bounds();
        let address_bounds = window.find("ssh-host-address").bounds();
        let user_bounds = window.find("ssh-host-user").bounds();
        assert!(
            alias_err.bounds().top() >= alias_bounds.bottom()
                && alias_err.bounds().bottom() <= address_bounds.top(),
            "alias error should sit between alias and address inputs"
        );
        assert!(
            address_err.bounds().top() >= address_bounds.bottom()
                && address_err.bounds().bottom() <= user_bounds.top(),
            "address error should sit between address and user inputs"
        );
    });
    assert_eq!(harness.saved(), []);

    // Correcting alias clears only the alias error.
    harness.type_text(cx, "box");
    harness.update(cx, |window, _| {
        assert!(find_rendered_text(window, "Alias is required.").is_none());
        assert!(find_rendered_text(window, "Address is required.").is_some());
    });

    // Correcting address clears the address error.
    harness.press(cx, "tab");
    harness.type_text(cx, "localhost");
    harness.update(cx, |window, _| {
        assert!(find_rendered_text(window, "Address is required.").is_none());
    });

    // Entering an out-of-range port reports the error inline on the port field.
    harness.press(cx, "tab tab");
    harness.press(cx, select_all_keys());
    harness.type_text(cx, "70000");
    harness.press(cx, "enter");
    harness.update(cx, |window, _| {
        assert!(window.try_find("ssh-host-error").is_none());
        let port_err = find_rendered_text(window, "Port must be a number from 1 to 65535.")
            .expect("port field error should be rendered");
        let port_bounds = window.find("ssh-host-port").bounds();
        let auth_bounds = window.find("ssh-host-auth-mode").bounds();
        assert!(
            port_err.bounds().top() >= port_bounds.bottom()
                && port_err.bounds().bottom() <= auth_bounds.top(),
            "port error should sit between port and authentication inputs"
        );
    });
    assert_eq!(harness.saved(), []);

    // Correcting the port clears its error and allows saving on resubmit.
    harness.press(cx, select_all_keys());
    harness.type_text(cx, "2222");
    harness.update(cx, |window, _| {
        assert!(
            find_rendered_text(window, "Port must be a number from 1 to 65535.").is_none(),
            "port error should clear as soon as the port is valid"
        );
    });

    harness.press(cx, "enter");
    let saved = harness.saved();
    assert_eq!(
        saved,
        [SshHost {
            id: saved[0].id.clone(),
            alias: "box".into(),
            address: "localhost".into(),
            user: None,
            port: 2222,
            auth_mode: SshAuthMode::Agent,
            key_file: None,
            jump_host: None,
            default_remote_folder: None,
            persistent_session: true,
        }]
    );
}

#[gpui_kit::test]
fn duplicate_config_alias_shows_inline_error_and_preserves_field_values(cx: &mut TestAppContext) {
    let harness = harness(cx);
    harness.open_add_form(cx);

    harness.type_text(cx, "prod");
    harness.press(cx, "tab");
    harness.type_text(cx, "server.example.com");
    harness.press(cx, "tab");
    harness.type_text(cx, "deploy");
    harness.press(cx, "tab");
    harness.press(cx, select_all_keys());
    harness.type_text(cx, "2222");
    harness.press(cx, "enter");

    harness.update(cx, |window, _| {
        assert!(
            find_rendered_text(
                window,
                "Alias \"prod\" is already used by a host in ~/.ssh/config."
            )
            .is_some(),
            "duplicate ~/.ssh/config alias must show an inline Field::error"
        );
        assert_eq!(
            input_value(window, "ssh-host-alias").as_deref(),
            Some("prod")
        );
        assert_eq!(
            input_value(window, "ssh-host-address").as_deref(),
            Some("server.example.com")
        );
        assert_eq!(
            input_value(window, "ssh-host-user").as_deref(),
            Some("deploy")
        );
        assert_eq!(
            input_value(window, "ssh-host-port").as_deref(),
            Some("2222")
        );
    });
    assert_eq!(harness.saved(), []);
}
