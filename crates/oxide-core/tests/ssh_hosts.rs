//! The SSH hosts of `~/.ssh/config` and the command that connects to one (ADR-0031).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a failed unwrap is a test failure"
)]

mod support;

use std::path::Path;

use oxide_core::{Core, ShellKind, SshHost, SshHostDraft, TerminalSettings};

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
    }
}

#[test]
fn an_added_host_is_edited_and_deleted_across_reopens() {
    let (home, user_home, core) = open("Host prod\n");
    assert_eq!(core.oxide_ssh_hosts().unwrap(), []);

    let saved = core.save_ssh_host(None, &draft("box")).unwrap();
    assert_eq!(
        saved,
        SshHost {
            alias: "box".into(),
            address: "example.com".into(),
            user: None,
            port: 22,
            key_file: None,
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
        host.key_file = path.to_str().unwrap().into();
        let error = refusal(&core, &host);
        assert!(error.contains("Key file"), "{path:?}: {error}");
    }

    let mut host = draft("box");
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
        host.key_file.clone_from(&key.path);
        assert_eq!(
            core.save_ssh_host(None, &host).unwrap().key_file.as_ref(),
            Some(&key.path)
        );
    }
}
