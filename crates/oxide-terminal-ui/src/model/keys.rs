//! The bytes a key press or a paste becomes on the PTY.

use gpui_kit::KeyDownEvent;

use super::query::KITTY_DISAMBIGUATE;

fn xterm_modifier_code(m: &gpui_kit::Modifiers) -> Option<u8> {
    let code = 1 + u8::from(m.shift) + if m.alt { 2 } else { 0 } + if m.control { 4 } else { 0 };
    (code > 1).then_some(code)
}

fn kitty_csi_u(codepoint: u32, mod_code: Option<u8>) -> Vec<u8> {
    match mod_code {
        Some(m) => format!("\x1b[{codepoint};{m}u").into_bytes(),
        None => format!("\x1b[{codepoint}u").into_bytes(),
    }
}

pub fn translate_pty_key(
    event: &KeyDownEvent,
    app_cursor: bool,
    capslock: bool,
    kitty_flags: u8,
) -> Option<Vec<u8>> {
    let m = &event.keystroke.modifiers;
    let key = event.keystroke.key.as_str();
    let kitty_disambiguate = (kitty_flags & KITTY_DISAMBIGUATE) != 0;
    let mod_code = xterm_modifier_code(m);

    // On macOS non-US layouts (e.g. Italian Option++ -> ']'), Option composes a
    // printable ASCII symbol into `key_char` while `key` remains the base keycap.
    if m.alt
        && !m.platform
        && !m.control
        && key.len() == 1
        && let Some(kc) = event.keystroke.key_char.as_deref()
        && kc.len() == 1
        && kc.is_ascii()
        && !kc.as_bytes()[0].is_ascii_control()
        && !kc.eq_ignore_ascii_case(key)
    {
        if cfg!(target_os = "macos") {
            return Some(kc.as_bytes().to_vec());
        }
        if !kitty_disambiguate {
            let mut out = vec![0x1b];
            out.extend_from_slice(kc.as_bytes());
            return Some(out);
        }
    }

    if kitty_disambiguate && !m.platform {
        match key {
            "escape" => return Some(kitty_csi_u(27, mod_code)),
            "enter" if mod_code.is_some() => return Some(kitty_csi_u(13, mod_code)),
            "tab" if mod_code.is_some() => return Some(kitty_csi_u(9, mod_code)),
            "backspace" if mod_code.is_some() => return Some(kitty_csi_u(127, mod_code)),
            "f3" if mod_code.is_some() => {
                if let Some(mc) = mod_code {
                    return Some(format!("\x1b[13;{mc}~").into_bytes());
                }
            }
            _ => {}
        }
        if m.control || m.alt {
            if matches!(key, "space" | " ") {
                return Some(kitty_csi_u(u32::from(b' '), mod_code));
            }
            let mut chars = key.chars();
            if let (Some(ch), None) = (chars.next(), chars.next()) {
                let cp = u32::from(ch.to_ascii_lowercase());
                return Some(kitty_csi_u(cp, mod_code));
            }
        }
    }

    if m.control && !m.platform && !m.alt {
        if key.len() == 1 {
            let byte = key.as_bytes()[0].to_ascii_lowercase();
            if byte.is_ascii_lowercase() {
                return Some(vec![byte - b'a' + 1]);
            }
        }
        match key {
            "space" | " " => return Some(vec![0x00]),
            "[" => return Some(vec![0x1b]),
            "\\" => return Some(vec![0x1c]),
            "]" => return Some(vec![0x1d]),
            "6" | "^" => return Some(vec![0x1e]),
            "-" | "_" | "/" => return Some(vec![0x1f]),
            "backspace" => return Some(vec![0x08]),
            _ => {}
        }
    }
    if m.control && m.alt && !m.platform && key == "backspace" {
        return Some(b"\x1b\x08".to_vec());
    }
    if m.alt && !m.platform && !m.control {
        match key {
            "enter" => return Some(b"\x1b\r".to_vec()),
            "backspace" => return Some(b"\x1b\x7f".to_vec()),
            _ if key.len() == 1 => {
                // On macOS non-US layouts (e.g. Italian Option++ -> ']'), Option composes a
                // printable ASCII symbol into `key_char` while `key` remains the base keycap.
                if let Some(kc) = event.keystroke.key_char.as_deref()
                    && kc.len() == 1
                    && kc.is_ascii()
                    && !kc.as_bytes()[0].is_ascii_control()
                    && !kc.eq_ignore_ascii_case(key)
                {
                    if cfg!(target_os = "macos") {
                        return Some(kc.as_bytes().to_vec());
                    }
                    let mut out = vec![0x1b];
                    out.extend_from_slice(kc.as_bytes());
                    return Some(out);
                }
                let mut out = vec![0x1b];
                out.extend_from_slice(key.as_bytes());
                return Some(out);
            }
            _ => {}
        }
    }
    if !m.platform
        && let Some(mod_code) = xterm_modifier_code(m)
    {
        let csi_one_suffix = match key {
            "up" => Some('A'),
            "down" => Some('B'),
            "right" => Some('C'),
            "left" => Some('D'),
            "end" => Some('F'),
            "home" => Some('H'),
            "f1" => Some('P'),
            "f2" => Some('Q'),
            "f3" => Some('R'),
            "f4" => Some('S'),
            _ => None,
        };
        if let Some(ch) = csi_one_suffix {
            return Some(format!("\x1b[1;{mod_code}{ch}").into_bytes());
        }
        let tilde_code = match key {
            "insert" => Some(2),
            "delete" => Some(3),
            "pageup" => Some(5),
            "pagedown" => Some(6),
            "f5" => Some(15),
            "f6" => Some(17),
            "f7" => Some(18),
            "f8" => Some(19),
            "f9" => Some(20),
            "f10" => Some(21),
            "f11" => Some(23),
            "f12" => Some(24),
            _ => None,
        };
        if let Some(code) = tilde_code {
            return Some(format!("\x1b[{code};{mod_code}~").into_bytes());
        }
    }
    if m.shift && !m.control && !m.alt && !m.platform && key == "enter" {
        return Some(b"\x1b\r".to_vec());
    }
    if m.shift && key == "tab" {
        return Some(b"\x1b[Z".to_vec());
    }
    match key {
        "enter" => Some(b"\r".to_vec()),
        "backspace" => Some(vec![0x7f]),
        "tab" => Some(b"\t".to_vec()),
        "escape" => Some(vec![0x1b]),
        "up" => Some(if app_cursor { b"\x1bOA" } else { b"\x1b[A" }.to_vec()),
        "down" => Some(if app_cursor { b"\x1bOB" } else { b"\x1b[B" }.to_vec()),
        "right" => Some(if app_cursor { b"\x1bOC" } else { b"\x1b[C" }.to_vec()),
        "left" => Some(if app_cursor { b"\x1bOD" } else { b"\x1b[D" }.to_vec()),
        "home" => Some(if app_cursor { b"\x1bOH" } else { b"\x1b[H" }.to_vec()),
        "end" => Some(if app_cursor { b"\x1bOF" } else { b"\x1b[F" }.to_vec()),
        "pageup" => Some(b"\x1b[5~".to_vec()),
        "pagedown" => Some(b"\x1b[6~".to_vec()),
        "delete" => Some(b"\x1b[3~".to_vec()),
        "insert" => Some(b"\x1b[2~".to_vec()),
        "f1" => Some(b"\x1bOP".to_vec()),
        "f2" => Some(b"\x1bOQ".to_vec()),
        "f3" => Some(b"\x1bOR".to_vec()),
        "f4" => Some(b"\x1bOS".to_vec()),
        "f5" => Some(b"\x1b[15~".to_vec()),
        "f6" => Some(b"\x1b[17~".to_vec()),
        "f7" => Some(b"\x1b[18~".to_vec()),
        "f8" => Some(b"\x1b[19~".to_vec()),
        "f9" => Some(b"\x1b[20~".to_vec()),
        "f10" => Some(b"\x1b[21~".to_vec()),
        "f11" => Some(b"\x1b[23~".to_vec()),
        "f12" => Some(b"\x1b[24~".to_vec()),
        _ => event.keystroke.key_char.as_ref().map(|s| {
            if capslock && !m.shift && !m.control && !m.platform && !m.alt {
                s.to_uppercase().into_bytes()
            } else {
                s.as_bytes().to_vec()
            }
        }),
    }
}

/// Encodes text for PTY input, normalizing line endings (`\r\n` / `\n` -> `\r`), wrapping
/// with bracketed paste markers when `bracketed` is true, and stripping `ESC` (`0x1b`) and C1
/// control characters (`U+0080..=U+009F`) so pasted text cannot break out of bracketed mode.
pub fn encode_pty_paste(text: &str, bracketed: bool) -> Vec<u8> {
    let mut normalized = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            normalized.push('\r');
        } else if ch == '\n' {
            normalized.push('\r');
        } else {
            normalized.push(ch);
        }
    }
    if !bracketed {
        return normalized.into_bytes();
    }
    let mut buf = Vec::with_capacity(normalized.len() + 12);
    buf.extend_from_slice(b"\x1b[200~");
    for ch in normalized.chars() {
        if ch != '\x1b' && !('\u{0080}'..='\u{009f}').contains(&ch) {
            let mut utf8 = [0u8; 4];
            buf.extend_from_slice(ch.encode_utf8(&mut utf8).as_bytes());
        }
    }
    buf.extend_from_slice(b"\x1b[201~");
    buf
}
