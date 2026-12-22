//! A grid of character cells, rendered to VT sequences. Only rows that differ from
//! the previous frame are sent.

use std::fmt::Write as _;

/// SGR colours (30-37, 90-97 foreground; 40-47, 100-107 background; 0 = default)
/// plus attributes.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Style {
    pub fg: u8,
    pub bg: u8,
    pub attr: u8,
}

pub const REVERSE: u8 = 1;
pub const UNDERLINE: u8 = 2;
pub const BOLD: u8 = 4;

impl Style {
    pub const fn new(fg: u8, bg: u8, attr: u8) -> Self {
        Style { fg, bg, attr }
    }

    pub const fn with(self, attr: u8) -> Self {
        Style { attr: self.attr | attr, ..self }
    }

    fn sgr(self, out: &mut String) {
        out.push_str("\x1b[0");
        if self.fg != 0 {
            let _ = write!(out, ";{}", self.fg);
        }
        if self.bg != 0 {
            let _ = write!(out, ";{}", self.bg);
        }
        if self.attr & REVERSE != 0 {
            out.push_str(";7");
        }
        if self.attr & UNDERLINE != 0 {
            out.push_str(";4");
        }
        if self.attr & BOLD != 0 {
            out.push_str(";1");
        }
        out.push('m');
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CursorShape {
    Bar,
    Underline,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Cell {
    ch: char,
    style: Style,
}

/// Marks the second cell of a double-width character.
const WIDE_TAIL: char = '\0';

pub struct Screen {
    pub w: u16,
    pub h: u16,
    cells: Vec<Cell>,
    pub cursor: Option<(u16, u16, CursorShape)>,
}

/// Cells a character takes in a terminal: 0 (combining or invisible), 1 or 2.
pub fn char_width(c: char) -> usize {
    let u = c as u32;
    if c.is_control()
        || matches!(u, 0x300..=0x36F | 0x1AB0..=0x1AFF | 0x1DC0..=0x1DFF | 0x200B..=0x200F | 0x20D0..=0x20FF
            | 0xFE00..=0xFE0F | 0xFE20..=0xFE2F)
    {
        return 0;
    }
    if matches!(u, 0x1100..=0x115F | 0x2E80..=0x303E | 0x3041..=0x33FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF
        | 0xA000..=0xA4CF | 0xAC00..=0xD7A3 | 0xF900..=0xFAFF | 0xFE30..=0xFE4F | 0xFF00..=0xFF60
        | 0xFFE0..=0xFFE6 | 0x1F300..=0x1F64F | 0x1F900..=0x1F9FF | 0x20000..=0x3FFFD)
    {
        return 2;
    }
    1
}

/// Width of a string in cells.
pub fn str_width(s: &str) -> usize {
    s.chars().map(char_width).sum()
}

impl Screen {
    pub fn new(w: u16, h: u16) -> Self {
        let blank = Cell { ch: ' ', style: Style::default() };
        Screen { w, h, cells: vec![blank; w as usize * h as usize], cursor: None }
    }

    fn idx(&self, x: u16, y: u16) -> usize {
        y as usize * self.w as usize + x as usize
    }

    /// Puts one character; returns how many cells it took (0 if clipped or invisible).
    pub fn put(&mut self, x: u16, y: u16, ch: char, style: Style) -> u16 {
        if x >= self.w || y >= self.h {
            return 0;
        }
        let width = char_width(ch);
        if width == 0 {
            return 0;
        }
        let (ch, width) = if width == 2 && x + 1 >= self.w { ('…', 1) } else { (ch, width) };
        self.clear_wide(x, y);
        let i = self.idx(x, y);
        self.cells[i] = Cell { ch, style };
        if width == 2 {
            self.clear_wide(x + 1, y);
            self.cells[i + 1] = Cell { ch: WIDE_TAIL, style };
        }
        width as u16
    }

    /// Overwriting half of a wide character blanks the other half.
    fn clear_wide(&mut self, x: u16, y: u16) {
        let i = self.idx(x, y);
        let blank = |c: &mut Cell| c.ch = ' ';
        if self.cells[i].ch == WIDE_TAIL && x > 0 {
            blank(&mut self.cells[i - 1]);
        } else if x + 1 < self.w && self.cells[i + 1].ch == WIDE_TAIL {
            blank(&mut self.cells[i + 1]);
        }
    }

    /// Writes text from `x`, stopping before `end`; returns the column after it.
    pub fn text(&mut self, x: u16, y: u16, s: &str, style: Style, end: u16) -> u16 {
        let end = end.min(self.w);
        let mut x = x;
        for ch in s.chars() {
            let wd = char_width(ch) as u16;
            if x + wd > end {
                break;
            }
            x += self.put(x, y, ch, style);
        }
        x
    }

    /// Fills `n` cells with spaces in `style`.
    pub fn fill(&mut self, x: u16, y: u16, n: u16, style: Style) {
        for i in 0..n {
            self.put(x.saturating_add(i), y, ' ', style);
        }
    }

    /// Changes the style of a cell, keeping its character.
    pub fn restyle(&mut self, x: u16, y: u16, f: impl Fn(Style) -> Style) {
        if x < self.w && y < self.h {
            let i = self.idx(x, y);
            self.cells[i].style = f(self.cells[i].style);
        }
    }

    fn row(&self, y: u16) -> &[Cell] {
        let s = y as usize * self.w as usize;
        &self.cells[s..s + self.w as usize]
    }

    /// Appends the VT sequences that turn `prev` (or a blank terminal) into this frame.
    pub fn render(&self, prev: Option<&Screen>, out: &mut String) {
        out.push_str("\x1b[?2026h\x1b[?25l");
        let mut cur: Option<Style> = None;
        for y in 0..self.h {
            let row = self.row(y);
            if prev.is_some_and(|p| p.row(y) == row) {
                continue;
            }
            let _ = write!(out, "\x1b[{};1H", y + 1);
            for c in row {
                if c.ch == WIDE_TAIL {
                    continue;
                }
                if cur != Some(c.style) {
                    c.style.sgr(out);
                    cur = Some(c.style);
                }
                out.push(c.ch);
            }
        }
        out.push_str("\x1b[0m");
        if let Some((x, y, shape)) = self.cursor {
            let shape = match shape {
                CursorShape::Bar => 5,
                CursorShape::Underline => 3,
            };
            let _ = write!(out, "\x1b[{};{}H\x1b[{shape} q\x1b[?25h", y + 1, x + 1);
        }
        out.push_str("\x1b[?2026l");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(s: &Screen, y: u16) -> String {
        s.row(y).iter().filter(|c| c.ch != WIDE_TAIL).map(|c| c.ch).collect()
    }

    #[test]
    fn wide_characters_take_two_cells() {
        let mut s = Screen::new(6, 1);
        let end = s.text(0, 0, "a漢b", Style::default(), 6);
        assert_eq!(end, 4);
        assert_eq!(text_of(&s, 0), "a漢b  ");
        s.put(2, 0, 'x', Style::default()); // overwrite the right half
        assert_eq!(text_of(&s, 0), "a xb  ");
        assert_eq!(s.text(4, 0, "漢字", Style::default(), 6), 6);
        assert_eq!(s.text(5, 0, "漢", Style::default(), 6), 5, "doesn't fit");
    }

    #[test]
    fn only_changed_rows_are_sent() {
        let mut a = Screen::new(3, 2);
        a.text(0, 0, "abc", Style::default(), 3);
        let mut b = Screen::new(3, 2);
        b.text(0, 0, "abc", Style::default(), 3);
        b.text(0, 1, "xyz", Style::new(31, 0, BOLD), 3);
        let mut out = String::new();
        b.render(Some(&a), &mut out);
        assert!(!out.contains("abc") && out.contains("\x1b[2;1H\x1b[0;31;1mxyz"), "{out:?}");
    }
}
