//! Text encodings for the text pane, typing in the text pane, copying and text search.

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum TextEncoding {
    #[default]
    Ascii,
    Latin1,
    Windows1252,
    Cp437,
    Ebcdic,
    Utf8,
    Utf16Le,
    Utf16Be,
}

impl TextEncoding {
    pub const ALL: [TextEncoding; 8] = [
        TextEncoding::Ascii,
        TextEncoding::Latin1,
        TextEncoding::Windows1252,
        TextEncoding::Cp437,
        TextEncoding::Ebcdic,
        TextEncoding::Utf8,
        TextEncoding::Utf16Le,
        TextEncoding::Utf16Be,
    ];

    pub fn name(self) -> &'static str {
        match self {
            TextEncoding::Ascii => "ASCII",
            TextEncoding::Latin1 => "ISO-8859-1 (Latin-1)",
            TextEncoding::Windows1252 => "Windows-1252",
            TextEncoding::Cp437 => "IBM PC (CP437)",
            TextEncoding::Ebcdic => "EBCDIC (CP037)",
            TextEncoding::Utf8 => "UTF-8",
            TextEncoding::Utf16Le => "UTF-16 LE",
            TextEncoding::Utf16Be => "UTF-16 BE",
        }
    }

    pub fn short_name(self) -> &'static str {
        match self {
            TextEncoding::Ascii => "ASCII",
            TextEncoding::Latin1 => "Latin-1",
            TextEncoding::Windows1252 => "Windows-1252",
            TextEncoding::Cp437 => "CP437",
            TextEncoding::Ebcdic => "EBCDIC",
            TextEncoding::Utf8 => "UTF-8",
            TextEncoding::Utf16Le => "UTF-16 LE",
            TextEncoding::Utf16Be => "UTF-16 BE",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|&e| e == self).unwrap_or(0)
    }

    pub fn from_index(i: usize) -> Self {
        Self::ALL.get(i).copied().unwrap_or_default()
    }
}

const CP437_HIGH: [&str; 8] = [
    "ÇüéâäàåçêëèïîìÄÅ",
    "ÉæÆôöòûùÿÖÜ¢£¥₧ƒ",
    "áíóúñÑªº¿⌐¬½¼¡«»",
    "░▒▓│┤╡╢╖╕╣║╗╝╜╛┐",
    "└┴┬├─┼╞╟╚╔╩╦╠═╬╧",
    "╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀",
    "αßΓπΣσµτΦΘΩδ∞φε∩",
    "≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{A0}",
];

/// EBCDIC code page 037, bytes 0x40..=0xFF. '\0' marks control codes.
const EBCDIC_HIGH: [&str; 12] = [
    " \u{A0}âäàáãåçñ¢.<(+|",
    "&éêëèíîïìß!$*);¬",
    "-/ÂÄÀÁÃÅÇÑ¦,%_>?",
    "øÉÊËÈÍÎÏÌ`:#@'=\"",
    "Øabcdefghi«»ðýþ±",
    "°jklmnopqrªºæ¸Æ¤",
    "µ~stuvwxyz¡¿ÐÝÞ®",
    "^£¥·©§¶¼½¾[]¯¨´×",
    "{ABCDEFGHI\u{AD}ôöòóõ",
    "}JKLMNOPQR¹ûüùúÿ",
    "\\÷STUVWXYZ²ÔÖÒÓÕ",
    "0123456789³ÛÜÙÚ\0",
];

/// The character a byte stands for in a single-byte encoding (None: undefined).
fn raw_char(enc: TextEncoding, b: u8) -> Option<char> {
    match enc {
        TextEncoding::Ascii => (b < 0x80).then_some(b as char),
        TextEncoding::Latin1 => Some(b as char),
        TextEncoding::Windows1252 => {
            let bytes = [b];
            let (s, _) = encoding_rs::WINDOWS_1252.decode_without_bom_handling(&bytes);
            s.chars().next().filter(|&c| c != '\u{FFFD}')
        }
        TextEncoding::Cp437 => {
            if b < 0x80 {
                Some(b as char)
            } else {
                let i = (b - 0x80) as usize;
                CP437_HIGH[i / 16].chars().nth(i % 16)
            }
        }
        TextEncoding::Ebcdic => {
            if b < 0x40 {
                None
            } else {
                let i = (b - 0x40) as usize;
                EBCDIC_HIGH[i / 16].chars().nth(i % 16).filter(|&c| c != '\0')
            }
        }
        _ => (b < 0x80).then_some(b as char),
    }
}

/// Characters that render one cell wide in common monospace fonts. Others are shown
/// as '.' so that the text pane columns stay aligned.
fn is_narrow(c: char) -> bool {
    matches!(c as u32,
        0x20..=0x7E | 0xA0..=0xAC | 0xAE..=0x2FF | 0x370..=0x52F | 0x1E00..=0x1FFF
        | 0x2010..=0x205E | 0x2070..=0x20BF | 0x2100..=0x218F | 0x2190..=0x22FF
        | 0x2302 | 0x2310 | 0x2320 | 0x2321 | 0x2500..=0x259F | 0x25A0)
}

fn display_unit(c: char) -> u16 {
    if is_narrow(c) {
        c as u32 as u16
    } else {
        b'.' as u16
    }
}

const DOT: u16 = b'.' as u16;
const CONT: u16 = b' ' as u16;

pub struct Codec {
    pub enc: TextEncoding,
    display: [u16; 256],
}

impl Codec {
    pub fn new(enc: TextEncoding) -> Self {
        let mut display = [DOT; 256];
        for (b, d) in display.iter_mut().enumerate() {
            if let Some(c) = raw_char(enc, b as u8) {
                if !c.is_control() && (c != '\u{AD}') {
                    *d = c as u32 as u16;
                }
            }
        }
        Codec { enc, display }
    }

    /// Converts `data` (which starts at file offset `base`) to exactly one display
    /// character per byte. Multi-byte characters are shown on their first byte; the
    /// remaining bytes of the character show as blanks.
    pub fn decode_block(&self, data: &[u8], base: u64, out: &mut Vec<u16>) {
        out.clear();
        match self.enc {
            TextEncoding::Utf8 => decode_utf8(data, out),
            TextEncoding::Utf16Le => decode_utf16(data, base, false, out),
            TextEncoding::Utf16Be => decode_utf16(data, base, true, out),
            _ => out.extend(data.iter().map(|&b| self.display[b as usize])),
        }
    }

    /// Encodes text; None if a character can't be represented.
    pub fn encode(&self, s: &str) -> Option<Vec<u8>> {
        match self.enc {
            TextEncoding::Utf8 => Some(s.as_bytes().to_vec()),
            TextEncoding::Utf16Le => Some(s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect()),
            TextEncoding::Utf16Be => Some(s.encode_utf16().flat_map(|u| u.to_be_bytes()).collect()),
            enc => s
                .chars()
                .map(|c| (0..=255u8).find(|&b| raw_char(enc, b) == Some(c)))
                .collect(),
        }
    }

    /// Decodes bytes to a string for copying as text.
    pub fn decode_to_string(&self, data: &[u8]) -> String {
        let clean = |c: char| if c == '\0' || (c.is_control() && !"\r\n\t".contains(c)) { '.' } else { c };
        match self.enc {
            TextEncoding::Utf8 => String::from_utf8_lossy(data).chars().map(clean).collect(),
            TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
                let be = self.enc == TextEncoding::Utf16Be;
                let units: Vec<u16> = data
                    .as_chunks::<2>().0.iter()
                    .map(|p| if be { u16::from_be_bytes([p[0], p[1]]) } else { u16::from_le_bytes([p[0], p[1]]) })
                    .collect();
                String::from_utf16_lossy(&units).chars().map(clean).collect()
            }
            enc => data.iter().map(|&b| raw_char(enc, b).map_or('.', clean)).collect(),
        }
    }
}

fn decode_utf8(data: &[u8], out: &mut Vec<u16>) {
    let mut i = 0;
    while i < data.len() {
        let b = data[i];
        let n = match b {
            0x00..=0x7F => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => 0,
        };
        if n == 1 {
            out.push(if (0x20..0x7F).contains(&b) { b as u16 } else { DOT });
            i += 1;
            continue;
        }
        if n > 1 && i + n <= data.len() {
            if let Ok(s) = std::str::from_utf8(&data[i..i + n]) {
                let c = s.chars().next().unwrap();
                out.push(display_unit(c));
                out.extend(std::iter::repeat_n(CONT, n - 1));
                i += n;
                continue;
            }
        }
        out.push(DOT);
        i += 1;
    }
}

fn decode_utf16(data: &[u8], base: u64, be: bool, out: &mut Vec<u16>) {
    let unit = |i: usize| -> Option<u16> {
        let p = data.get(i..i + 2)?;
        Some(if be { u16::from_be_bytes([p[0], p[1]]) } else { u16::from_le_bytes([p[0], p[1]]) })
    };
    let mut i = 0;
    if base % 2 == 1 && !data.is_empty() {
        out.push(CONT); // second half of a unit that starts before this block
        i = 1;
    }
    while i < data.len() {
        let Some(u) = unit(i) else {
            out.push(DOT);
            break;
        };
        if (0xD800..0xDC00).contains(&u) {
            if let Some(lo) = unit(i + 2).filter(|lo| (0xDC00..0xE000).contains(lo)) {
                let c = char::decode_utf16([u, lo]).next().and_then(|r| r.ok()).unwrap_or('.');
                out.push(display_unit(c));
                out.extend([CONT; 3]);
                i += 4;
                continue;
            }
            out.extend([DOT, CONT]);
        } else if (0xDC00..0xE000).contains(&u) {
            out.extend([DOT, CONT]);
        } else {
            let c = char::from_u32(u as u32).unwrap_or('.');
            out.push(if c.is_control() { DOT } else { display_unit(c) });
            out.push(CONT);
        }
        i += 2;
    }
    out.truncate(data.len());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(enc: TextEncoding, data: &[u8], base: u64) -> String {
        let mut v = Vec::new();
        Codec::new(enc).decode_block(data, base, &mut v);
        assert_eq!(v.len(), data.len());
        String::from_utf16(&v).unwrap()
    }

    #[test]
    fn tables_have_the_right_length() {
        for row in CP437_HIGH {
            assert_eq!(row.chars().count(), 16, "{row}");
        }
        for row in EBCDIC_HIGH {
            assert_eq!(row.chars().count(), 16, "{row}");
        }
    }

    #[test]
    fn single_byte_display() {
        assert_eq!(show(TextEncoding::Ascii, b"Hi\x00\xFF", 0), "Hi..");
        assert_eq!(show(TextEncoding::Latin1, b"\xE9", 0), "é");
        assert_eq!(show(TextEncoding::Windows1252, b"\x80", 0), "€");
        assert_eq!(show(TextEncoding::Cp437, b"\xB0\xC9", 0), "░╔");
        assert_eq!(show(TextEncoding::Ebcdic, b"\xC8\x85\x93\x93\x96", 0), "Hello");
    }

    #[test]
    fn multi_byte_display() {
        assert_eq!(show(TextEncoding::Utf8, "aé€".as_bytes(), 0), "aé €  ");
        assert_eq!(show(TextEncoding::Utf8, b"\xC3", 0), ".");
        assert_eq!(show(TextEncoding::Utf16Le, b"A\0B\0", 0), "A B ");
        assert_eq!(show(TextEncoding::Utf16Le, b"\0B\0", 1), " B ");
        assert_eq!(show(TextEncoding::Utf16Be, b"\0A", 0), "A ");
    }

    #[test]
    fn encode_round_trip() {
        for enc in TextEncoding::ALL {
            let c = Codec::new(enc);
            let bytes = c.encode("Hello").unwrap();
            assert_eq!(c.decode_to_string(&bytes), "Hello", "{enc:?}");
        }
        assert_eq!(Codec::new(TextEncoding::Ascii).encode("é"), None);
        assert_eq!(Codec::new(TextEncoding::Latin1).encode("é"), Some(vec![0xE9]));
    }
}
