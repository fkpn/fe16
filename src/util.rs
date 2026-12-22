//! Formatting and parsing helpers shared by both front ends.

/// 1234567 -> "1,234,567"
pub fn thousands(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn hex_string(bytes: &[u8], upper: bool) -> String {
    let mut s = String::with_capacity(bytes.len() * 3);
    for (i, b) in bytes.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        if upper {
            s.push_str(&format!("{b:02X}"));
        } else {
            s.push_str(&format!("{b:02x}"));
        }
    }
    s
}

/// Parses text such as "DE AD be ef", "0xDE,0xAD" or "deadbeef" into bytes.
pub fn parse_hex_bytes(s: &str) -> Option<Vec<u8>> {
    let mut digits = Vec::new();
    for tok in s.split(|c: char| c.is_whitespace() || c == ',' || c == '-' || c == ':') {
        let tok = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")).unwrap_or(tok);
        if tok.len() % 2 != 0 {
            return None;
        }
        for c in tok.chars() {
            digits.push(c.to_digit(16)? as u8);
        }
    }
    if digits.is_empty() {
        return None;
    }
    Some(digits.chunks(2).map(|p| (p[0] << 4) | p[1]).collect())
}

/// Parses a Go To offset: "1A2B", "0x1A2B", "1a2bh", "+100" (relative) or "-0x10".
/// The result is clamped to the file size.
pub fn parse_offset(text: &str, hex_default: bool, len: u64, caret: u64) -> Result<u64, String> {
    let t = text.trim().replace(['_', ' ', ','], "");
    if t.is_empty() {
        return Err("Enter an offset.".into());
    }
    let (sign, rest) = match t.chars().next() {
        Some('+') => (1i8, &t[1..]),
        Some('-') => (-1i8, &t[1..]),
        _ => (0i8, &t[..]),
    };
    let (digits, hex) = if let Some(r) = rest.strip_prefix("0x").or_else(|| rest.strip_prefix("0X")) {
        (r, true)
    } else if let Some(r) = rest.strip_suffix('h').or_else(|| rest.strip_suffix('H')) {
        (r, true)
    } else {
        (rest, hex_default)
    };
    let v = u64::from_str_radix(digits, if hex { 16 } else { 10 })
        .map_err(|_| format!("\"{}\" isn't a valid {} number.", text.trim(), if hex { "hexadecimal" } else { "decimal" }))?;
    let pos = match sign {
        1 => caret.saturating_add(v),
        -1 => caret.saturating_sub(v),
        _ => v,
    };
    Ok(pos.min(len))
}

/// A friendlier message for the file errors people actually run into.
pub fn describe_io_error(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(5) => "Access is denied. You may need administrator rights, or the file is read-only.".into(),
        Some(32) => "The file is in use by another program.".into(),
        Some(112) => "There isn't enough space on the disk.".into(),
        _ => e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn helpers() {
        assert_eq!(thousands(0), "0");
        assert_eq!(thousands(1234567), "1,234,567");
        assert_eq!(hex_string(&[0xde, 0x0a], true), "DE 0A");
        assert_eq!(parse_hex_bytes("de AD 0x01,02"), Some(vec![0xde, 0xad, 1, 2]));
        assert_eq!(parse_hex_bytes("abc"), None);
        assert_eq!(parse_hex_bytes("hello"), None);
    }

    #[test]
    fn offsets() {
        assert_eq!(parse_offset("1A", true, 1000, 0), Ok(26));
        assert_eq!(parse_offset("26", false, 1000, 0), Ok(26));
        assert_eq!(parse_offset("0x1A", false, 1000, 0), Ok(26));
        assert_eq!(parse_offset("1Ah", false, 1000, 0), Ok(26));
        assert_eq!(parse_offset("+10", false, 1000, 5), Ok(15));
        assert_eq!(parse_offset("-10", false, 1000, 5), Ok(0));
        assert_eq!(parse_offset("FFFFFF", true, 1000, 0), Ok(1000));
        assert!(parse_offset("xyz", true, 1000, 0).is_err());
    }
}
