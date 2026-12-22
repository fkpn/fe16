//! The modeless Find dialog.

use super::*;
use crate::app::{App, SearchSpec};
use crate::ids::*;
use crate::theme;
use crate::util::{loword, res_id};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::EM_SETSEL;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, SetFocus};

/// Creates the dialog, pre-filled with `init`.
pub fn create(owner: HWND, app: *mut App, init: &SearchSpec) -> Option<HWND> {
    let boxed = Box::into_raw(Box::new((app, init.clone())));
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        match CreateDialogParamW(Some(hinst.into()), res_id(IDD_FIND), Some(owner), Some(proc_), LPARAM(boxed as isize)) {
            Ok(h) => {
                let _ = ShowWindow(h, SW_SHOW);
                Some(h)
            }
            Err(_) => {
                drop(Box::from_raw(boxed));
                None
            }
        }
    }
}

/// Fills in a dialog that is already open and focuses the text box.
pub fn fill(dlg: HWND, spec: &SearchSpec) {
    set_text(dlg, IDC_FIND_TEXT, &spec.text);
    set_checked(dlg, IDC_FIND_MODE_TEXT, !spec.hex);
    set_checked(dlg, IDC_FIND_MODE_HEX, spec.hex);
    set_checked(dlg, IDC_FIND_CASE, spec.match_case);
    update_state(dlg);
    unsafe {
        let edit = item(dlg, IDC_FIND_TEXT);
        let _ = SetFocus(Some(edit));
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
}

fn read(dlg: HWND) -> SearchSpec {
    SearchSpec {
        text: get_text(dlg, IDC_FIND_TEXT),
        hex: is_checked(dlg, IDC_FIND_MODE_HEX),
        match_case: is_checked(dlg, IDC_FIND_CASE),
    }
}

fn update_state(dlg: HWND) {
    let hex = is_checked(dlg, IDC_FIND_MODE_HEX);
    unsafe {
        let _ = EnableWindow(item(dlg, IDC_FIND_CASE), !hex);
    }
    let app = user::<App>(dlg);
    if !app.is_null() {
        let hint = if hex {
            "Hex bytes, e.g. 4D 5A 90 00. Use ?? for any byte.".to_string()
        } else {
            format!("Text is encoded as {} (change it in View \u{203A} Text Encoding).", unsafe { (*app).encoding_name() })
        };
        set_text(dlg, IDC_FIND_INFO, &hint);
    }
}

unsafe extern "system" fn proc_(dlg: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> isize {
    if let Some(b) = theme::ctl_color(msg, wp) {
        return b;
    }
    unsafe {
        match msg {
            WM_INITDIALOG => {
                let boxed = Box::from_raw(lp.0 as *mut (*mut App, SearchSpec));
                let (app, init) = *boxed;
                set_user(dlg, app);
                place(dlg, Place::TopRight);
                theme::apply_dialog(dlg, theme::is_dark());
                fill(dlg, &init);
                0 // focus was set by fill()
            }
            WM_ACTIVATE => {
                if loword(wp.0) != 0 {
                    update_state(dlg);
                }
                0
            }
            WM_COMMAND => {
                let id = loword(wp.0);
                let app = user::<App>(dlg);
                match id {
                    IDC_FIND_MODE_TEXT | IDC_FIND_MODE_HEX => update_state(dlg),
                    x if x == IDOK.0 as u16 || x == IDC_FIND_PREV => {
                        if !app.is_null() {
                            (*app).find_from_dialog(read(dlg), x == IDOK.0 as u16);
                        }
                    }
                    x if x == IDCANCEL.0 as u16 => {
                        let _ = DestroyWindow(dlg);
                    }
                    _ => {}
                }
                1
            }
            WM_DESTROY => {
                let app = user::<App>(dlg);
                if !app.is_null() {
                    (*app).find_dialog_closed(read(dlg));
                }
                0
            }
            _ => 0,
        }
    }
}
