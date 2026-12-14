//! Keyboard translation and colours for the terminal panel.

use eframe::egui::{Color32, Key, Modifiers};

/// Bytes a shell expects for a key press, or `None` for keys that only produce text.
pub fn key_bytes(key: Key, m: Modifiers) -> Option<Vec<u8>> {
    use Key::*;
    let csi = |c: u8| {
        // modifiers ride in the second parameter: 2 shift, 3 alt, 5 ctrl
        let n = 1 + (m.shift as u8) + 2 * (m.alt as u8) + 4 * (m.ctrl as u8);
        if n == 1 { vec![0x1b, b'[', c] } else { format!("\x1b[1;{n}{}", c as char).into_bytes() }
    };
    let tilde = |n: u8| format!("\x1b[{n}~").into_bytes();
    Some(match key {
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
            if name.len() == 1 {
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

/// xterm's 256-colour palette.
pub fn indexed(n: u8) -> Color32 {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0), (205, 49, 49), (13, 188, 121), (229, 229, 16), (36, 114, 200), (188, 63, 188), (17, 168, 205), (229, 229, 229),
        (102, 102, 102), (241, 76, 76), (35, 209, 139), (245, 245, 67), (59, 142, 234), (214, 112, 214), (41, 184, 219), (255, 255, 255),
    ];
    match n {
        0..=15 => {
            let (r, g, b) = BASE[n as usize];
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
        assert_eq!(key_bytes(Key::Enter, plain()).unwrap(), b"\r");
        assert_eq!(key_bytes(Key::Backspace, plain()).unwrap(), [0x7f]);
        assert_eq!(key_bytes(Key::ArrowUp, plain()).unwrap(), b"\x1b[A");
        assert_eq!(key_bytes(Key::ArrowLeft, Modifiers::CTRL).unwrap(), b"\x1b[1;5D");
        assert_eq!(key_bytes(Key::Delete, plain()).unwrap(), b"\x1b[3~");
        assert_eq!(key_bytes(Key::Tab, Modifiers::SHIFT).unwrap(), b"\x1b[Z");
    }

    #[test]
    fn control_and_alt_letters() {
        assert_eq!(key_bytes(Key::C, Modifiers::CTRL).unwrap(), [3]);
        assert_eq!(key_bytes(Key::D, Modifiers::CTRL).unwrap(), [4]);
        assert_eq!(key_bytes(Key::F, Modifiers::ALT).unwrap(), b"\x1bf");
        assert_eq!(key_bytes(Key::Backslash, Modifiers::CTRL).unwrap(), [0x1c]);
        // plain letters arrive as text events, not key presses
        assert!(key_bytes(Key::A, plain()).is_none());
    }

    #[test]
    fn palette() {
        assert_eq!(indexed(1), Color32::from_rgb(205, 49, 49));
        assert_eq!(indexed(16), Color32::from_rgb(0, 0, 0));
        assert_eq!(indexed(231), Color32::from_rgb(255, 255, 255));
        assert_eq!(indexed(232), Color32::from_rgb(8, 8, 8));
        assert_eq!(indexed(255), Color32::from_rgb(238, 238, 238));
    }
}
