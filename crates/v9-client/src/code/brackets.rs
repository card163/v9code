//! Bracket pairs: the colour of each bracket by how deep it is nested, and which bracket closes
//! which, for the box drawn round the pair next to the caret. Plain text analysis.

use super::*;

const NONE: u32 = u32::MAX;
/// The colours brackets cycle through by depth.
const LEVELS: u8 = 3;
/// The level of a bracket that has no partner.
pub(super) const UNEXPECTED: u8 = LEVELS;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Bracket {
    /// Byte offset in the text.
    pub byte: u32,
    /// Character offset in the text, which is what the text field's caret is counted in.
    pub chr: u32,
    /// Index in the list of the bracket it pairs with.
    partner: u32,
    /// Depth modulo [`LEVELS`], or [`UNEXPECTED`].
    pub level: u8,
}

/// Every bracket outside strings and comments, in text order.
#[derive(Debug, Default, Clone)]
pub(super) struct Brackets {
    list: Vec<Bracket>,
}

impl Brackets {
    /// `runs` are the plain syntax runs of `text` (strings and comments are skipped).
    pub(super) fn compute(text: &str, lang: Lang, runs: &[(usize, usize, Kind)]) -> Brackets {
        if matches!(lang, Lang::Markdown | Lang::Plain | Lang::Shell) {
            return Brackets::default();
        }
        let b = text.as_bytes();
        let mut list: Vec<Bracket> = Vec::new();
        let mut stack: Vec<usize> = Vec::new(); // indexes of the brackets still open
        let (mut run, mut chr) = (0, 0u32);
        for (i, &c) in b.iter().enumerate() {
            if c & 0xC0 == 0x80 {
                continue; // inside a multi-byte character
            }
            let here = chr;
            chr += 1;
            if !matches!(c, b'(' | b')' | b'[' | b']' | b'{' | b'}') {
                continue;
            }
            while run < runs.len() && runs[run].1 <= i {
                run += 1;
            }
            if run < runs.len() && runs[run].0 <= i && matches!(runs[run].2, Kind::Str | Kind::Regex | Kind::Comment | Kind::Html) {
                continue;
            }
            if matches!(c, b'(' | b'[' | b'{') {
                list.push(Bracket { byte: i as u32, chr: here, partner: NONE, level: (stack.len() % LEVELS as usize) as u8 });
                stack.push(list.len() - 1);
                continue;
            }
            let open = match c {
                b')' => b'(',
                b']' => b'[',
                _ => b'{',
            };
            // the nearest open bracket of its kind; the ones opened after it are left without a partner
            match stack.iter().rposition(|&k| b[list[k].byte as usize] == open) {
                Some(p) => {
                    for &k in &stack[p + 1..] {
                        list[k].level = UNEXPECTED;
                    }
                    let k = stack[p];
                    stack.truncate(p);
                    list.push(Bracket { byte: i as u32, chr: here, partner: k as u32, level: list[k].level });
                    let me = list.len() - 1;
                    list[k].partner = me as u32;
                }
                None => list.push(Bracket { byte: i as u32, chr: here, partner: NONE, level: UNEXPECTED }),
            }
        }
        for k in stack {
            list[k].level = UNEXPECTED;
        }
        Brackets { list }
    }

    /// `runs` with each bracket as a run of its own, coloured by its level.
    pub(super) fn colour(&self, runs: Vec<(usize, usize, Kind)>) -> Vec<(usize, usize, Kind)> {
        if self.list.is_empty() {
            return runs;
        }
        let mut out = Vec::with_capacity(runs.len() + self.list.len());
        let mut r = 0;
        for b in &self.list {
            let at = b.byte as usize;
            while r < runs.len() && runs[r].0 < at {
                out.push(runs[r]);
                r += 1;
            }
            out.push((at, at + 1, Kind::Bracket(b.level)));
        }
        out.extend_from_slice(&runs[r..]);
        out
    }

    /// The pair to box for a caret at character offset `caret`: the bracket just before it, else
    /// the one just after it, with its partner, as character offsets.
    pub(super) fn pair_at(&self, caret: usize) -> Option<(usize, usize)> {
        let at = |c: usize| self.list.binary_search_by_key(&(c as u32), |b| b.chr).ok();
        [caret.checked_sub(1), Some(caret)].into_iter().flatten().find_map(|c| {
            let b = self.list[at(c)?];
            (b.partner != NONE).then(|| (b.chr as usize, self.list[b.partner as usize].chr as usize))
        })
    }
}
