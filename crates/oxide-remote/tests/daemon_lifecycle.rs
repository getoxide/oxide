#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration tests: a failed unwrap or panic is a test failure"
)]

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use oxide_platform::remote::{bind_socket, connect_socket};
use oxide_remote::daemon::RemoteDaemon;
use oxide_remote::protocol::{
    ClientMessage, DaemonMessage, PROTOCOL_VERSION, read_daemon_message, write_client_message,
};
use tempfile::tempdir;

fn read_until<F>(
    stream: &mut oxide_platform::remote::RemoteStream,
    timeout: Duration,
    mut pred: F,
) -> DaemonMessage
where
    F: FnMut(&DaemonMessage) -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(msg) = read_daemon_message(stream).unwrap()
            && pred(&msg)
        {
            return msg;
        }
    }
    panic!("timed out waiting for expected DaemonMessage");
}

#[test]
fn daemon_preserves_raw_sequences_and_survives_detach_reattach_until_close() {
    let dir = tempdir().unwrap();
    let sock_path = dir.path().join("remote").join("daemon.sock");
    if cfg!(windows) {
        let Err(err) = bind_socket(&sock_path) else {
            panic!("expected Unsupported on Windows");
        };
        assert_eq!(err.kind(), std::io::ErrorKind::Unsupported);
        return;
    }
    let listener = bind_socket(&sock_path).unwrap();
    let daemon = Arc::new(RemoteDaemon::new());
    let daemon_for_thread = Arc::clone(&daemon);
    thread::spawn(move || {
        oxide_platform::diag::best_effort(
            "serve oxide-remote test listener",
            daemon_for_thread.serve_listener(&listener),
        );
    });

    // Client 1: connect, hello, create session, attach, send raw sequences.
    let session_id = {
        let mut c1 = connect_socket(&sock_path).unwrap();
        write_client_message(
            &mut c1,
            &ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
            },
        )
        .unwrap();
        let welcome = read_until(&mut c1, Duration::from_secs(5), |m| {
            matches!(m, DaemonMessage::Welcome { .. })
        });
        assert!(matches!(welcome, DaemonMessage::Welcome { .. }));

        write_client_message(
            &mut c1,
            &ClientMessage::CreateSession {
                cols: 80,
                rows: 24,
                cwd: None,
                shell: Some("/bin/sh".to_owned()),
            },
        )
        .unwrap();
        let session_id = match read_until(&mut c1, Duration::from_secs(5), |m| {
            matches!(m, DaemonMessage::SessionCreated { .. })
        }) {
            DaemonMessage::SessionCreated { session } => session.session_id,
            other => panic!("expected SessionCreated, got {other:?}"),
        };

        write_client_message(
            &mut c1,
            &ClientMessage::AttachSession {
                session_id: session_id.clone(),
                cols: 80,
                rows: 24,
            },
        )
        .unwrap();
        let _ = read_until(&mut c1, Duration::from_secs(5), |m| {
            matches!(m, DaemonMessage::Attached { .. })
        });

        // Set shell var, emit KKP + OSC 7501 + OSC 2 + marker.
        write_client_message(
            &mut c1,
            &ClientMessage::Input {
                session_id: session_id.clone(),
                data: b"OXIDE_PERSIST=alive42\nprintf '\\033[>1u\\033]7501;working\\007\\033]2;remote-sh\\007MARKER_ONE\\n'\n".to_vec(),
            },
        )
        .unwrap();

        let mut received = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(DaemonMessage::Output { data, .. }) = read_daemon_message(&mut c1).unwrap()
            {
                received.extend_from_slice(&data);
                if received
                    .windows(b"MARKER_ONE".len())
                    .any(|w| w == b"MARKER_ONE")
                    && received
                        .windows(b"\x1b[>1u".len())
                        .any(|w| w == b"\x1b[>1u")
                {
                    break;
                }
            }
        }
        assert!(
            received
                .windows(b"\x1b[>1u".len())
                .any(|w| w == b"\x1b[>1u"),
            "expected raw KKP sequence in output: {:?}",
            String::from_utf8_lossy(&received)
        );
        assert!(
            received
                .windows(b"\x1b]7501;working\x07".len())
                .any(|w| w == b"\x1b]7501;working\x07"),
            "expected raw OSC 7501 in output"
        );
        session_id
    };
    // Simulate forced network drop by letting c1 go out of scope without CloseSession.
    thread::sleep(Duration::from_millis(50));

    // Client 2: connect, list sessions, reattach, verify scrollback + state + live shell var.
    let mut c2 = connect_socket(&sock_path).unwrap();
    write_client_message(
        &mut c2,
        &ClientMessage::Hello {
            protocol_version: PROTOCOL_VERSION,
        },
    )
    .unwrap();
    let _ = read_until(&mut c2, Duration::from_secs(5), |m| {
        matches!(m, DaemonMessage::Welcome { .. })
    });

    write_client_message(&mut c2, &ClientMessage::ListSessions).unwrap();
    let list = read_until(&mut c2, Duration::from_secs(5), |m| {
        matches!(m, DaemonMessage::SessionList { .. })
    });
    match list {
        DaemonMessage::SessionList { sessions } => {
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0].session_id, session_id);
            assert!(sessions[0].alive);
        }
        other => panic!("expected SessionList, got {other:?}"),
    }

    write_client_message(
        &mut c2,
        &ClientMessage::AttachSession {
            session_id: session_id.clone(),
            cols: 100,
            rows: 30,
        },
    )
    .unwrap();
    match read_until(&mut c2, Duration::from_secs(5), |m| {
        matches!(m, DaemonMessage::Attached { .. })
    }) {
        DaemonMessage::Attached {
            scrollback, state, ..
        } => {
            assert!(
                scrollback
                    .windows(b"MARKER_ONE".len())
                    .any(|w| w == b"MARKER_ONE"),
                "expected scrollback replay"
            );
            assert_eq!(state.kkp_flags, 1);
            assert_eq!(state.last_osc_7501.as_deref(), Some("working"));
            assert_eq!(state.last_title.as_deref(), Some("remote-sh"));
        }
        other => panic!("expected Attached, got {other:?}"),
    }

    write_client_message(
        &mut c2,
        &ClientMessage::Input {
            session_id: session_id.clone(),
            data: b"echo $OXIDE_PERSIST\n".to_vec(),
        },
    )
    .unwrap();
    let mut after_reattach = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Some(DaemonMessage::Output { data, .. }) = read_daemon_message(&mut c2).unwrap() {
            after_reattach.extend_from_slice(&data);
            if after_reattach
                .windows(b"alive42".len())
                .any(|w| w == b"alive42")
            {
                break;
            }
        }
    }
    assert!(
        after_reattach
            .windows(b"alive42".len())
            .any(|w| w == b"alive42")
    );

    // Explicit CloseSession terminates the PTY and removes it.
    write_client_message(&mut c2, &ClientMessage::CloseSession { session_id }).unwrap();
    let _ = read_until(&mut c2, Duration::from_secs(5), |m| {
        matches!(m, DaemonMessage::SessionClosed { .. })
    });

    write_client_message(&mut c2, &ClientMessage::ListSessions).unwrap();
    match read_until(&mut c2, Duration::from_secs(5), |m| {
        matches!(m, DaemonMessage::SessionList { .. })
    }) {
        DaemonMessage::SessionList { sessions } => assert!(sessions.is_empty()),
        other => panic!("expected SessionList, got {other:?}"),
    }
}
