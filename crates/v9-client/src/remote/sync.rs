//! Keeping the viewer's copy of a conversation equal to the host's, sending only what changed.
//!
//! The host remembers what it has sent ([`Sent`]) and, on each tick, compares it with the conversation:
//! everything from the first item that differs is sent again (an agent's reply grows in place, a tool
//! call changes its status, a permission card gets its answer). The viewer [`apply`]s the parts.

use crate::model::Item;

/// A part is cut at about this many bytes of JSON, so a long conversation does not make one huge message.
const PART_BYTES: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub struct Gap;

/// What was last sent of one conversation.
#[derive(Default)]
pub struct Sent {
    items: Vec<Item>,
}

/// One part: `(from, len, items)`, as in `ToViewer::Items`.
pub type Part = (usize, usize, Vec<Item>);

impl Sent {
    /// The parts that bring the viewer's copy to `now`; none when it is up to date. Call it again after the
    /// viewer asked for a fresh start (`reset`).
    pub fn diff(&mut self, now: &[Item]) -> Vec<Part> {
        let from = self.items.iter().zip(now).take_while(|(a, b)| a == b).count();
        if from == self.items.len() && from == now.len() {
            return Vec::new();
        }
        self.items.truncate(from);
        self.items.extend(now[from..].iter().cloned());
        if from == now.len() {
            // only a cut: the conversation got shorter
            return vec![(from, now.len(), Vec::new())];
        }
        let mut parts = Vec::new();
        let (mut start, mut bytes) = (from, 0usize);
        for (i, item) in now.iter().enumerate().skip(from) {
            let size = serde_json::to_string(item).map_or(0, |s| s.len());
            if bytes > 0 && bytes + size > PART_BYTES {
                parts.push((start, now.len(), now[start..i].to_vec()));
                start = i;
                bytes = 0;
            }
            bytes += size;
        }
        parts.push((start, now.len(), now[start..].to_vec()));
        parts
    }

    /// Forgets what was sent: the next diff sends everything.
    pub fn reset(&mut self) {
        self.items.clear();
    }
}

/// Puts one part into the viewer's copy. `Gap`: the part does not follow what is there (a part was lost);
/// the viewer has to ask for the thread again.
pub fn apply(have: &mut Vec<Item>, from: usize, len: usize, items: Vec<Item>) -> Result<(), Gap> {
    if have.len() < from || from > len {
        return Err(Gap);
    }
    have.truncate(from);
    have.extend(items);
    have.truncate(len);
    Ok(())
}
