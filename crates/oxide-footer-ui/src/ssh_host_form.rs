//! The form that adds or edits an SSH host of Oxide (ADR-0034). Passwords are stored
//! exclusively in the OS-native credential store (never in SQLite or logs). Core checks every
//! field and provides inline per-field validation.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Confirm, DialogId};
use gpui_kit::component::form::{field, v_form};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Icon, IndexPath, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    Subscription, TestSupportExt as _, Window, div, px,
};
use oxide_core::{SshAuthMode, SshHost, SshHostDraft, SshHostValidation, SshKeyFile};

use oxide_ui::assets::LucideIcon;
use oxide_ui::bridge::run_core_in;
use oxide_ui::theme::OxideTheme;

/// What the form tells the item that opened it.
pub(super) enum FormEvent {
    /// The hosts changed.
    Saved,
    /// *Connect* to the host that was just added.
    Connect(String),
}

type FormHandler = Rc<dyn Fn(FormEvent, &mut Window, &mut App)>;

#[derive(Clone)]
struct AuthChoice {
    label: SharedString,
    mode: SshAuthMode,
}

impl SelectItem for AuthChoice {
    type Value = SshAuthMode;

    fn title(&self) -> SharedString {
        self.label.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.mode
    }
}

fn auth_choices() -> Vec<AuthChoice> {
    vec![
        AuthChoice {
            label: "SSH Agent / Default Keys".into(),
            mode: SshAuthMode::Agent,
        },
        AuthChoice {
            label: "Key File".into(),
            mode: SshAuthMode::KeyFile,
        },
        AuthChoice {
            label: "Password".into(),
            mode: SshAuthMode::Password,
        },
    ]
}

/// A choice of the Key file list; an empty `path` is no key file.
#[derive(Clone)]
struct KeyChoice {
    name: SharedString,
    path: SharedString,
}

impl SelectItem for KeyChoice {
    type Value = SharedString;

    fn title(&self) -> SharedString {
        self.name.clone()
    }

    fn value(&self) -> &Self::Value {
        &self.path
    }
}

/// `None`, the files of `~/.ssh`, and the key file of the host being edited if it is not one of
/// them, so that saving does not drop it unnoticed.
fn key_choices(files: Vec<SshKeyFile>, current: &str) -> SearchableVec<KeyChoice> {
    let mut choices = vec![KeyChoice {
        name: "None".into(),
        path: SharedString::default(),
    }];
    let listed = current.is_empty() || files.iter().any(|file| file.path == current);
    choices.extend(files.into_iter().map(|file| KeyChoice {
        name: file.name.into(),
        path: file.path.into(),
    }));
    if !listed {
        choices.push(KeyChoice {
            name: current.to_owned().into(),
            path: current.to_owned().into(),
        });
    }
    SearchableVec::new(choices)
}

pub(crate) struct HostForm {
    /// The alias of the host being edited; `None` for a new one.
    previous: Option<String>,
    alias: Entity<InputState>,
    address: Entity<InputState>,
    user: Entity<InputState>,
    port: Entity<InputState>,
    auth_mode: Entity<SelectState<Vec<AuthChoice>>>,
    key_file: Entity<SelectState<SearchableVec<KeyChoice>>>,
    password: Entity<InputState>,
    jump_host: Entity<InputState>,
    default_remote_folder: Entity<InputState>,
    persistent_session: bool,
    validation: SshHostValidation,
    has_validated: bool,
    error: Option<SharedString>,
    saving: bool,
    /// The alias of the host that was just added, which the form now offers to connect to.
    added: Option<String>,
    cancel_focus: FocusHandle,
    save_focus: FocusHandle,
    connect_focus: FocusHandle,
    dialog: Rc<Cell<Option<DialogId>>>,
    on_event: FormHandler,
    _subscriptions: Vec<Subscription>,
}

impl HostForm {
    pub(crate) fn new(
        host: Option<&SshHost>,
        on_event: FormHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = host.map_or_else(
            || SshHostDraft {
                port: "22".into(),
                persistent_session: true,
                ..SshHostDraft::default()
            },
            SshHostDraft::from,
        );
        let new_input = |value: String,
                         placeholder: &'static str,
                         window: &mut Window,
                         cx: &mut Context<Self>| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let alias = new_input(draft.alias, "prod", window, cx);
        let address = new_input(draft.address, "server.example.com", window, cx);
        let user = new_input(draft.user, "deploy", window, cx);
        let port = new_input(draft.port, "22", window, cx);
        let auth_row = match draft.auth_mode {
            SshAuthMode::Agent => 0,
            SshAuthMode::KeyFile => 1,
            SshAuthMode::Password => 2,
        };
        let auth_mode = cx.new(|cx| {
            SelectState::new(
                auth_choices(),
                Some(IndexPath::default().row(auth_row)),
                window,
                cx,
            )
        });
        let current_key = draft.key_file;
        let key_file = cx.new(|cx| {
            let mut select = SelectState::new(
                key_choices(Vec::new(), &current_key),
                Some(IndexPath::default().row(usize::from(!current_key.is_empty()))),
                window,
                cx,
            );
            select.set_selected_value(&current_key.clone().into(), window, cx);
            select
        });
        let password = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Enter password")
                .masked(true)
        });
        let jump_host = new_input(draft.jump_host, "bastion or user@bastion:22", window, cx);
        let default_remote_folder = new_input(
            draft.default_remote_folder,
            "~/projects or /srv/app",
            window,
            cx,
        );

        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe_in(
            &auth_mode,
            window,
            |this, _, _: &SelectEvent<Vec<AuthChoice>>, window, cx| {
                if this.has_validated {
                    this.revalidate(window, cx);
                }
                cx.notify();
            },
        ));
        subscriptions.push(cx.subscribe_in(
            &key_file,
            window,
            |this, _, _: &SelectEvent<SearchableVec<KeyChoice>>, window, cx| {
                if this.has_validated {
                    this.revalidate(window, cx);
                }
                cx.notify();
            },
        ));
        for entity in [
            &alias,
            &address,
            &user,
            &port,
            &password,
            &jump_host,
            &default_remote_folder,
        ] {
            subscriptions.push(cx.subscribe_in(
                entity,
                window,
                |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) && this.has_validated {
                        this.revalidate(window, cx);
                    }
                },
            ));
        }

        let host_id = host.map(|h| h.id.clone());
        run_core_in(
            window,
            cx,
            move |core| {
                let files = core.ssh_key_files();
                let has_pw = host_id
                    .as_deref()
                    .is_some_and(|id| core.has_ssh_password(id).unwrap_or(false));
                (files, has_pw)
            },
            move |this: &mut Self, (files, has_pw), window, cx| {
                this.key_file.update(cx, |select, cx| {
                    let chosen = select
                        .selected_value()
                        .cloned()
                        .unwrap_or_else(|| current_key.clone().into());
                    select.set_items(key_choices(files, &current_key), window, cx);
                    select.set_selected_value(&chosen, window, cx);
                });
                if has_pw {
                    this.password.update(cx, |input, cx| {
                        input.set_placeholder("Leave blank to keep saved password", window, cx);
                    });
                }
                cx.notify();
            },
        )
        .detach();

        Self {
            previous: host.map(|host| host.alias.clone()),
            alias,
            address,
            user,
            port,
            auth_mode,
            key_file,
            password,
            jump_host,
            default_remote_folder,
            persistent_session: draft.persistent_session,
            validation: SshHostValidation::default(),
            has_validated: false,
            error: None,
            saving: false,
            added: None,
            cancel_focus: cx.focus_handle().tab_stop(true),
            save_focus: cx.focus_handle().tab_stop(true),
            connect_focus: cx.focus_handle().tab_stop(true),
            dialog: Rc::default(),
            on_event,
            _subscriptions: subscriptions,
        }
    }

    fn selected_auth_mode(&self, cx: &App) -> SshAuthMode {
        self.auth_mode
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or(SshAuthMode::Agent)
    }

    fn build_draft(&self, cx: &App) -> SshHostDraft {
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        SshHostDraft {
            alias: value(&self.alias),
            address: value(&self.address),
            user: value(&self.user),
            port: value(&self.port),
            auth_mode: self.selected_auth_mode(cx),
            key_file: self
                .key_file
                .read(cx)
                .selected_value()
                .map(ToString::to_string)
                .unwrap_or_default(),
            password: value(&self.password),
            jump_host: value(&self.jump_host),
            default_remote_folder: value(&self.default_remote_folder),
            persistent_session: self.persistent_session,
        }
    }

    fn revalidate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let draft = self.build_draft(cx);
        let previous = self.previous.clone();
        run_core_in(
            window,
            cx,
            move |core| core.validate_ssh_host_draft(previous.as_deref(), &draft),
            |this: &mut Self, validation, _, cx| {
                this.validation = validation;
                cx.notify();
            },
        )
        .detach();
    }

    /// What Enter does: saves the host, or connects to the one just added.
    pub(crate) fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(alias) = self.added.take() {
            self.close(window, cx);
            self.tell(FormEvent::Connect(alias), window, cx);
            return;
        }
        if self.saving {
            return;
        }
        self.saving = true;
        self.has_validated = true;
        let draft = self.build_draft(cx);
        let previous = self.previous.clone();
        run_core_in(
            window,
            cx,
            move |core| {
                let validation = core.validate_ssh_host_draft(previous.as_deref(), &draft);
                if !validation.is_valid() {
                    return (validation, None);
                }
                let saved = core.save_ssh_host(previous.as_deref(), &draft);
                (validation, Some(saved))
            },
            |this: &mut Self, (validation, saved), window, cx| {
                this.saving = false;
                this.validation = validation;
                match saved {
                    None => {
                        this.error = None;
                    }
                    Some(Ok(host)) => {
                        this.error = None;
                        this.tell(FormEvent::Saved, window, cx);
                        if this.previous.is_some() {
                            this.close(window, cx);
                        } else {
                            this.added = Some(host.alias);
                            this.connect_focus.focus(window, cx);
                        }
                    }
                    Some(Err(error)) => {
                        this.error = Some(error.to_string().into());
                    }
                }
                cx.notify();
            },
        )
        .detach();
    }

    fn tell(&self, event: FormEvent, window: &mut Window, cx: &mut Context<Self>) {
        let on_event = Rc::clone(&self.on_event);
        // Deferred: after a closing dialog has given its focus back.
        window.defer(cx, move |window, cx| on_event(event, window, cx));
    }

    fn close(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.dialog.take() {
            window.close_dialog_by_id(id, cx);
        }
    }

    /// A button of the form. Enter on it arrives as the dialog's Confirm action, which would
    /// otherwise submit the form whichever button has the focus.
    fn button(
        &self,
        button: Button,
        focus: &FocusHandle,
        run: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        div()
            .on_action(cx.listener(move |this, _: &Confirm, window, cx| run(this, window, cx)))
            .child(
                button
                    .track_focus(focus)
                    .on_click(cx.listener(move |this, _, window, cx| run(this, window, cx))),
            )
    }

    fn close_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
    }
}

impl Render for HostForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let buttons = h_flex().w_full().justify_end().gap_2();
        if let Some(alias) = &self.added {
            let close = Button::new("ssh-host-close").outline().label("Close");
            let connect = Button::new("ssh-host-connect").primary().label("Connect");
            return v_flex()
                .id("ssh-host-form")
                .test_support()
                .gap_3()
                .child(format!("“{alias}” is saved."))
                .child(
                    buttons
                        .child(self.button(close, &self.cancel_focus, Self::close_form, cx))
                        .child(self.button(connect, &self.connect_focus, Self::submit, cx)),
                )
                .into_any_element();
        }

        let palette = OxideTheme::read(cx).palette;
        let auth_mode = self.selected_auth_mode(cx);
        let input = |id: &'static str, state: &Entity<InputState>| {
            div().id(id).test_support().child(Input::new(state))
        };

        let mut form = v_form()
            .child(
                field()
                    .label("Alias")
                    .when_some(self.validation.alias.clone(), |field, error| {
                        field.error(error)
                    })
                    .child(input("ssh-host-alias", &self.alias)),
            )
            .child(
                field()
                    .label("Address")
                    .when_some(self.validation.address.clone(), |field, error| {
                        field.error(error)
                    })
                    .child(input("ssh-host-address", &self.address)),
            )
            .child(
                field()
                    .label("User (optional)")
                    .when_some(self.validation.user.clone(), |field, error| {
                        field.error(error)
                    })
                    .child(input("ssh-host-user", &self.user)),
            )
            .child(
                field()
                    .label("Port")
                    .when_some(self.validation.port.clone(), |field, error| {
                        field.error(error)
                    })
                    .child(input("ssh-host-port", &self.port)),
            )
            .child(
                field().label("Authentication").child(
                    div()
                        .id("ssh-host-auth-mode")
                        .test_support()
                        .child(Select::new(&self.auth_mode)),
                ),
            );

        match auth_mode {
            SshAuthMode::Agent => {}
            SshAuthMode::KeyFile => {
                form = form.child(
                    field()
                        .label("Key file")
                        .when_some(self.validation.key_file.clone(), |field, error| {
                            field.error(error)
                        })
                        .child(
                            div()
                                .id("ssh-host-key")
                                .test_support()
                                .child(Select::new(&self.key_file)),
                        ),
                );
            }
            SshAuthMode::Password => {
                let warning = div()
                    .id("ssh-host-password-warning")
                    .test_support()
                    .role(Role::Alert)
                    .w_full()
                    .min_w_0()
                    .p_2()
                    .rounded(px(6.0))
                    .border_1()
                    .border_color(palette.warning)
                    .bg(palette.tint(palette.warning, 0.12))
                    .child(
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .gap_2()
                            .items_start()
                            .child(
                                Icon::new(LucideIcon::TriangleAlert)
                                    .small()
                                    .flex_shrink_0()
                                    .mt(px(1.0))
                                    .text_color(palette.warning),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .text_color(palette.text_bright)
                                    .child(
                                        "SSH keys are strongly recommended over passwords. Passwords are stored only in your OS credential store (Keychain, Windows Credential Manager, or Secret Service), never in Oxide's database.",
                                    ),
                            ),
                    );
                form = form.child(
                    field()
                        .label("Password")
                        .when_some(self.validation.password.clone(), |field, error| {
                            field.error(error)
                        })
                        .child(
                            v_flex()
                                .w_full()
                                .min_w_0()
                                .gap_2()
                                .child(warning)
                                .child(input("ssh-host-password", &self.password)),
                        ),
                );
            }
        }

        form = form
            .child(
                field()
                    .label("Jump host (optional)")
                    .when_some(self.validation.jump_host.clone(), |field, error| {
                        field.error(error)
                    })
                    .child(input("ssh-host-jump", &self.jump_host)),
            )
            .child(
                field()
                    .label("Default remote folder (optional)")
                    .when_some(
                        self.validation.default_remote_folder.clone(),
                        |field, error| field.error(error),
                    )
                    .child(input("ssh-host-folder", &self.default_remote_folder)),
            )
            .child(
                field().label("Persistent remote sessions").child(
                    Switch::new("ssh-host-persistent")
                        .accessibility_label("Persistent remote sessions")
                        .accessibility_id("ssh-host-persistent")
                        .checked(self.persistent_session)
                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                            this.persistent_session = *checked;
                            cx.notify();
                        })),
                ),
            );

        let cancel = Button::new("ssh-host-cancel").outline().label("Cancel");
        let save = Button::new("ssh-host-save").primary().label("Save");
        v_flex()
            .id("ssh-host-form")
            .test_support()
            .gap_3()
            .child(form)
            .children(self.error.clone().map(|error| {
                div()
                    .id("ssh-host-error")
                    .test_support()
                    .role(Role::Alert)
                    .aria_label(error.clone())
                    .text_color(cx.theme().danger)
                    .child(error)
            }))
            .child(
                buttons
                    .child(self.button(cancel, &self.cancel_focus, Self::close_form, cx))
                    .child(self.button(save, &self.save_focus, Self::submit, cx)),
            )
            .into_any_element()
    }
}

/// Opens the form in a dialog: a new host, or `host` to edit.
pub(super) fn open(
    host: Option<&SshHost>,
    on_event: impl Fn(FormEvent, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let form = cx.new(|cx| HostForm::new(host, Rc::new(on_event), window, cx));
    let title = if host.is_some() {
        "Edit SSH host"
    } else {
        "Add SSH host"
    };
    let content = form.clone();
    let id = window.open_dialog(cx, move |dialog, _, _| {
        let submitted = content.clone();
        dialog
            .title(title)
            .w(px(440.0))
            .on_ok(move |_, window, cx| {
                submitted.update(cx, |form, cx| form.submit(window, cx));
                // The form closes itself once Core has accepted the host.
                false
            })
            .child(content.clone())
    });
    form.read(cx).dialog.set(Some(id));
    let alias = form.read(cx).alias.clone();
    alias.update(cx, |alias, cx| alias.focus(window, cx));
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, TestAppContext, WindowBounds, WindowOptions, size};
    use oxide_core::{Core, LockExt as _, SecretError, System};
    use oxide_ui::storage::UiStorage;

    #[derive(Default)]
    struct TestSecrets {
        secrets: Mutex<HashMap<(String, String), String>>,
        unavailable: Option<String>,
    }

    impl System for TestSecrets {
        fn store_secret(
            &self,
            service: &str,
            account: &str,
            secret: &str,
        ) -> Result<(), SecretError> {
            if let Some(reason) = &self.unavailable {
                return Err(SecretError::Unavailable(reason.clone()));
            }
            self.secrets
                .lock_recover()
                .insert((service.to_owned(), account.to_owned()), secret.to_owned());
            Ok(())
        }

        fn load_secret(&self, service: &str, account: &str) -> Result<Option<String>, SecretError> {
            if let Some(reason) = &self.unavailable {
                return Err(SecretError::Unavailable(reason.clone()));
            }
            Ok(self
                .secrets
                .lock_recover()
                .get(&(service.to_owned(), account.to_owned()))
                .cloned())
        }

        fn delete_secret(&self, service: &str, account: &str) -> Result<(), SecretError> {
            if let Some(reason) = &self.unavailable {
                return Err(SecretError::Unavailable(reason.clone()));
            }
            self.secrets
                .lock_recover()
                .remove(&(service.to_owned(), account.to_owned()));
            Ok(())
        }
    }

    fn setup_form(
        cx: &mut TestAppContext,
        secrets: Arc<TestSecrets>,
    ) -> (
        tempfile::TempDir,
        Arc<Core>,
        gpui_kit::AnyWindowHandle,
        Entity<HostForm>,
    ) {
        let dir = tempfile::tempdir().expect("tempdir");
        let core = Arc::new(Core::open(dir.path()).expect("open core"));
        core.set_system(secrets);
        cx.update(|cx| {
            oxide_ui::init(&core, UiStorage::in_memory(), |_| true, cx);
        });
        let (handle, form) = open_form(cx, None);
        (dir, core, handle, form)
    }

    fn open_form(
        cx: &mut TestAppContext,
        host: Option<SshHost>,
    ) -> (gpui_kit::AnyWindowHandle, Entity<HostForm>) {
        let task = cx.update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(640.), px(720.)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    cx.new(|cx| HostForm::new(host.as_ref(), Rc::new(|_, _, _| {}), window, cx))
                },
            )
        });
        cx.run_until_parked();
        use std::future::Future as _;
        let mut task = std::pin::pin!(task);
        match task
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()))
        {
            std::task::Poll::Ready(res) => res.expect("open window"),
            std::task::Poll::Pending => panic!("window did not open"),
        }
    }

    #[gpui_kit::test]
    async fn password_mode_shows_security_warning_validates_and_stores_secret_in_system(
        cx: &mut TestAppContext,
    ) {
        let secrets = Arc::new(TestSecrets::default());
        let (_dir, core, handle, form) = setup_form(cx, Arc::clone(&secrets));

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("ssh-host-password-warning").is_none());
            form.update(cx, |form, cx| {
                form.auth_mode.update(cx, |select, cx| {
                    select.set_selected_value(&SshAuthMode::Password, window, cx);
                });
            });
            window.render_frame(cx);
            assert!(
                window.try_find("ssh-host-password-warning").is_some(),
                "password warning must appear when Password auth is selected"
            );
            assert!(window.try_find("ssh-host-password").is_some());

            form.update(cx, |form, cx| {
                form.alias
                    .update(cx, |input, cx| input.set_value("pw-box", window, cx));
                form.address
                    .update(cx, |input, cx| input.set_value("10.0.0.9", window, cx));
                form.jump_host
                    .update(cx, |input, cx| input.set_value("bastion", window, cx));
                form.default_remote_folder
                    .update(cx, |input, cx| input.set_value("/srv/app", window, cx));
                form.persistent_session = false;
                form.submit(window, cx);
            });
        })
        .expect("update window");
        cx.run_until_parked();

        // Empty password produces inline validation error.
        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(
                gpui_kit::base::test_support::texts(window)
                    .into_iter()
                    .any(|snapshot| snapshot.visible()
                        && snapshot.text() == "Password is required for password authentication."),
                "missing password must show inline error"
            );
            form.update(cx, |form, cx| {
                form.password
                    .update(cx, |input, cx| input.set_value("my-secret", window, cx));
                form.submit(window, cx);
            });
        })
        .expect("update window");
        cx.run_until_parked();

        let hosts = core.oxide_ssh_hosts().expect("hosts");
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts[0].alias, "pw-box");
        assert_eq!(hosts[0].auth_mode, SshAuthMode::Password);
        assert_eq!(hosts[0].jump_host.as_deref(), Some("bastion"));
        assert_eq!(hosts[0].default_remote_folder.as_deref(), Some("/srv/app"));
        assert!(!hosts[0].persistent_session);
        assert_eq!(
            core.load_ssh_password(&hosts[0].id).expect("load"),
            Some("my-secret".to_owned())
        );

        // Editing the host keeps its password unless a new one is typed, and the field says so.
        let placeholder = |cx: &mut TestAppContext| {
            let (_, form) = open_form(cx, Some(hosts[0].clone()));
            cx.run_until_parked();
            form.read_with(cx, |form, cx| {
                form.password
                    .read(cx)
                    .presentation()
                    .placeholder()
                    .to_string()
            })
        };
        assert_eq!(placeholder(cx), "Leave blank to keep saved password");

        core.delete_ssh_password(&hosts[0].id).expect("delete");
        assert_eq!(placeholder(cx), "Enter password");
    }

    #[gpui_kit::test]
    async fn unavailable_keyring_shows_error_and_does_not_save_host(cx: &mut TestAppContext) {
        let secrets = Arc::new(TestSecrets {
            unavailable: Some("No unlocked Linux Secret Service keyring is available.".into()),
            ..Default::default()
        });
        let (_dir, core, handle, form) = setup_form(cx, secrets);

        cx.update_window(handle, |_, window, cx| {
            form.update(cx, |form, cx| {
                form.auth_mode.update(cx, |select, cx| {
                    select.set_selected_value(&SshAuthMode::Password, window, cx);
                });
                form.alias
                    .update(cx, |input, cx| input.set_value("pw-box", window, cx));
                form.address
                    .update(cx, |input, cx| input.set_value("10.0.0.9", window, cx));
                form.password
                    .update(cx, |input, cx| input.set_value("my-secret", window, cx));
                form.submit(window, cx);
            });
        })
        .expect("update window");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let error = window.find("ssh-host-error");
            assert!(
                error
                    .label()
                    .unwrap_or_default()
                    .contains("Secret Service keyring")
            );
        })
        .expect("update window");
        assert_eq!(core.oxide_ssh_hosts().expect("hosts"), []);
    }
}
