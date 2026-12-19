//! A shell of the terminal panel, rendered by a terminal emulator.

/// A shell running on the proxy's machine, rendered by a terminal emulator.
#[derive(Clone)]
pub struct Terminal {
    pub id: String,
    /// Shared so the thread stays cloneable; only the UI thread locks it.
    pub parser: std::sync::Arc<std::sync::Mutex<vt100::Parser>>,
    /// What the shell printed, most recent last, so a resize can lay it out again: a terminal grid
    /// cuts the lines when it gets narrower and cannot bring them back when it gets wider.
    pub history: std::sync::Arc<std::sync::Mutex<Vec<u8>>>,
    pub exit: Option<i64>,
    /// The agent's name for it, when it is one of the agent's terminals shown in the panel.
    pub name: Option<String>,
}

/// How much output a terminal keeps to lay out again.
const HISTORY_MAX: usize = 1 << 20;

impl std::fmt::Debug for Terminal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Terminal({})", self.id)
    }
}

impl PartialEq for Terminal {
    fn eq(&self, o: &Self) -> bool {
        self.id == o.id && self.exit == o.exit
    }
}

impl Terminal {
    pub fn new(id: String, rows: u16, cols: u16) -> Terminal {
        let nz = |n: u16| std::num::NonZeroU16::new(n.max(1)).unwrap();
        Terminal { id, parser: std::sync::Arc::new(std::sync::Mutex::new(vt100::Parser::new(nz(rows), nz(cols), 5000))), history: Default::default(), exit: None, name: None }
    }

    /// Shows output: the screen takes it, and it is kept for [`Terminal::reflow`].
    pub fn feed(&self, data: &[u8]) {
        self.parser.lock().unwrap().process(data);
        let mut h = self.history.lock().unwrap();
        h.extend_from_slice(data);
        if h.len() > HISTORY_MAX * 2 {
            // drop the oldest half, up to a line end so no line starts in the middle
            let cut = h.len() - HISTORY_MAX;
            let cut = h[cut..].iter().position(|&b| b == b'\n').map_or(cut, |i| cut + i + 1);
            h.drain(..cut);
        }
    }

    /// Resizes the screen by laying the kept output out again at the new size, so lines that were cut
    /// when the panel got narrow come back when it gets wide. `parser` is this terminal's locked screen.
    pub fn reflow(&self, parser: &mut vt100::Parser, rows: u16, cols: u16) {
        let nz = |n: u16| std::num::NonZeroU16::new(n.max(1)).unwrap();
        let mut fresh = vt100::Parser::new(nz(rows), nz(cols), 5000);
        {
            let h = self.history.lock().unwrap();
            let from = h.len().saturating_sub(HISTORY_MAX);
            fresh.process(&h[from..]);
        }
        *parser = fresh;
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        let nz = |n: u16| std::num::NonZeroU16::new(n.max(1)).unwrap();
        self.parser.lock().unwrap().set_size(nz(rows), nz(cols));
    }
}
