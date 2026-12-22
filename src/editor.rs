//! Editing state shared by the window and console front ends: the document, caret,
//! selection, active pane and insert mode, and the edits made through them.
//!
//! The editor knows nothing about scrolling or drawing. After a call, the front end
//! updates its view: relayout if the length may have changed, and scroll to the caret.

use crate::doc::{Document, GroupMode};
use crate::encoding::Codec;
use crate::search::SearchSpec;
use crate::util::{hex_string, parse_hex_bytes, thousands};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    Hex,
    Text,
}

/// Caret movements. Rows are `bpr` bytes long; pages are a number of rows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Move {
    Left,
    Right,
    Up,
    Down,
    PageUp(u64),
    PageDown(u64),
    RowStart,
    RowEnd,
    DocStart,
    DocEnd,
}

pub struct Editor {
    pub doc: Document,
    pub codec: Codec,
    /// Position of the caret, 0..=len. The selection is anchor..caret in either order.
    pub caret: u64,
    pub anchor: u64,
    /// 1 when the caret is on the low digit of a byte in the hex pane.
    pub nibble: u8,
    pub pane: Pane,
    pub insert_mode: bool,
}

impl Editor {
    pub fn new(doc: Document, codec: Codec, insert_mode: bool) -> Self {
        Editor { doc, codec, caret: 0, anchor: 0, nibble: 0, pane: Pane::Hex, insert_mode }
    }

    pub fn set_document(&mut self, doc: Document) {
        self.doc = doc;
        self.caret = 0;
        self.anchor = 0;
        self.nibble = 0;
    }

    /// Keeps the caret and selection inside the document, e.g. after saving.
    pub fn clamp(&mut self) {
        self.caret = self.caret.min(self.doc.len());
        self.anchor = self.anchor.min(self.doc.len());
    }

    /// Selected range as [start, end).
    pub fn selection(&self) -> (u64, u64) {
        (self.anchor.min(self.caret), self.anchor.max(self.caret))
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.caret
    }

    pub fn can_delete(&self) -> bool {
        self.has_selection() || self.caret < self.doc.len()
    }

    /// Switches between the hex and text panes (only to the text pane if it is shown).
    pub fn toggle_pane(&mut self, text_shown: bool) {
        self.pane = if self.pane == Pane::Hex && text_shown { Pane::Text } else { Pane::Hex };
        self.nibble = 0;
    }

    pub fn toggle_insert_mode(&mut self) {
        self.insert_mode = !self.insert_mode;
        self.nibble = 0;
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.doc.len();
        self.nibble = 0;
    }

    /// Selects [start, end).
    pub fn select(&mut self, start: u64, end: u64) {
        let len = self.doc.len();
        self.anchor = start.min(len);
        self.caret = end.min(len);
        self.nibble = 0;
        self.doc.break_coalescing();
    }

    /// Puts the caret at `pos`; `extend` keeps the anchor, growing the selection.
    pub fn move_to(&mut self, pos: u64, extend: bool) {
        let pos = pos.min(self.doc.len());
        self.caret = pos;
        if !extend {
            self.anchor = pos;
        }
        self.nibble = 0;
        self.doc.break_coalescing();
    }

    /// Moves the caret as the arrow, Page and Home/End keys do. `extend` is Shift.
    pub fn move_caret(&mut self, m: Move, extend: bool, bpr: u64) {
        let bpr = bpr.max(1);
        let len = self.doc.len();
        let c = self.caret;
        let (s, e) = self.selection();
        let collapse = !extend && s != e;
        let to = match m {
            Move::Left if collapse => s,
            Move::Left if self.nibble == 1 && !extend => {
                self.nibble = 0;
                return;
            }
            Move::Left => c.saturating_sub(1),
            Move::Right if collapse => e,
            Move::Right => c + 1,
            Move::Up => c.checked_sub(bpr).unwrap_or(c),
            Move::Down => {
                if c + bpr <= len {
                    c + bpr
                } else {
                    c
                }
            }
            Move::PageUp(rows) => c.saturating_sub(rows * bpr),
            Move::PageDown(rows) => c.saturating_add(rows * bpr).min(len),
            Move::RowStart => c - c % bpr,
            Move::RowEnd => (c - c % bpr + bpr - 1).min(len),
            Move::DocStart => 0,
            Move::DocEnd => len,
        };
        self.move_to(to, extend);
    }

    // ----- Edits ---------------------------------------------------------------------------

    pub fn undo(&mut self) -> bool {
        match self.doc.undo() {
            Some(p) => {
                self.collapse_to(p);
                true
            }
            None => false,
        }
    }

    pub fn redo(&mut self) -> bool {
        match self.doc.redo() {
            Some(p) => {
                self.collapse_to(p);
                true
            }
            None => false,
        }
    }

    /// Deletes the selection, or the byte at the caret.
    pub fn delete(&mut self) {
        if self.has_selection() {
            self.delete_selection(GroupMode::New);
        } else if self.caret < self.doc.len() {
            self.doc.edit(self.caret, 1, &[], GroupMode::New);
            self.collapse_to(self.caret);
        }
    }

    /// Deletes the selection, or (in insert mode) the byte before the caret.
    /// In overwrite mode it only moves the caret back.
    pub fn backspace(&mut self) {
        let c = self.caret;
        if self.has_selection() {
            self.delete_selection(GroupMode::New);
        } else if self.insert_mode && c > 0 {
            self.doc.edit(c - 1, 1, &[], GroupMode::New);
            self.collapse_to(c - 1);
        } else {
            self.move_to(c.saturating_sub(1), false);
        }
    }

    pub fn cut(&mut self) {
        if self.has_selection() {
            self.delete_selection(GroupMode::New);
        }
    }

    /// The selection as raw bytes plus the text to put on the clipboard: hex digits
    /// from the hex pane, decoded text from the text pane. Err(size) if over `limit`.
    pub fn copy_data(&self, limit: u64, uppercase: bool) -> Result<Option<(Vec<u8>, String)>, u64> {
        let (s, e) = self.selection();
        if s == e {
            return Ok(None);
        }
        if e - s > limit {
            return Err(e - s);
        }
        let bytes = self.doc.read_vec(s, e - s);
        let text = match self.pane {
            Pane::Hex => hex_string(&bytes, uppercase),
            Pane::Text => self.codec.decode_to_string(&bytes),
        };
        Ok(Some((bytes, text)))
    }

    /// Pastes bytes: replaces the selection, or inserts/overwrites at the caret.
    pub fn paste_bytes(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let n = data.len() as u64;
        let pos = if self.has_selection() {
            let (s, e) = self.selection();
            self.doc.edit(s, e - s, data, GroupMode::New);
            s
        } else if self.insert_mode {
            self.doc.edit(self.caret, 0, data, GroupMode::New);
            self.caret
        } else {
            let over = n.min(self.doc.len() - self.caret);
            self.doc.edit(self.caret, over, data, GroupMode::New);
            self.caret
        };
        self.collapse_to(pos + n);
    }

    /// Pastes text: hex digits in the hex pane (or encoded text if it isn't hex),
    /// encoded text in the text pane. False if the encoding can't represent it.
    pub fn paste_text(&mut self, s: &str) -> bool {
        let bytes = match self.pane {
            Pane::Hex => parse_hex_bytes(s).or_else(|| self.codec.encode(s)),
            Pane::Text => self.codec.encode(s),
        };
        match bytes {
            Some(b) => {
                self.paste_bytes(&b);
                true
            }
            None => false,
        }
    }

    /// Types one character: a hex digit in the hex pane, text in the text pane.
    /// False (the front end beeps) if it can't be typed there.
    pub fn type_char(&mut self, ch: char) -> bool {
        match self.pane {
            Pane::Hex => match ch.to_digit(16) {
                Some(d) => {
                    self.type_hex_digit(d as u8);
                    true
                }
                None => false,
            },
            Pane::Text => self.type_text(ch.encode_utf8(&mut [0; 4])),
        }
    }

    fn type_hex_digit(&mut self, d: u8) {
        self.begin_typing();
        let pos = self.caret;
        let len = self.doc.len();
        if self.nibble == 0 {
            if self.insert_mode || pos >= len {
                self.doc.edit(pos, 0, &[d << 4], GroupMode::Typing);
            } else {
                let b = self.doc.byte_at(pos).unwrap_or(0);
                self.doc.edit(pos, 1, &[(d << 4) | (b & 0x0F)], GroupMode::Typing);
            }
            self.nibble = 1;
            self.caret = pos;
        } else {
            let b = self.doc.byte_at(pos).unwrap_or(0);
            self.doc.edit(pos, 1, &[(b & 0xF0) | d], GroupMode::Typing);
            self.nibble = 0;
            self.caret = pos + 1;
        }
        self.anchor = self.caret;
    }

    fn type_text(&mut self, s: &str) -> bool {
        let Some(bytes) = self.codec.encode(s) else { return false };
        self.begin_typing();
        let pos = self.caret;
        let n = bytes.len() as u64;
        let del = if self.insert_mode { 0 } else { n.min(self.doc.len() - pos) };
        self.doc.edit(pos, del, &bytes, GroupMode::Typing);
        self.collapse_to(pos + n);
        true
    }

    /// Prepares for typing: replaces (insert mode) or collapses the selection.
    fn begin_typing(&mut self) {
        if self.has_selection() {
            let (s, _) = self.selection();
            if self.insert_mode {
                self.doc.break_coalescing();
                self.delete_selection(GroupMode::Typing);
            } else {
                self.caret = s;
                self.anchor = s;
                self.nibble = 0;
            }
        }
    }

    fn delete_selection(&mut self, mode: GroupMode) {
        let (s, e) = self.selection();
        self.doc.edit(s, e - s, &[], mode);
        self.collapse_to(s);
    }

    fn collapse_to(&mut self, pos: u64) {
        self.caret = pos.min(self.doc.len());
        self.anchor = self.caret;
        self.nibble = 0;
    }

    // ----- Searching and status ------------------------------------------------------------

    /// Where a search starts. With a selection, forward searches start just after its
    /// first byte (so the current match is skipped) and backward ones at its start.
    pub fn search_start(&self, forward: bool) -> u64 {
        let (s, e) = self.selection();
        match (forward, e > s) {
            (true, true) => s + 1,
            (false, true) => s,
            _ => self.caret,
        }
    }

    /// Puts a short selection into `spec`: as hex from the hex pane, as text otherwise.
    pub fn prefill_search(&self, spec: &mut SearchSpec) {
        let (s, e) = self.selection();
        if e > s && e - s <= 64 {
            let bytes = self.doc.read_vec(s, e - s);
            match self.pane {
                Pane::Hex => {
                    spec.text = hex_string(&bytes, true);
                    spec.hex = true;
                }
                Pane::Text => {
                    spec.text = self.codec.decode_to_string(&bytes);
                    spec.hex = false;
                }
            }
        }
    }

    /// "Offset: 0x10 (16)    Value: 0x41 (65)    Selection: ...    Size: ... bytes"
    pub fn status_text(&self) -> String {
        let caret = self.caret;
        let (s, e) = self.selection();
        let mut t = format!("Offset: 0x{caret:X} ({})", thousands(caret));
        if let Some(b) = self.doc.byte_at(caret) {
            t += &format!("    Value: 0x{b:02X} ({b})");
        }
        if e > s {
            t += &format!("    Selection: {} bytes (0x{s:X}\u{2013}0x{:X})", thousands(e - s), e - 1);
        }
        t += &format!("    Size: {} bytes", thousands(self.doc.len()));
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoding::TextEncoding;

    fn ed(data: &[u8], insert: bool) -> Editor {
        Editor::new(Document::from_bytes(data.to_vec()), Codec::new(TextEncoding::Ascii), insert)
    }

    fn all(e: &Editor) -> Vec<u8> {
        e.doc.read_vec(0, e.doc.len())
    }

    #[test]
    fn hex_typing_overwrites_then_inserts_at_the_end() {
        let mut e = ed(b"\x00\x00", false);
        for c in "abc".chars() {
            assert!(e.type_char(c));
        }
        assert_eq!(all(&e), b"\xAB\xC0");
        assert_eq!((e.caret, e.nibble), (1, 1));
        for c in "d12".chars() {
            e.type_char(c);
        }
        assert_eq!(all(&e), b"\xAB\xCD\x12");
        assert!(!e.type_char('g'));
        e.undo();
        assert_eq!(all(&e), b"\x00\x00", "typing is one undo step");
    }

    #[test]
    fn text_typing_in_insert_mode_replaces_the_selection() {
        let mut e = ed(b"hello", true);
        e.pane = Pane::Text;
        e.select(1, 4);
        e.type_char('E');
        assert_eq!(all(&e), b"hEo");
        assert_eq!(e.caret, 2);
        assert!(!e.type_char('é'), "not in ASCII");
    }

    #[test]
    fn movement() {
        let mut e = ed(&[0; 40], false);
        e.move_caret(Move::Down, false, 16);
        e.move_caret(Move::RowEnd, true, 16);
        assert_eq!(e.selection(), (16, 31));
        e.move_caret(Move::Left, false, 16);
        assert_eq!((e.caret, e.anchor), (16, 16), "Left collapses to the start");
        e.move_caret(Move::PageDown(5), false, 16);
        assert_eq!(e.caret, 40);
        e.move_caret(Move::Down, false, 16);
        assert_eq!(e.caret, 40);
        e.move_caret(Move::Up, false, 16);
        assert_eq!(e.caret, 24);
        e.move_caret(Move::DocStart, false, 16);
        e.move_caret(Move::Up, false, 16);
        assert_eq!(e.caret, 0);
    }

    #[test]
    fn paste_and_delete() {
        let mut e = ed(b"abcdef", false);
        e.move_to(1, false);
        assert!(e.paste_text("58 59"));
        assert_eq!(all(&e), b"aXYdef");
        e.pane = Pane::Text;
        e.insert_mode = true;
        assert!(e.paste_text("--"));
        assert_eq!(all(&e), b"aXY--def");
        e.backspace();
        e.delete();
        assert_eq!(all(&e), b"aXY-ef");
        e.select(0, 3);
        assert_eq!(e.copy_data(100, true), Ok(Some((b"aXY".to_vec(), "aXY".into()))));
        e.pane = Pane::Hex;
        assert_eq!(e.copy_data(100, false).unwrap().unwrap().1, "61 58 59");
        assert_eq!(e.copy_data(2, true), Err(3));
        e.cut();
        assert_eq!(all(&e), b"-ef");
    }

    #[test]
    fn search_helpers() {
        let mut e = ed(b"abcdef", false);
        e.select(2, 4);
        assert_eq!(e.search_start(true), 3);
        assert_eq!(e.search_start(false), 2);
        let mut spec = SearchSpec::default();
        e.prefill_search(&mut spec);
        assert_eq!((spec.text.as_str(), spec.hex), ("63 64", true));
        assert!(e.status_text().contains("Selection: 2 bytes (0x2\u{2013}0x3)"));
    }
}
