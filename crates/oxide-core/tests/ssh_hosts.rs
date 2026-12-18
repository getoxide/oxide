//! The SSH hosts of `~/.ssh/config` and the command that connects to one (ADR-0034).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a failed unwrap is a test failure"
)]

mod support;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use oxide_core::{
    Core, LockExt as _, SecretError, ShellKind, SshAuthMode, SshConfigHost, SshHost, SshHostDraft,
    SshHostValidation, System, TerminalSettings,
};

fn open(config: &str) -> (tempfile::TempDir, tempfile::TempDir, Core) {
    let home = tempfile::tempdir().unwrap();
    let user_home = tempfile::tempdir().unwrap();
    std::fs::create_dir(user_home.path().join(".ssh")).unwrap();
    std::fs::write(user_home.path().join(".ssh/config"), config).unwrap();
    let core = Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    (home, user_home, core)
}

fn snapshot(path: &Path) -> (Vec<u8>, std::time::SystemTime) {
    (
        std::fs::read(path).unwrap(),
        std::fs::metadata(path).unwrap().modified().unwrap(),
    )
}

#[test]
fn hosts_are_the_concrete_aliases_of_the_config_and_its_includes() {
    let (_home, user_home, core) =
        open("Include extra\nHost prod *.internal !bad\n  HostName example.com\nHost staging\n");
    std::fs::write(user_home.path().join(".ssh/extra"), "Host bastion\n").unwrap();
    let config = user_home.path().join(".ssh/config");
    let before = snapshot(&config);

    assert_eq!(core.ssh_hosts(), ["bastion", "prod", "staging"]);
    assert_eq!(core.ssh_command("prod").unwrap(), "ssh -- 'prod'");

    assert_eq!(snapshot(&config), before);
    assert_eq!(
        std::fs::read_dir(user_home.path().join(".ssh"))
            .unwrap()
            .count(),
        2
    );
}

#[test]
fn only_a_listed_host_gets_a_command() {
    let (_home, _user_home, core) = open("Host prod\n");
    assert!(core.ssh_command("other").is_err());
    assert!(core.ssh_command("prod; touch x").is_err());
}

#[test]
fn an_alias_with_a_control_character_is_refused() {
    // It would be typed into the shell, where it acts as a key.
    let (_home, _user_home, core) = open("Host \"a\u{3}b\"\n");
    assert_eq!(core.ssh_hosts(), ["a\u{3}b"]);
    assert!(core.ssh_command("a\u{3}b").is_err());
}

/// The quoted alias reaches the program as one argument in the real shell of a Terminal.
#[test]
fn a_hostile_alias_stays_one_argument_in_a_real_shell() {
    use std::time::{Duration, Instant};

    // The line below is for zsh and bash; PowerShell quoting is pinned by the unit test.
    if cfg!(windows) {
        return;
    }

    let alias = "a b;$(touch pwned)`id`'q'&|>x!";
    // In double quotes, the config keeps every one of these characters as part of the alias.
    let (_home, user_home, core) = open(&format!("Host \"{alias}\"\n"));
    assert_eq!(core.ssh_hosts(), [alias]);

    let command = core.ssh_command(alias).unwrap();
    let shell = core.start_block_terminal(None).unwrap();
    let output = core.subscribe_terminal(shell.id).unwrap();
    core.run_terminal_block(
        shell.id,
        &command.replacen("ssh", "printf '<%s>\\n'", 1),
        "blk-1",
    )
    .unwrap();

    let expected = format!("<-->\r\n<{alias}>");
    let mut seen = String::new();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !seen.contains(&expected) && Instant::now() < deadline {
        match output.try_recv() {
            Ok(chunk) => seen.push_str(&String::from_utf8_lossy(&chunk)),
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    core.close_all_terminals();
    assert!(seen.contains(&expected), "{seen:?}");
    assert!(!user_home.path().join("pwned").exists());
}

fn draft(alias: &str) -> SshHostDraft {
    SshHostDraft {
        alias: alias.into(),
        address: "example.com".into(),
        user: String::new(),
        port: "22".into(),
        key_file: String::new(),
        ..SshHostDraft::default()
    }
}

#[test]
fn an_added_host_is_edited_and_deleted_across_reopens() {
    let (home, user_home, core) = open("Host prod\n");
    assert_eq!(core.oxide_ssh_hosts().unwrap(), []);

    let saved = core.save_ssh_host(None, &draft("box")).unwrap();
    assert!(!saved.id.is_empty());
    assert_eq!(
        saved,
        SshHost {
            id: saved.id.clone(),
            alias: "box".into(),
            address: "example.com".into(),
            user: None,
            port: 22,
            auth_mode: SshAuthMode::Agent,
            key_file: None,
            jump_host: None,
            default_remote_folder: None,
            persistent_session: true,
        }
    );
    core.save_ssh_host(None, &draft("other")).unwrap();
    drop(core);

    let reopen = || Core::open_with_user_home(home.path(), user_home.path()).unwrap();
    let core = reopen();
    assert_eq!(core.oxide_ssh_hosts().unwrap()[0], saved);

    let mut edited = draft("renamed");
    edited.user = "deploy".into();
    edited.port = "2222".into();
    core.save_ssh_host(Some("box"), &edited).unwrap();
    drop(core);

    let core = reopen();
    let hosts = core.oxide_ssh_hosts().unwrap();
    assert_eq!(hosts.len(), 2);
    assert_eq!(
        (
            hosts[0].alias.as_str(),
            hosts[0].user.as_deref(),
            hosts[0].port
        ),
        ("renamed", Some("deploy"), 2222)
    );

    core.delete_ssh_host("renamed").unwrap();
    drop(core);
    let aliases: Vec<_> = reopen()
        .oxide_ssh_hosts()
        .unwrap()
        .into_iter()
        .map(|host| host.alias)
        .collect();
    assert_eq!(aliases, ["other"]);
    assert_eq!(
        std::fs::read_dir(user_home.path().join(".ssh"))
            .unwrap()
            .count(),
        1,
        "nothing is written under ~/.ssh"
    );
}

/// The message of the refusal to save `draft`, which leaves nothing saved.
fn refusal(core: &Core, draft: &SshHostDraft) -> String {
    let before = core.oxide_ssh_hosts().unwrap();
    let error = core.save_ssh_host(None, draft).unwrap_err().to_string();
    assert_eq!(core.oxide_ssh_hosts().unwrap(), before);
    error
}

#[test]
fn a_bad_alias_is_refused() {
    let (_home, _user_home, core) = open("");
    for (alias, why) in [
        ("", "Alias is required"),
        ("-oProxyCommand=x", "Alias"),
        ("two words", "Alias"),
        ("a;b", "Alias"),
        (&"a".repeat(65), "Alias"),
    ] {
        let error = refusal(&core, &draft(alias));
        assert!(error.contains(why), "{alias:?}: {error}");
    }
    core.save_ssh_host(None, &draft(&"a".repeat(64))).unwrap();
    core.save_ssh_host(None, &draft("Box_1.lan-2")).unwrap();
}

#[test]
fn an_alias_is_unique_across_both_sources() {
    let (_home, _user_home, core) = open("Host prod\n");
    core.save_ssh_host(None, &draft("box")).unwrap();
    for alias in ["prod", "box"] {
        let error = refusal(&core, &draft(alias));
        assert!(error.contains("already"), "{alias}: {error}");
    }
    // A host keeps its own alias when it is edited, and cannot take another one's.
    core.save_ssh_host(Some("box"), &draft("box")).unwrap();
    core.save_ssh_host(None, &draft("two")).unwrap();
    assert!(core.save_ssh_host(Some("two"), &draft("box")).is_err());
    assert!(core.save_ssh_host(Some("two"), &draft("prod")).is_err());
}

#[test]
fn a_bad_address_is_refused() {
    let (_home, _user_home, core) = open("");
    let label = "a".repeat(63);
    let long = [label.as_str(); 4].join(".");
    for address in [
        "",
        "-oProxyCommand=x",
        "two words",
        "host;id",
        "user@host",
        "host:22",
        "a..b",
        "-a.example.com",
        "999.999.999.999",
        &long,
    ] {
        let mut host = draft("box");
        host.address = address.into();
        let error = refusal(&core, &host);
        assert!(error.contains("Address"), "{address:?}: {error}");
    }
    for (alias, address) in [
        ("a", "localhost"),
        ("b", "db_1.internal.example.com."),
        ("c", "192.168.1.10"),
        ("d", "::1"),
        ("e", "2001:db8::2"),
    ] {
        let mut host = draft(alias);
        host.address = address.into();
        core.save_ssh_host(None, &host).unwrap();
    }
}

#[test]
fn a_bad_user_is_refused() {
    let (_home, _user_home, core) = open("");
    for user in ["-root", "two words", "a@b", "a;b", "$(id)"] {
        let mut host = draft("box");
        host.user = user.into();
        let error = refusal(&core, &host);
        assert!(error.contains("User"), "{user:?}: {error}");
    }
}

#[test]
fn a_port_outside_1_to_65535_is_refused() {
    let (_home, _user_home, core) = open("");
    for port in ["", "0", "65536", "-1", "22a"] {
        let mut host = draft("box");
        host.port = port.into();
        let error = refusal(&core, &host);
        assert!(error.contains("Port"), "{port:?}: {error}");
    }
    let mut host = draft("box");
    host.port = "65535".into();
    assert_eq!(core.save_ssh_host(None, &host).unwrap().port, 65535);
}

#[test]
fn a_key_file_must_be_a_file_under_dot_ssh() {
    let (_home, user_home, core) = open("");
    let ssh = user_home.path().join(".ssh");
    let outside = user_home.path().join("outside");
    std::fs::write(&outside, "k").unwrap();
    std::fs::create_dir(ssh.join("keys")).unwrap();
    std::fs::write(ssh.join("keys/id_test"), "k").unwrap();
    let mut refused = vec![
        outside.clone(),
        ssh.join("missing"),
        ssh.join("keys"),
        ssh.join("../outside"),
        "keys/id_test".into(),
    ];
    // A symlink needs a privilege on Windows that a test run may not have.
    if support::unix_only("a symlink that escapes ~/.ssh") {
        support::symlink(&outside, &ssh.join("escape"));
        refused.push(ssh.join("escape"));
    }
    for path in refused {
        let mut host = draft("box");
        host.auth_mode = SshAuthMode::KeyFile;
        host.key_file = path.to_str().unwrap().into();
        let error = refusal(&core, &host);
        assert!(error.contains("Key file"), "{path:?}: {error}");
    }

    let mut host = draft("box");
    host.auth_mode = SshAuthMode::KeyFile;
    host.key_file = ssh.join("keys/id_test").to_str().unwrap().into();
    let saved = core.save_ssh_host(None, &host).unwrap();
    assert!(Path::new(&saved.key_file.unwrap()).ends_with(".ssh/keys/id_test"));
}

#[test]
fn an_added_host_gets_a_command_quoted_for_the_terminal_shell() {
    let (_home, user_home, core) = open("");
    let key = user_home.path().join(".ssh/my key");
    std::fs::write(&key, "k").unwrap();
    let mut host = draft("box");
    host.user = "deploy".into();
    host.port = "2222".into();
    host.auth_mode = SshAuthMode::KeyFile;
    host.key_file = key.to_str().unwrap().into();
    let saved = core.save_ssh_host(None, &host).unwrap();
    let saved_key = saved.key_file.unwrap();
    core.save_ssh_host(None, &draft("plain")).unwrap();

    for shell in [ShellKind::Default, ShellKind::PowerShell] {
        if shell != ShellKind::Default && !support::windows_only("PowerShell is a Windows choice") {
            continue;
        }
        core.set_terminal_settings(TerminalSettings {
            shell,
            ..TerminalSettings::default()
        })
        .unwrap();
        assert_eq!(
            core.oxide_ssh_command("box").unwrap(),
            format!("ssh -p 2222 -l 'deploy' -i '{saved_key}' -- 'example.com'")
        );
        assert_eq!(
            core.oxide_ssh_command("plain").unwrap(),
            "ssh -p 22 -- 'example.com'"
        );
    }
    assert!(core.oxide_ssh_command("prod").is_err());

    // What was checked when the host was saved is checked again before it is typed.
    std::fs::remove_file(&key).unwrap();
    let error = core.oxide_ssh_command("box").unwrap_err().to_string();
    assert!(error.contains("Key file"), "{error}");
}

#[test]
fn the_key_files_on_offer_are_those_a_host_can_be_saved_with() {
    let (_home, user_home, core) = open("");
    let ssh = user_home.path().join(".ssh");
    std::fs::create_dir(ssh.join("keys")).unwrap();
    for name in [
        "id_ed25519",
        "id_ed25519.pub",
        "known_hosts",
        "known_hosts.old",
        "authorized_keys",
        ".DS_Store",
        "keys/work",
    ] {
        std::fs::write(ssh.join(name), "k").unwrap();
    }
    if support::unix_only("a symlink that escapes ~/.ssh") {
        let outside = user_home.path().join("outside");
        std::fs::write(&outside, "k").unwrap();
        support::symlink(&outside, &ssh.join("escape"));
    }

    let files = core.ssh_key_files();
    let names: Vec<&str> = files.iter().map(|key| key.name.as_str()).collect();
    assert_eq!(names, ["id_ed25519", "keys/work"]);
    for (index, key) in files.iter().enumerate() {
        let mut host = draft(&format!("box{index}"));
        host.auth_mode = SshAuthMode::KeyFile;
        host.key_file.clone_from(&key.path);
        assert_eq!(
            core.save_ssh_host(None, &host).unwrap().key_file.as_ref(),
            Some(&key.path)
        );
    }
}

#[derive(Default)]
struct InMemorySecretSystem {
    secrets: Mutex<HashMap<(String, String), String>>,
    unavailable: Option<String>,
}

impl System for InMemorySecretSystem {
    fn store_secret(&self, service: &str, account: &str, secret: &str) -> Result<(), SecretError> {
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

#[test]
fn ssh_config_hosts_parses_details_and_refuses_match_exec() {
    let config = "\
Include conf.d/*.conf
Host prod
  HostName 10.0.0.5
  User deploy
  Port 2222
  IdentityFile ~/.ssh/id_prod
  ProxyJump bastion
Match exec \"touch pwned\"
  User root
  Port 9999
Host *
  User fallback
  Port 2200
";
    let (_home, user_home, core) = open(config);
    let conf_d = user_home.path().join(".ssh/conf.d");
    std::fs::create_dir_all(&conf_d).unwrap();
    std::fs::write(
        conf_d.join("staging.conf"),
        "Host staging\n  HostName staging.example.com\n",
    )
    .unwrap();

    let hosts = core.ssh_config_hosts();
    assert_eq!(
        hosts,
        vec![
            SshConfigHost {
                alias: "staging".into(),
                hostname: Some("staging.example.com".into()),
                user: Some("fallback".into()),
                port: Some(2200),
                identity_file: None,
                proxy_jump: None,
            },
            SshConfigHost {
                alias: "prod".into(),
                hostname: Some("10.0.0.5".into()),
                user: Some("deploy".into()),
                port: Some(2222),
                identity_file: Some("~/.ssh/id_prod".into()),
                proxy_jump: Some("bastion".into()),
            },
        ]
    );
    assert!(!user_home.path().join("pwned").exists());
}

#[test]
fn password_auth_uses_system_secret_store_never_sqlite_and_cleans_up_on_switch_or_delete() {
    let (home, _user_home, core) = open("");
    let secrets = Arc::new(InMemorySecretSystem::default());
    core.set_system(secrets);

    let mut host_draft = draft("pwbox");
    host_draft.auth_mode = SshAuthMode::Password;
    host_draft.password = "super-secret-pw".into();
    host_draft.jump_host = "bastion".into();
    host_draft.default_remote_folder = "/srv/app".into();
    host_draft.persistent_session = false;

    let saved = core.save_ssh_host(None, &host_draft).unwrap();
    assert_eq!(saved.auth_mode, SshAuthMode::Password);
    assert_eq!(
        core.load_ssh_password(&saved.id).unwrap(),
        Some("super-secret-pw".to_owned())
    );

    // Password must never appear in the SQLite database file.
    let db_bytes = std::fs::read(home.path().join("oxide.db")).unwrap();
    assert!(
        !String::from_utf8_lossy(&db_bytes).contains("super-secret-pw"),
        "password leaked into sqlite database"
    );

    // Editing without typing a new password preserves the existing stored secret.
    let mut edit_keep = SshHostDraft::from(&saved);
    assert_eq!(edit_keep.password, "");
    edit_keep.alias = "pwbox-renamed".into();
    let renamed = core.save_ssh_host(Some("pwbox"), &edit_keep).unwrap();
    assert_eq!(renamed.id, saved.id);
    assert_eq!(
        core.load_ssh_password(&renamed.id).unwrap(),
        Some("super-secret-pw".to_owned())
    );

    // Switching away from Password auth removes the stored secret immediately.
    let mut switch_to_agent = SshHostDraft::from(&renamed);
    switch_to_agent.auth_mode = SshAuthMode::Agent;
    core.save_ssh_host(Some("pwbox-renamed"), &switch_to_agent)
        .unwrap();
    assert_eq!(core.load_ssh_password(&renamed.id).unwrap(), None);

    // Re-save as Password, then delete host -> secret is removed immediately.
    let mut back_to_pw = SshHostDraft::from(&renamed);
    back_to_pw.auth_mode = SshAuthMode::Password;
    back_to_pw.password = "second-pw".into();
    core.save_ssh_host(Some("pwbox-renamed"), &back_to_pw)
        .unwrap();
    assert_eq!(
        core.load_ssh_password(&renamed.id).unwrap(),
        Some("second-pw".to_owned())
    );
    core.delete_ssh_host("pwbox-renamed").unwrap();
    assert_eq!(core.load_ssh_password(&renamed.id).unwrap(), None);
}

#[test]
fn unavailable_linux_keyring_refuses_to_save_password_host_without_plaintext_fallback() {
    let (_home, _user_home, core) = open("");
    core.set_system(Arc::new(InMemorySecretSystem {
        unavailable: Some("No unlocked Linux Secret Service keyring is available.".into()),
        ..Default::default()
    }));

    let mut host_draft = draft("pwbox");
    host_draft.auth_mode = SshAuthMode::Password;
    host_draft.password = "secret".into();

    let err = core
        .save_ssh_host(None, &host_draft)
        .unwrap_err()
        .to_string();
    assert!(err.contains("Secret Service keyring"), "{err}");
    assert_eq!(core.oxide_ssh_hosts().unwrap(), []);
}

#[test]
fn validate_ssh_host_draft_reports_per_field_errors() {
    let (_home, _user_home, core) = open("Host taken\n");
    let bad = SshHostDraft {
        alias: "-bad".into(),
        address: "not valid host!".into(),
        user: "-baduser".into(),
        port: "99999".into(),
        auth_mode: SshAuthMode::Password,
        key_file: String::new(),
        password: String::new(),
        jump_host: "bad jump".into(),
        default_remote_folder: "/bad\nfolder".into(),
        persistent_session: true,
    };
    let validation: SshHostValidation = core.validate_ssh_host_draft(None, &bad);
    assert!(!validation.is_valid());
    assert!(validation.alias.is_some());
    assert!(validation.address.is_some());
    assert!(validation.user.is_some());
    assert!(validation.port.is_some());
    assert!(validation.password.is_some());
    assert!(validation.jump_host.is_some());
    assert!(validation.default_remote_folder.is_some());
}

#[test]
fn legacy_ssh_host_json_deserializes_with_backwards_compatible_defaults() {
    let raw =
        r#"{"alias":"old","address":"10.0.0.1","user":"u","port":22,"keyFile":"/h/.ssh/id_rsa"}"#;
    let host: SshHost = serde_json::from_str(raw).unwrap();
    assert_eq!(host.id, "legacy-old");
    assert_eq!(host.auth_mode, SshAuthMode::KeyFile);
    assert!(host.persistent_session);
}
