//! Dialogs defined in res/app.rc, plus helpers they share.

pub mod find;
pub mod goto;
pub mod options;

use crate::util::{wide, window_text};
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Controls::{CheckDlgButton, IsDlgButtonChecked, BST_CHECKED, BST_UNCHECKED};
use windows::Win32::UI::WindowsAndMessaging::*;

/// DWLP_USER on 64-bit Windows.
const DWLP_USER: WINDOW_LONG_PTR_INDEX = WINDOW_LONG_PTR_INDEX(16);

pub(crate) fn set_user<T>(dlg: HWND, p: *mut T) {
    unsafe {
        SetWindowLongPtrW(dlg, DWLP_USER, p as isize);
    }
}

pub(crate) fn user<T>(dlg: HWND) -> *mut T {
    unsafe { GetWindowLongPtrW(dlg, DWLP_USER) as *mut T }
}

/// Where to put a dialog relative to its owner window.
pub(crate) enum Place {
    Center,
    TopRight,
}

pub(crate) fn place(dlg: HWND, how: Place) {
    unsafe {
        let Ok(owner) = GetWindow(dlg, GW_OWNER) else { return };
        let (mut ro, mut rd) = (RECT::default(), RECT::default());
        if GetWindowRect(owner, &mut ro).is_err() || GetWindowRect(dlg, &mut rd).is_err() {
            return;
        }
        let (w, h) = (rd.right - rd.left, rd.bottom - rd.top);
        let (x, y) = match how {
            Place::Center => (ro.left + (ro.right - ro.left - w) / 2, ro.top + (ro.bottom - ro.top - h) / 2),
            Place::TopRight => {
                let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(owner).max(96);
                (ro.right - w - crate::util::scale(40, dpi), ro.top + crate::util::scale(110, dpi))
            }
        };
        let _ = SetWindowPos(dlg, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
    }
}

pub(crate) fn item(dlg: HWND, id: u16) -> HWND {
    unsafe { GetDlgItem(Some(dlg), id as i32).unwrap_or_default() }
}

pub(crate) fn get_text(dlg: HWND, id: u16) -> String {
    window_text(item(dlg, id))
}

pub(crate) fn set_text(dlg: HWND, id: u16, s: &str) {
    let w = wide(s);
    unsafe {
        let _ = SetDlgItemTextW(dlg, id as i32, PCWSTR(w.as_ptr()));
    }
}

pub(crate) fn is_checked(dlg: HWND, id: u16) -> bool {
    unsafe { IsDlgButtonChecked(dlg, id as i32) == BST_CHECKED.0 }
}

pub(crate) fn set_checked(dlg: HWND, id: u16, on: bool) {
    unsafe {
        let _ = CheckDlgButton(dlg, id as i32, if on { BST_CHECKED } else { BST_UNCHECKED });
    }
}

pub(crate) fn cb_add(dlg: HWND, id: u16, s: &str) {
    let w = wide(s);
    unsafe {
        SendMessageW(item(dlg, id), CB_ADDSTRING, None, Some(LPARAM(w.as_ptr() as isize)));
    }
}

pub(crate) fn cb_select(dlg: HWND, id: u16, index: usize) {
    unsafe {
        SendMessageW(item(dlg, id), CB_SETCURSEL, Some(WPARAM(index)), None);
    }
}

pub(crate) fn cb_selected(dlg: HWND, id: u16) -> Option<usize> {
    let r = unsafe { SendMessageW(item(dlg, id), CB_GETCURSEL, None, None) }.0;
    (r >= 0).then_some(r as usize)
}

/// Index of the item with exactly this text (case-insensitive).
pub(crate) fn cb_find(dlg: HWND, id: u16, s: &str) -> Option<usize> {
    let w = wide(s);
    let r = unsafe { SendMessageW(item(dlg, id), CB_FINDSTRINGEXACT, Some(WPARAM(usize::MAX)), Some(LPARAM(w.as_ptr() as isize))) }.0;
    (r >= 0).then_some(r as usize)
}

pub(crate) fn cb_selected_text(dlg: HWND, id: u16) -> Option<String> {
    let i = cb_selected(dlg, id)?;
    let h = item(dlg, id);
    unsafe {
        let n = SendMessageW(h, CB_GETLBTEXTLEN, Some(WPARAM(i)), None).0;
        if n < 0 {
            return None;
        }
        let mut buf = vec![0u16; n as usize + 1];
        SendMessageW(h, CB_GETLBTEXT, Some(WPARAM(i)), Some(LPARAM(buf.as_mut_ptr() as isize)));
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}
