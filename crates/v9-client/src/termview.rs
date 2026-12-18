//! Keyboard translation and colours for the terminal panel.

use eframe::egui::{Color32, Key, Modifiers};

/// Bytes a shell expects for a key press, or `None` for keys that only produce text.
pub fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    use Key::*;
    let csi = |c: u8| {
        // modifiers ride in the second parameter: 2 shift, 3 alt, 5 ctrl
        let n = 1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.ctrl as u8);
        if n == 1 && app_cursor && c != b'H' && c != b'F' { vec![0x1b, b'O', c] } else if n == 1 { vec![0x1b, b'[', c] } else { format!("\x1b[1;{n}{}", c as char).into_bytes() }
    };
    let tilde = |n: u8| format!("\x1b[{n}~").into_bytes();
    let f = |ss3: u8| if m.shift || m.ctrl || m.alt { format!("\x1b[1;{}{}", 1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.ctrl as u8), ss3 as char).into_bytes() } else { vec![0x1b, b'O', ss3] };
    Some(match key {
        // macOS line editing: Cmd+arrows and Cmd+Backspace, Option+arrows by word
        ArrowLeft if m.mac_cmd => vec![0x01],
        ArrowRight if m.mac_cmd => vec![0x05],
        Backspace if m.mac_cmd => vec![0x15],
        ArrowLeft if m.alt && cfg!(target_os = "macos") => b"\x1bb".to_vec(),
        ArrowRight if m.alt && cfg!(target_os = "macos") => b"\x1bf".to_vec(),
        Enter if m.alt => b"\x1b\r".to_vec(),
        Backspace if m.ctrl => if cfg!(windows) { vec![0x08] } else { vec![0x17] },
        F1 => f(b'P'),
        F2 => f(b'Q'),
        F3 => f(b'R'),
        F4 => f(b'S'),
        F5 => tilde(15),
        F6 => tilde(17),
        F7 => tilde(18),
        F8 => tilde(19),
        F9 => tilde(20),
        F10 => tilde(21),
        F11 => tilde(23),
        F12 => tilde(24),
        Enter => b"\r".to_vec(),
        Tab if m.shift => b"\x1b[Z".to_vec(),
        Tab => b"\t".to_vec(),
        Backspace if m.alt => b"\x1b\x7f".to_vec(),
        Backspace => vec![0x7f],
        Escape => vec![0x1b],
        ArrowUp => csi(b'A'),
        ArrowDown => csi(b'B'),
        ArrowRight => csi(b'C'),
        ArrowLeft => csi(b'D'),
        Home => csi(b'H'),
        End => csi(b'F'),
        Delete => tilde(3),
        PageUp => tilde(5),
        PageDown => tilde(6),
        Insert => tilde(2),
        // Ctrl-A..Ctrl-Z, plus the few punctuation controls shells use
        k if m.ctrl && !m.command_only() => {
            let c = k.name();
            let b = c.as_bytes();
            match (b.len(), b.first()) {
                (1, Some(l)) if l.is_ascii_alphabetic() => vec![l.to_ascii_uppercase() - b'A' + 1],
                _ => match k {
                    OpenBracket => vec![0x1b],
                    Backslash => vec![0x1c],
                    CloseBracket => vec![0x1d],
                    Space => vec![0],
                    _ => return None,
                },
            }
        }
        // Alt+letter sends ESC first (readline word movement)
        k if m.alt && !m.ctrl => {
            let name = k.name();
            // on macOS Option+digit and Option+symbol compose characters (™ £ @ …): only letters are Meta
            if name.len() == 1 && (!cfg!(target_os = "macos") || is_letter(k)) {
                let l = name.as_bytes()[0];
                let l = if m.shift { l.to_ascii_uppercase() } else { l.to_ascii_lowercase() };
                vec![0x1b, l]
            } else {
                return None;
            }
        }
        _ => return None,
    })
}

/// A..Z.
pub fn is_letter(key: Key) -> bool {
    let n = key.name();
    n.len() == 1 && n.as_bytes()[0].is_ascii_alphabetic()
}

/// The terminal's own look, the same in a light or a dark window: a slate background and soft colours.
pub const BG: Color32 = Color32::from_rgb(45, 50, 62);
pub const FG: Color32 = Color32::from_rgb(227, 231, 235);
pub const SELECTION: Color32 = Color32::from_rgb(97, 175, 239);

/// xterm's 256-colour palette.
pub fn indexed(n: u8, dark: bool) -> Color32 {
    const BASE: [(u8, u8, u8); 16] = [
        (66, 72, 86), (224, 108, 117), (122, 189, 128), (229, 192, 123), (97, 175, 239), (198, 120, 221), (86, 182, 194), (227, 231, 235),
        (110, 118, 135), (240, 128, 137), (140, 205, 146), (240, 210, 140), (120, 190, 250), (215, 140, 235), (110, 200, 210), (245, 247, 250),
    ];
    // on a light background the dark palette's yellow and white vanish: use the VS Code light one
    const LIGHT: [(u8, u8, u8); 16] = [
        (0, 0, 0), (205, 49, 49), (16, 124, 16), (148, 152, 0), (4, 81, 165), (188, 5, 188), (5, 152, 188), (85, 85, 85),
        (102, 102, 102), (205, 49, 49), (20, 160, 20), (160, 165, 0), (4, 81, 165), (188, 5, 188), (5, 152, 188), (165, 165, 165),
    ];
    match n {
        0..=15 => {
            let (r, g, b) = if dark { BASE } else { LIGHT }[n as usize];
            Color32::from_rgb(r, g, b)
        }
        16..=231 => {
            let i = n - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(level(i / 36), level(i / 6 % 6), level(i % 6))
        }
        _ => {
            let v = 8 + (n - 232) * 10;
            Color32::from_rgb(v, v, v)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plain() -> Modifiers {
        Modifiers::NONE
    }

    #[test]
    fn editing_and_arrow_keys() {
        assert_eq!(key_bytes(Key::Enter, plain(), false).unwrap(), b"\r");
        assert_eq!(key_bytes(Key::Backspace, plain(), false).unwrap(), [0x7f]);
        assert_eq!(key_bytes(Key::ArrowUp, plain(), false).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes(Key::ArrowLeft, Modifiers::CTRL, false).unwrap(), b"\x1b[1;5D");
        assert_eq!(key_bytes(Key::Delete, plain(), false).unwrap(), b"\x1b[3~");
        assert_eq!(key_bytes(Key::Tab, Modifiers::SHIFT, false).unwrap(), b"\x1b[Z");
    }

    #[test]
    fn control_and_alt_letters() {
        assert_eq!(key_bytes(Key::C, Modifiers::CTRL, false).unwrap(), [3]);
        assert_eq!(key_bytes(Key::D, Modifiers::CTRL, false).unwrap(), [4]);
        assert_eq!(key_bytes(Key::F, Modifiers::ALT, false).unwrap(), b"\x1bf");
        assert_eq!(key_bytes(Key::Backslash, Modifiers::CTRL, false).unwrap(), [0x1c]);
        // plain letters arrive as text events, not key presses
        assert!(key_bytes(Key::A, plain(), false).is_none());
    }

    #[test]
    fn light_palette_keeps_text_readable() {
        assert_ne!(indexed(3, false), indexed(3, true));
        assert_eq!(indexed(7, false), Color32::from_rgb(85, 85, 85));
    }

    #[test]
    fn palette() {
        assert_eq!(indexed(1, true), Color32::from_rgb(224, 108, 117));
        assert_eq!(indexed(2, true), Color32::from_rgb(122, 189, 128));
        assert_eq!(indexed(16, true), Color32::from_rgb(0, 0, 0));
        assert_eq!(indexed(231, true), Color32::from_rgb(255, 255, 255));
        assert_eq!(indexed(232, true), Color32::from_rgb(8, 8, 8));
        assert_eq!(indexed(255, true), Color32::from_rgb(238, 238, 238));
    }

    #[test]
    fn option_letters_are_meta_but_symbols_compose_on_macos() {
        assert!(is_letter(Key::B) && !is_letter(Key::Num2) && !is_letter(Key::ArrowLeft));
        if cfg!(target_os = "macos") {
            assert_eq!(key_bytes(Key::B, Modifiers::ALT, false).unwrap(), b"\x1bb");
            assert!(key_bytes(Key::Num2, Modifiers::ALT, false).is_none());
        }
    }
}
