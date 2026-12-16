//! The SSH hosts of `~/.ssh/config` and the command that connects to one (ADR-0031).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "integration tests: a failed unwrap is a test failure"
)]

use std::path::Path;

use oxide_core::{Core, SshHost, SshHostDraft};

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
