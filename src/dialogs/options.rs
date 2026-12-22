//! The Options dialog: font, layout, encoding and theme.

use super::*;
use crate::encoding::TextEncoding;
use crate::ids::*;
use crate::settings::{Settings, ThemeMode};
use crate::theme;
use crate::util::{error_box, loword, res_id};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;

struct Params {
    settings: Settings,
    fonts: Vec<String>,
    current_font: String,
    ok: bool,
}

const BPR: [(u32, &str); 4] = [(0, "Fit to window"), (8, "8"), (16, "16"), (32, "32")];
const GROUPS: [(u32, &str); 4] = [(1, "1 (byte)"), (2, "2 (word)"), (4, "4 (dword)"), (8, "8 (qword)")];
const THEMES: [(ThemeMode, &str); 3] = [(ThemeMode::System, "Use system setting"), (ThemeMode::Light, "Light"), (ThemeMode::Dark, "Dark")];
const SIZES: [u32; 14] = [8, 9, 10, 11, 12, 13, 14, 16, 18, 20, 22, 24, 28, 36];

/// Shows the dialog; returns the new settings if the user pressed OK.
pub fn show(owner: HWND, settings: &Settings, fonts: Vec<String>, current_font: &str) -> Option<Settings> {
    let mut p = Params { settings: settings.clone(), fonts, current_font: current_font.to_string(), ok: false };
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        DialogBoxParamW(Some(hinst.into()), res_id(IDD_OPTIONS), Some(owner), Some(proc_), LPARAM(&mut p as *mut Params as isize));
    }
    p.ok.then_some(p.settings)
}

fn init(dlg: HWND, p: &Params) {
    let s = &p.settings;
    for f in &p.fonts {
        cb_add(dlg, IDC_OPT_FONT, f);
    }
    if cb_find(dlg, IDC_OPT_FONT, &p.current_font).is_none() {
        cb_add(dlg, IDC_OPT_FONT, &p.current_font);
    }
    if let Some(i) = cb_find(dlg, IDC_OPT_FONT, &p.current_font) {
        cb_select(dlg, IDC_OPT_FONT, i);
    }
    for sz in SIZES {
        cb_add(dlg, IDC_OPT_SIZE, &sz.to_string());
    }
    let size = if s.font_size.fract() == 0.0 { format!("{}", s.font_size as u32) } else { format!("{:.1}", s.font_size) };
    set_text(dlg, IDC_OPT_SIZE, &size);

    for (i, (v, name)) in BPR.iter().enumerate() {
        cb_add(dlg, IDC_OPT_BPR, name);
        if *v == s.bytes_per_row {
            cb_select(dlg, IDC_OPT_BPR, i);
        }
    }
    for (i, (v, name)) in GROUPS.iter().enumerate() {
        cb_add(dlg, IDC_OPT_GROUP, name);
        if *v == s.group_size {
            cb_select(dlg, IDC_OPT_GROUP, i);
        }
    }
    for e in TextEncoding::ALL {
        cb_add(dlg, IDC_OPT_ENCODING, e.name());
    }
    cb_select(dlg, IDC_OPT_ENCODING, s.encoding.index());
    for (i, (v, name)) in THEMES.iter().enumerate() {
        cb_add(dlg, IDC_OPT_THEME, name);
        if *v == s.theme {
            cb_select(dlg, IDC_OPT_THEME, i);
        }
    }
    set_checked(dlg, IDC_OPT_TEXTPANE, s.show_text);
    set_checked(dlg, IDC_OPT_HEXOFFSET, s.hex_offsets);
    set_checked(dlg, IDC_OPT_UPPERCASE, s.uppercase);
    set_checked(dlg, IDC_OPT_STATUSBAR, s.show_status);
}

fn read(dlg: HWND, p: &mut Params) -> Result<(), String> {
    let size: f32 = get_text(dlg, IDC_OPT_SIZE)
        .trim()
        .parse()
        .ok()
        .filter(|v: &f32| (6.0..=72.0).contains(v))
        .ok_or("Enter a font size from 6 to 72.")?;
    let s = &mut p.settings;
    s.font_size = size;
    if let Some(f) = cb_selected_text(dlg, IDC_OPT_FONT) {
        s.font_name = f;
    }
    if let Some(i) = cb_selected(dlg, IDC_OPT_BPR) {
        s.bytes_per_row = BPR[i.min(BPR.len() - 1)].0;
    }
    if let Some(i) = cb_selected(dlg, IDC_OPT_GROUP) {
        s.group_size = GROUPS[i.min(GROUPS.len() - 1)].0;
    }
    if let Some(i) = cb_selected(dlg, IDC_OPT_ENCODING) {
        s.encoding = TextEncoding::from_index(i);
    }
    if let Some(i) = cb_selected(dlg, IDC_OPT_THEME) {
        s.theme = THEMES[i.min(THEMES.len() - 1)].0;
    }
    s.show_text = is_checked(dlg, IDC_OPT_TEXTPANE);
    s.hex_offsets = is_checked(dlg, IDC_OPT_HEXOFFSET);
    s.uppercase = is_checked(dlg, IDC_OPT_UPPERCASE);
    s.show_status = is_checked(dlg, IDC_OPT_STATUSBAR);
    Ok(())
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
                init(dlg, p);
                1
            }
            WM_COMMAND => {
                let id = loword(wp.0) as i32;
                let p = &mut *user::<Params>(dlg);
                if id == IDOK.0 {
                    match read(dlg, p) {
                        Ok(()) => {
                            p.ok = true;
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
