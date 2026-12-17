//! The form that adds or edits an SSH host of Oxide (ADR-0034). It has no field for a password
//! or a passphrase: `ssh` asks for them in the Terminal. Core checks every field.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{Confirm, DialogId};
use gpui_kit::component::form::{field, v_form};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::select::{SearchableVec, Select, SelectItem, SelectState};
use gpui_kit::component::{ActiveTheme as _, IndexPath, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Role, SharedString, StatefulInteractiveElement as _, Styled as _,
    TestSupportExt as _, Window, div, px,
};
use oxide_core::{SshHost, SshHostDraft, SshKeyFile};

use oxide_ui::bridge::run_core_in;

/// What the form tells the item that opened it.
pub(super) enum FormEvent {
    /// The hosts changed.
    Saved,
    /// *Connect* to the host that was just added.
    Connect(String),
}

type FormHandler = Rc<dyn Fn(FormEvent, &mut Window, &mut App)>;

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

fn alias_error(alias: &str) -> Option<SharedString> {
    alias.is_empty().then(|| "Alias is required.".into())
}

fn address_error(address: &str) -> Option<SharedString> {
    address.is_empty().then(|| "Address is required.".into())
}

fn port_error(port: &str) -> Option<SharedString> {
    let valid = !port.is_empty()
        && port.bytes().all(|byte| byte.is_ascii_digit())
        && port.parse::<u16>().is_ok_and(|port| port != 0);
    (!valid).then(|| "Port must be a number from 1 to 65535.".into())
}

fn clear_error_on_valid_change(
    input: &Entity<InputState>,
    validate: fn(&str) -> Option<SharedString>,
    slot: fn(&mut HostForm) -> &mut Option<SharedString>,
    cx: &mut Context<HostForm>,
) {
    cx.subscribe(input, move |this, input, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change)
            && slot(this).is_some()
            && validate(input.read(cx).value().as_ref()).is_none()
        {
            *slot(this) = None;
            cx.notify();
        }
    })
    .detach();
}

struct HostForm {
    /// The alias of the host being edited; `None` for a new one.
    previous: Option<String>,
    alias: Entity<InputState>,
    address: Entity<InputState>,
    user: Entity<InputState>,
    port: Entity<InputState>,
    key_file: Entity<SelectState<SearchableVec<KeyChoice>>>,
    alias_error: Option<SharedString>,
    address_error: Option<SharedString>,
    port_error: Option<SharedString>,
    error: Option<SharedString>,
    saving: bool,
    /// The alias of the host that was just added, which the form now offers to connect to.
    added: Option<String>,
    cancel_focus: FocusHandle,
    save_focus: FocusHandle,
    connect_focus: FocusHandle,
    dialog: Rc<Cell<Option<DialogId>>>,
    on_event: FormHandler,
}

impl HostForm {
    fn new(
        host: Option<&SshHost>,
        on_event: FormHandler,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let draft = host.map_or_else(
            || SshHostDraft {
                port: "22".into(),
                ..SshHostDraft::default()
            },
            SshHostDraft::from,
        );
        let mut input = |value: String, placeholder: &'static str| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(value)
            })
        };
        let alias = input(draft.alias, "prod");
        let address = input(draft.address, "server.example.com");
        let user = input(draft.user, "deploy");
        let port = input(draft.port, "22");
        let current = draft.key_file;
        let key_file = cx.new(|cx| {
            let mut select = SelectState::new(
                key_choices(Vec::new(), &current),
                Some(IndexPath::default().row(usize::from(!current.is_empty()))),
                window,
                cx,
            );
            select.set_selected_value(&current.clone().into(), window, cx);
            select
        });
        run_core_in(
            window,
            cx,
            |core| core.ssh_key_files(),
            move |this: &mut Self, files, window, cx| {
                this.key_file.update(cx, |select, cx| {
                    let chosen = select
                        .selected_value()
                        .cloned()
                        .unwrap_or_else(|| current.clone().into());
                    select.set_items(key_choices(files, &current), window, cx);
                    select.set_selected_value(&chosen, window, cx);
                });
            },
        )
        .detach();

        clear_error_on_valid_change(&alias, alias_error, |this| &mut this.alias_error, cx);
        clear_error_on_valid_change(&address, address_error, |this| &mut this.address_error, cx);
        clear_error_on_valid_change(&port, port_error, |this| &mut this.port_error, cx);

        Self {
            previous: host.map(|host| host.alias.clone()),
            alias,
            address,
            user,
            port,
            key_file,
            alias_error: None,
            address_error: None,
            port_error: None,
            error: None,
            saving: false,
            added: None,
            cancel_focus: cx.focus_handle().tab_stop(true),
            save_focus: cx.focus_handle().tab_stop(true),
            connect_focus: cx.focus_handle().tab_stop(true),
            dialog: Rc::default(),
            on_event,
        }
    }

    /// What Enter does: saves the host, or connects to the one just added.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(alias) = self.added.take() {
            self.close(window, cx);
            self.tell(FormEvent::Connect(alias), window, cx);
            return;
        }
        if self.saving || self.dialog.get().is_none() {
            return;
        }
        let value = |input: &Entity<InputState>| input.read(cx).value().to_string();
        let draft = SshHostDraft {
            alias: value(&self.alias),
            address: value(&self.address),
            user: value(&self.user),
            port: value(&self.port),
            key_file: self
                .key_file
                .read(cx)
                .selected_value()
                .map(ToString::to_string)
                .unwrap_or_default(),
        };
        self.alias_error = alias_error(&draft.alias);
        self.address_error = address_error(&draft.address);
        self.port_error = port_error(&draft.port);
        self.error = None;
        if self.alias_error.is_some() || self.address_error.is_some() || self.port_error.is_some() {
            cx.notify();
            return;
        }
        self.saving = true;
        let previous = self.previous.clone();
        run_core_in(
            window,
            cx,
            move |core| core.save_ssh_host(previous.as_deref(), &draft),
            |this: &mut Self, saved, window, cx| {
                this.saving = false;
                match saved {
                    Ok(host) => {
                        this.error = None;
                        this.tell(FormEvent::Saved, window, cx);
                        if this.previous.is_some() {
                            this.close(window, cx);
                        } else {
                            this.added = Some(host.alias);
                            this.connect_focus.focus(window, cx);
                        }
                    }
                    Err(error) => this.error = Some(error.to_string().into()),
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

        let input = |id: &'static str, state: &Entity<InputState>| {
            div().id(id).test_support().child(Input::new(state))
        };
        let cancel = Button::new("ssh-host-cancel").outline().label("Cancel");
        let save = Button::new("ssh-host-save").primary().label("Save");
        v_flex()
            .id("ssh-host-form")
            .test_support()
            .gap_3()
            .child(
                v_form()
                    .child(
                        field()
                            .label("Alias")
                            .when_some(self.alias_error.clone(), |field, error| field.error(error))
                            .child(input("ssh-host-alias", &self.alias)),
                    )
                    .child(
                        field()
                            .label("Address")
                            .when_some(self.address_error.clone(), |field, error| {
                                field.error(error)
                            })
                            .child(input("ssh-host-address", &self.address)),
                    )
                    .child(
                        field()
                            .label("User (optional)")
                            .child(input("ssh-host-user", &self.user)),
                    )
                    .child(
                        field()
                            .label("Port")
                            .when_some(self.port_error.clone(), |field, error| field.error(error))
                            .child(input("ssh-host-port", &self.port)),
                    )
                    .child(
                        field().label("Key file (optional)").child(
                            div()
                                .id("ssh-host-key")
                                .test_support()
                                .child(Select::new(&self.key_file)),
                        ),
                    ),
            )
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

impl HostForm {
    fn close_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.close(window, cx);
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
            .w(px(420.0))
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
