//! Column geometry of the hex view, in character cells.
//!
//! ```text
//! 00000010  48 65 6C 6C 6F 20 77 6F  72 6C 64 0A 00 00 00 00  Hello world.....
//! |offset|  |hex_start                                     |  |text_start     |
//! ```

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
    pub bpr: usize,
    pub group: usize,
    pub offset_digits: usize,
    pub hex_start: usize,
    pub hex_width: usize,
    pub text_start: usize,
    pub show_text: bool,
    /// Total width in cells.
    pub width: usize,
}

/// Position of byte `i` relative to the start of the hex column.
fn rel(i: usize, group: usize) -> usize {
    2 * i + i / group + if group < 8 { i / 8 } else { 0 }
}

impl Layout {
    pub fn new(bpr: usize, group: usize, offset_digits: usize, show_text: bool) -> Self {
        let bpr = bpr.max(1);
        let group = group.clamp(1, 8);
        let hex_start = offset_digits + 2;
        let hex_width = rel(bpr - 1, group) + 2;
        let text_start = hex_start + hex_width + 2;
        let width = if show_text { text_start + bpr + 1 } else { hex_start + hex_width + 1 };
        Layout { bpr, group, offset_digits, hex_start, hex_width, text_start, show_text, width }
    }

    /// The largest multiple of 8 bytes per row that fits in `avail` cells (at least 8).
    pub fn auto(avail: usize, group: usize, offset_digits: usize, show_text: bool) -> Self {
        let mut best = Layout::new(8, group, offset_digits, show_text);
        let mut bpr = 16;
        while bpr <= 256 {
            let l = Layout::new(bpr, group, offset_digits, show_text);
            if l.width > avail {
                break;
            }
            best = l;
            bpr += 8;
        }
        best
    }

    /// Cell of the first hex digit of byte `i` in a row.
    pub fn hex_col(&self, i: usize) -> usize {
        self.hex_start + rel(i, self.group)
    }

    /// Cell of byte `i` in the text column.
    pub fn text_col(&self, i: usize) -> usize {
        self.text_start + i
    }

    /// True if the cell position `c` is in the text column.
    pub fn in_text(&self, c: f32) -> bool {
        self.show_text && c >= (self.hex_start + self.hex_width) as f32 + 1.0
    }

    /// Byte index and nibble (0 = high, 1 = low) at cell position `c` in the hex column.
    pub fn hit_hex(&self, c: f32) -> (usize, u8) {
        let rc = c - self.hex_start as f32;
        for i in 0..self.bpr {
            let x = rel(i, self.group) as f32;
            if rc < x + 2.0 {
                return (i, u8::from(rc >= x + 1.0));
            }
        }
        (self.bpr - 1, 1)
    }

    /// Byte index at cell position `c` in the text column.
    pub fn hit_text(&self, c: f32) -> usize {
        ((c - self.text_start as f32).floor().max(0.0) as usize).min(self.bpr - 1)
    }
}

/// Number of offset digits for a file of `len` bytes (at least 8).
pub fn offset_digits(len: u64, hex: bool) -> usize {
    let digits = if hex { format!("{len:X}").len() } else { len.to_string().len() };
    digits.max(8)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classic_16_byte_rows() {
        let l = Layout::new(16, 1, 8, true);
        assert_eq!(l.hex_col(0), 10);
        assert_eq!(l.hex_col(1), 13);
        assert_eq!(l.hex_col(8), 10 + 25); // extra gap after 8 bytes
        assert_eq!(l.hex_width, 48);
        assert_eq!(l.text_start, 60);
        assert_eq!(l.width, 77);
    }

    #[test]
    fn grouped_bytes() {
        let l = Layout::new(8, 4, 8, false);
        // "00112233 44556677"
        assert_eq!(l.hex_col(1) - l.hex_start, 2);
        assert_eq!(l.hex_col(4) - l.hex_start, 9);
        assert_eq!(l.hex_width, 17);
    }

    #[test]
    fn hit_testing() {
        let l = Layout::new(16, 1, 8, true);
        assert_eq!(l.hit_hex(10.2), (0, 0));
        assert_eq!(l.hit_hex(11.5), (0, 1));
        assert_eq!(l.hit_hex(12.5), (1, 0)); // the gap belongs to the next byte
        assert_eq!(l.hit_hex(200.0), (15, 1));
        assert!(l.in_text(61.0));
        assert_eq!(l.hit_text(61.5), 1);
        assert_eq!(l.hit_text(500.0), 15);
    }

    #[test]
    fn auto_fit() {
        assert_eq!(Layout::auto(77, 1, 8, true).bpr, 16);
        assert_eq!(Layout::auto(76, 1, 8, true).bpr, 8);
        assert_eq!(Layout::auto(10, 1, 8, true).bpr, 8);
        assert_eq!(offset_digits(0xF_FFFF_FFFF, true), 9);
        assert_eq!(offset_digits(5, false), 8);
    }
}
