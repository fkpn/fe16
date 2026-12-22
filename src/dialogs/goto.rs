//! The Go To Offset dialog.

use super::*;
use crate::ids::*;
use crate::theme;
use crate::util::{error_box, loword, parse_offset, res_id};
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
                    match parse_offset(&get_text(dlg, IDC_GOTO_TEXT), hex, p.len, p.caret) {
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
