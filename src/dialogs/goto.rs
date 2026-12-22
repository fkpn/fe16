//! The Go To Offset dialog.

use super::*;
use crate::ids::*;
use crate::theme;
use crate::util::{error_box, loword, res_id};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

struct Params {
    len: u64,
    caret: u64,
    hex: bool,
    result: Option<u64>,
}

/// Shows the dialog; returns the chosen offset (clamped to the file size).
/// `hex` is the default number base and is updated with the user's choice.
pub fn show(owner: HWND, len: u64, caret: u64, hex: &mut bool) -> Option<u64> {
    let mut p = Params { len, caret, hex: *hex, result: None };
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        DialogBoxParamW(Some(hinst.into()), res_id(IDD_GOTO), Some(owner), Some(proc_), LPARAM(&mut p as *mut Params as isize));
    }
    *hex = p.hex;
    p.result
}

/// Parses "1A2B", "0x1A2B", "1a2bh", "+100" (relative) or "-0x10".
pub fn parse(text: &str, hex_default: bool, len: u64, caret: u64) -> Result<u64, String> {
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

unsafe extern "system" fn proc_(dlg: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if let Some(b) = theme::ctl_color(msg, wp) {
        return b;
    }
    unsafe {
        match msg {
            WM_INITDIALOG => {
                let p = &mut *(lp.0 as *mut Params);
                set_user(dlg, p as *mut Params);
                place(dlg, Place::Center);
                theme::apply_dialog(dlg, theme::is_dark());
                set_checked(dlg, IDC_GOTO_HEX, p.hex);
                set_checked(dlg, IDC_GOTO_DEC, !p.hex);
                let s = if p.hex { format!("{:X}", p.caret) } else { p.caret.to_string() };
                set_text(dlg, IDC_GOTO_TEXT, &s);
                1
            }
            WM_COMMAND => {
                let id = loword(wp.0) as i32;
                let p = &mut *user::<Params>(dlg);
                if id == IDOK.0 {
                    let hex = is_checked(dlg, IDC_GOTO_HEX);
                    match parse(&get_text(dlg, IDC_GOTO_TEXT), hex, p.len, p.caret) {
                        Ok(v) => {
                            p.hex = hex;
                            p.result = Some(v);
                            let _ = EndDialog(dlg, 1);
                        }
                        Err(e) => error_box(dlg, &e),
                    }
                } else if id == IDCANCEL.0 {
                    let _ = EndDialog(dlg, 0);
                }
                1
            }
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn offsets() {
        assert_eq!(parse("1A", true, 1000, 0), Ok(26));
        assert_eq!(parse("26", false, 1000, 0), Ok(26));
        assert_eq!(parse("0x1A", false, 1000, 0), Ok(26));
        assert_eq!(parse("1Ah", false, 1000, 0), Ok(26));
        assert_eq!(parse("+10", false, 1000, 5), Ok(15));
        assert_eq!(parse("-10", false, 1000, 5), Ok(0));
        assert_eq!(parse("FFFFFF", true, 1000, 0), Ok(1000));
        assert!(parse("xyz", true, 1000, 0).is_err());
    }
}
