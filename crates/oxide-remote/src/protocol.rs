//! Length-prefixed binary wire protocol between `oxide-core` and `oxide-remote`.
//!
//! Raw PTY input/output and scrollback payloads are transmitted as raw byte slices without
//! JSON or base64 re-encoding so escape sequences pass through untouched.

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

/// Current `oxide-remote` wire protocol version.
pub const PROTOCOL_VERSION: u32 = 1;

/// Maximum single frame size (16 MiB) to guard against malformed length prefixes.
const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

const KIND_JSON: u8 = 0;
const KIND_RAW_OUTPUT: u8 = 1;
const KIND_RAW_INPUT: u8 = 2;
const KIND_ATTACHED: u8 = 3;

/// Out-of-band terminal status derived from OSC 7501 reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteTerminalStatus {
    Working,
    NeedsInput,
    Done,
    Failed,
}

/// Summary of a PTY session managed by `oxide-remote`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteSessionInfo {
    pub session_id: String,
    pub cols: u16,
    pub rows: u16,
    pub cwd: Option<String>,
    pub alive: bool,
    pub exit_code: Option<i32>,
    #[serde(default)]
    pub foreground_programs: Vec<String>,
}

/// Minimal terminal state passively observed by `oxide-remote` for clean reattach.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassiveTerminalState {
    pub kkp_flags: u32,
    pub alt_screen: bool,
    #[serde(default)]
    pub bracketed_paste: bool,
    #[serde(default)]
    pub application_cursor: bool,
    #[serde(default)]
    pub focus_reporting: bool,
    #[serde(default)]
    pub mouse_mode: u16,
    #[serde(default)]
    pub mouse_encoding: u16,
    pub last_osc_7501: Option<String>,
    pub last_title: Option<String>,
    #[serde(default)]
    pub osc_7501_status: Option<RemoteTerminalStatus>,
}

/// Messages sent from `oxide-core` (or `oxide-remote stdio` client) to the daemon.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ClientMessage {
    Hello {
        protocol_version: u32,
    },
    ListSessions,
    CreateSession {
        cols: u16,
        rows: u16,
        cwd: Option<String>,
        shell: Option<String>,
    },
    AttachSession {
        session_id: String,
        cols: u16,
        rows: u16,
    },
    DetachSession {
        session_id: String,
    },
    CloseSession {
        session_id: String,
    },
    Input {
        session_id: String,
        data: Vec<u8>,
    },
    Resize {
        session_id: String,
        cols: u16,
        rows: u16,
    },
    WatchFolders {
        watch_id: String,
        root: String,
        dirs: Vec<String>,
    },
    UnwatchFolders {
        watch_id: String,
    },
    Ping,
}

/// Messages sent from the `oxide-remote` daemon to an attached client.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DaemonMessage {
    Welcome {
        protocol_version: u32,
        daemon_version: String,
    },
    SessionList {
        sessions: Vec<RemoteSessionInfo>,
    },
    SessionCreated {
        session: RemoteSessionInfo,
    },
    Attached {
        session: RemoteSessionInfo,
        scrollback: Vec<u8>,
        state: PassiveTerminalState,
    },
    Output {
        session_id: String,
        data: Vec<u8>,
    },
    SessionExited {
        session_id: String,
        exit_code: Option<i32>,
    },
    SessionClosed {
        session_id: String,
    },
    SessionCwdChanged {
        session_id: String,
        cwd: String,
    },
    SessionForegroundChanged {
        session_id: String,
        programs: Vec<String>,
    },
    SessionStatusChanged {
        session_id: String,
        status: Option<RemoteTerminalStatus>,
    },
    WatchChanged {
        watch_id: String,
    },
    Error {
        message: String,
    },
    Pong,
}

#[derive(Serialize, Deserialize)]
struct AttachedHeader {
    session: RemoteSessionInfo,
    state: PassiveTerminalState,
}

fn write_raw_frame(writer: &mut impl Write, kind: u8, payload: &[u8]) -> io::Result<()> {
    let total = 1usize.checked_add(payload.len()).ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "oxide-remote frame overflow")
    })?;
    if total > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "oxide-remote frame exceeds maximum size",
        ));
    }
    let len = u32::try_from(total)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "frame length overflow"))?;
    let mut frame = Vec::with_capacity(4 + total);
    frame.extend_from_slice(&len.to_be_bytes());
    frame.push(kind);
    frame.extend_from_slice(payload);
    writer.write_all(&frame)?;
    writer.flush()
}

fn read_raw_frame(reader: &mut impl Read) -> io::Result<Option<(u8, Vec<u8>)>> {
    let mut len_buf = [0u8; 4];
    match reader.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(err) if err.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(err) => return Err(err),
    }
    let len = u32::from_be_bytes(len_buf) as usize;
    if len == 0 || len > MAX_FRAME_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid oxide-remote frame length {len}"),
        ));
    }
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf)?;
    let kind = buf[0];
    let payload = buf[1..].to_vec();
    Ok(Some((kind, payload)))
}

fn encode_session_bytes(session_id: &str, data: &[u8]) -> io::Result<Vec<u8>> {
    let id_bytes = session_id.as_bytes();
    let id_len = u16::try_from(id_bytes.len())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "session_id too long"))?;
    let mut out = Vec::with_capacity(2 + id_bytes.len() + data.len());
    out.extend_from_slice(&id_len.to_be_bytes());
    out.extend_from_slice(id_bytes);
    out.extend_from_slice(data);
    Ok(out)
}

fn decode_session_bytes(payload: &[u8]) -> io::Result<(String, Vec<u8>)> {
    if payload.len() < 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated session payload",
        ));
    }
    let id_len = u16::from_be_bytes([payload[0], payload[1]]) as usize;
    if payload.len() < 2 + id_len {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "truncated session_id in payload",
        ));
    }
    let session_id = String::from_utf8(payload[2..2 + id_len].to_vec())
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    let data = payload[2 + id_len..].to_vec();
    Ok((session_id, data))
}

/// Writes a [`ClientMessage`] frame to `writer`.
pub fn write_client_message(writer: &mut impl Write, msg: &ClientMessage) -> io::Result<()> {
    match msg {
        ClientMessage::Input { session_id, data } => {
            let payload = encode_session_bytes(session_id, data)?;
            write_raw_frame(writer, KIND_RAW_INPUT, &payload)
        }
        other => {
            let json = serde_json::to_vec(other)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            write_raw_frame(writer, KIND_JSON, &json)
        }
    }
}

/// Reads the next [`ClientMessage`] frame from `reader`, returning `Ok(None)` on clean EOF.
pub fn read_client_message(reader: &mut impl Read) -> io::Result<Option<ClientMessage>> {
    let Some((kind, payload)) = read_raw_frame(reader)? else {
        return Ok(None);
    };
    match kind {
        KIND_JSON => {
            let msg = serde_json::from_slice(&payload)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            Ok(Some(msg))
        }
        KIND_RAW_INPUT => {
            let (session_id, data) = decode_session_bytes(&payload)?;
            Ok(Some(ClientMessage::Input { session_id, data }))
        }
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unexpected client frame kind {other}"),
        )),
    }
}

/// Writes a [`DaemonMessage`] frame to `writer`.
pub fn write_daemon_message(writer: &mut impl Write, msg: &DaemonMessage) -> io::Result<()> {
    match msg {
        DaemonMessage::Output { session_id, data } => {
            let payload = encode_session_bytes(session_id, data)?;
            write_raw_frame(writer, KIND_RAW_OUTPUT, &payload)
        }
        DaemonMessage::Attached {
            session,
            scrollback,
            state,
        } => {
            let header = serde_json::to_vec(&AttachedHeader {
                session: session.clone(),
                state: state.clone(),
            })
            .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            let header_len = u32::try_from(header.len())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "header too large"))?;
            let mut payload = Vec::with_capacity(4 + header.len() + scrollback.len());
            payload.extend_from_slice(&header_len.to_be_bytes());
            payload.extend_from_slice(&header);
            payload.extend_from_slice(scrollback);
            write_raw_frame(writer, KIND_ATTACHED, &payload)
        }
        other => {
            let json = serde_json::to_vec(other)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            write_raw_frame(writer, KIND_JSON, &json)
        }
    }
}

/// Reads the next [`DaemonMessage`] frame from `reader`, returning `Ok(None)` on clean EOF.
pub fn read_daemon_message(reader: &mut impl Read) -> io::Result<Option<DaemonMessage>> {
    let Some((kind, payload)) = read_raw_frame(reader)? else {
        return Ok(None);
    };
    match kind {
        KIND_JSON => {
            let msg = serde_json::from_slice(&payload)
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            Ok(Some(msg))
        }
        KIND_RAW_OUTPUT => {
            let (session_id, data) = decode_session_bytes(&payload)?;
            Ok(Some(DaemonMessage::Output { session_id, data }))
        }
        KIND_ATTACHED => {
            if payload.len() < 4 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "truncated Attached frame",
                ));
            }
            let header_len =
                u32::from_be_bytes([payload[0], payload[1], payload[2], payload[3]]) as usize;
            if payload.len() < 4 + header_len {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "truncated Attached header",
                ));
            }
            let header: AttachedHeader = serde_json::from_slice(&payload[4..4 + header_len])
                .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
            let scrollback = payload[4 + header_len..].to_vec();
            Ok(Some(DaemonMessage::Attached {
                session: header.session,
                scrollback,
                state: header.state,
            }))
        }
        other => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unexpected daemon frame kind {other}"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    #[test]
    fn client_and_daemon_frames_roundtrip_including_raw_escape_bytes() {
        let mut wire = Vec::new();
        let raw_input = b"\x1b[>1u\x1b[13;2u\x1b]7501;working\x07\xff\x00".to_vec();
        let client_msgs = vec![
            ClientMessage::Hello {
                protocol_version: PROTOCOL_VERSION,
            },
            ClientMessage::CreateSession {
                cols: 120,
                rows: 40,
                cwd: Some("/home/alice".to_owned()),
                shell: None,
            },
            ClientMessage::Input {
                session_id: "s-1".to_owned(),
                data: raw_input,
            },
            ClientMessage::DetachSession {
                session_id: "s-1".to_owned(),
            },
            ClientMessage::CloseSession {
                session_id: "s-1".to_owned(),
            },
        ];
        for msg in &client_msgs {
            write_client_message(&mut wire, msg).unwrap();
        }
        let mut cursor = Cursor::new(wire);
        let mut decoded = Vec::new();
        while let Some(msg) = read_client_message(&mut cursor).unwrap() {
            decoded.push(msg);
        }
        assert_eq!(decoded, client_msgs);

        let mut d_wire = Vec::new();
        let daemon_msgs = vec![
            DaemonMessage::Welcome {
                protocol_version: PROTOCOL_VERSION,
                daemon_version: "1.0.6".to_owned(),
            },
            DaemonMessage::Attached {
                session: RemoteSessionInfo {
                    session_id: "s-1".to_owned(),
                    cols: 120,
                    rows: 40,
                    cwd: Some("/home/alice".to_owned()),
                    alive: true,
                    exit_code: None,
                    foreground_programs: vec!["claude".to_owned()],
                },
                scrollback: b"hello\r\n\x1b[?1049h\x1b[>9u".to_vec(),
                state: PassiveTerminalState {
                    kkp_flags: 9,
                    alt_screen: true,
                    bracketed_paste: true,
                    application_cursor: true,
                    focus_reporting: true,
                    mouse_mode: 1002,
                    mouse_encoding: 1006,
                    last_osc_7501: Some("working".to_owned()),
                    last_title: Some("vim".to_owned()),
                    osc_7501_status: Some(RemoteTerminalStatus::Working),
                },
            },
            DaemonMessage::SessionCwdChanged {
                session_id: "s-1".to_owned(),
                cwd: "/home/alice/repo".to_owned(),
            },
            DaemonMessage::SessionForegroundChanged {
                session_id: "s-1".to_owned(),
                programs: vec!["antigravity".to_owned()],
            },
            DaemonMessage::SessionStatusChanged {
                session_id: "s-1".to_owned(),
                status: Some(RemoteTerminalStatus::Done),
            },
            DaemonMessage::WatchChanged {
                watch_id: "w-1".to_owned(),
            },
            DaemonMessage::Output {
                session_id: "s-1".to_owned(),
                data: b"\x1b]52;c;SGVsbG8=\x07".to_vec(),
            },
        ];
        for msg in &daemon_msgs {
            write_daemon_message(&mut d_wire, msg).unwrap();
        }
        let mut d_cursor = Cursor::new(d_wire);
        let mut d_decoded = Vec::new();
        while let Some(msg) = read_daemon_message(&mut d_cursor).unwrap() {
            d_decoded.push(msg);
        }
        assert_eq!(d_decoded, daemon_msgs);
    }
}
