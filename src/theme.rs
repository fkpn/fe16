//! Light/dark mode: system setting detection, dark title bars, dark menus and
//! controls, and the colour palette for the hex view and status bar.
//!
//! Dark popup menus, scroll bars and common controls rely on the same uxtheme
//! entry points (by ordinal) that Windows Terminal and Notepad++ use; they are
//! only used on Windows 10 1809 (build 17763) and later.

use crate::settings::ThemeMode;
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use windows::core::{w, BOOL, PCSTR, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Accessibility::{HCF_HIGHCONTRASTON, HIGHCONTRASTW};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, IsWindowEnabled};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    pub bg: u32,
    pub text: u32,
    pub offset: u32,
    pub header: u32,
    pub modified: u32,
    pub sel: u32,
    pub sel_inactive: u32,
    pub caret: u32,
    pub grid: u32,
    pub status_bg: u32,
    pub status_text: u32,
    pub status_border: u32,
}

const LIGHT: Palette = Palette {
    bg: 0xFFFFFF,
    text: 0x1E1E1E,
    offset: 0x7A7A7A,
    header: 0x7A7A7A,
    modified: 0xC42B1C,
    sel: 0xCCE4F7,
    sel_inactive: 0xE5E5E5,
    caret: 0x000000,
    grid: 0xE0E0E0,
    status_bg: 0xF3F3F3,
    status_text: 0x1B1B1B,
    status_border: 0xE0E0E0,
};

const DARK: Palette = Palette {
    bg: 0x1E1E1E,
    text: 0xD4D4D4,
    offset: 0x858585,
    header: 0x858585,
    modified: 0xFF7B72,
    sel: 0x264F78,
    sel_inactive: 0x3A3D41,
    caret: 0xE8E8E8,
    grid: 0x333333,
    status_bg: 0x202020,
    status_text: 0xE0E0E0,
    status_border: 0x333333,
};

pub fn palette(dark: bool) -> Palette {
    if dark { DARK } else { LIGHT }
}

// Dialog and menu bar colours in dark mode.
const DLG_BG: u32 = 0x202020;
const CTL_BG: u32 = 0x2B2B2B;
const DLG_TEXT: u32 = 0xF0F0F0;
const DISABLED_TEXT: u32 = 0x7A7A7A;
const MENU_BG: u32 = 0x202020;
const MENU_HOT: u32 = 0x3D3D3D;

/// 0xRRGGBB -> COLORREF (0x00BBGGRR)
pub fn colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

static DARK_NOW: AtomicBool = AtomicBool::new(false);

pub fn is_dark() -> bool {
    DARK_NOW.load(Ordering::Relaxed)
}

pub fn set_dark(dark: bool) {
    DARK_NOW.store(dark, Ordering::Relaxed);
}

type SetPreferredAppModeFn = unsafe extern "system" fn(i32) -> i32;
type AllowDarkModeForWindowFn = unsafe extern "system" fn(HWND, bool) -> bool;
type VoidFn = unsafe extern "system" fn();

#[derive(Default)]
struct Api {
    set_app_mode: Option<SetPreferredAppModeFn>,
    allow_window: Option<AllowDarkModeForWindowFn>,
    refresh_policy: Option<VoidFn>,
    flush_menus: Option<VoidFn>,
}

static API: OnceLock<Api> = OnceLock::new();

fn api() -> &'static Api {
    API.get_or_init(|| unsafe {
        if windows_build() < 17763 {
            return Api::default();
        }
        let Ok(h) = LoadLibraryExW(w!("uxtheme.dll"), None, LOAD_LIBRARY_SEARCH_SYSTEM32) else {
            return Api::default();
        };
        let get = |ord: usize| GetProcAddress(h, PCSTR(ord as *const u8));
        Api {
            set_app_mode: get(135).map(|f| std::mem::transmute::<_, SetPreferredAppModeFn>(f)),
            allow_window: get(133).map(|f| std::mem::transmute::<_, AllowDarkModeForWindowFn>(f)),
            refresh_policy: get(104).map(|f| std::mem::transmute::<_, VoidFn>(f)),
            flush_menus: get(136).map(|f| std::mem::transmute::<_, VoidFn>(f)),
        }
    })
}

fn windows_build() -> u32 {
    let mut buf = [0u16; 32];
    let mut size = std::mem::size_of_val(&buf) as u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!("SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion"),
            w!("CurrentBuildNumber"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if r != ERROR_SUCCESS {
        return 0;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..n]).trim().parse().unwrap_or(0)
}

/// True when Windows is set to dark mode for apps.
pub fn system_prefers_dark() -> bool {
    let mut data: u32 = 1;
    let mut size = 4u32;
    let r = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize"),
            w!("AppsUseLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some((&mut data as *mut u32).cast()),
            Some(&mut size),
        )
    };
    r == ERROR_SUCCESS && data == 0 && !high_contrast()
}

fn high_contrast() -> bool {
    let mut hc = HIGHCONTRASTW { cbSize: std::mem::size_of::<HIGHCONTRASTW>() as u32, ..Default::default() };
    unsafe {
        SystemParametersInfoW(SPI_GETHIGHCONTRAST, hc.cbSize, Some((&mut hc as *mut HIGHCONTRASTW).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
            .is_ok()
            && (hc.dwFlags & HCF_HIGHCONTRASTON) == HCF_HIGHCONTRASTON
    }
}

pub fn effective_dark(mode: ThemeMode) -> bool {
    match mode {
        ThemeMode::System => system_prefers_dark(),
        ThemeMode::Light => false,
        ThemeMode::Dark => !high_contrast(),
    }
}

/// Tells Windows how popup menus etc. should be drawn for this app.
pub fn set_app_mode(mode: ThemeMode) {
    let a = api();
    unsafe {
        if let Some(f) = a.set_app_mode {
            f(match mode {
                ThemeMode::System => 1, // AllowDark
                ThemeMode::Dark => 2,   // ForceDark
                ThemeMode::Light => 3,  // ForceLight
            });
        }
        refresh_policy();
    }
}

/// Re-reads the system colour policy (after a WM_SETTINGCHANGE).
pub fn refresh_policy() {
    let a = api();
    unsafe {
        if let Some(f) = a.refresh_policy {
            f();
        }
        if let Some(f) = a.flush_menus {
            f();
        }
    }
}

fn allow_dark(hwnd: HWND, dark: bool) {
    if let Some(f) = api().allow_window {
        unsafe {
            f(hwnd, dark);
        }
    }
}

/// Dark or light title bar for a top-level window.
pub fn apply_window(hwnd: HWND, dark: bool) {
    allow_dark(hwnd, dark);
    let v = BOOL::from(dark);
    unsafe {
        let p = (&v as *const BOOL).cast();
        if DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, p, 4).is_err() {
            // Windows 10 before 20H1 used attribute 19.
            let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(19), p, 4);
        }
    }
}

/// Dark or default theme for a control (scroll bars, buttons, edits, combo boxes).
pub fn apply_control(hwnd: HWND, dark: bool, dark_class: PCWSTR) {
    allow_dark(hwnd, dark);
    unsafe {
        let _ = if dark { SetWindowTheme(hwnd, dark_class, PCWSTR::null()) } else { SetWindowTheme(hwnd, w!("Explorer"), PCWSTR::null()) };
        SendMessageW(hwnd, WM_THEMECHANGED, None, None);
    }
}

/// Themes a dialog and all of its controls.
pub fn apply_dialog(dlg: HWND, dark: bool) {
    apply_window(dlg, dark);
    unsafe {
        let _ = EnumChildWindows(Some(dlg), Some(theme_child), LPARAM(dark as isize));
        let _ = InvalidateRect(Some(dlg), None, true);
    }
}

unsafe extern "system" fn theme_child(child: HWND, lp: LPARAM) -> BOOL {
    let dark = lp.0 != 0;
    let mut name = [0u16; 32];
    let n = unsafe { GetClassNameW(child, &mut name) } as usize;
    let class = String::from_utf16_lossy(&name[..n]);
    match class.to_ascii_lowercase().as_str() {
        "button" => {
            let kind = unsafe { GetWindowLongW(child, GWL_STYLE) } as u32 & 0xF;
            if is_check_or_radio(kind) {
                unsafe {
                    let _ = SetWindowSubclass(child, Some(check_subclass), 1, 0);
                }
            }
            apply_control(child, dark, w!("DarkMode_Explorer"));
        }
        "edit" | "combobox" => apply_control(child, dark, w!("DarkMode_CFD")),
        "listbox" | "scrollbar" => apply_control(child, dark, w!("DarkMode_Explorer")),
        _ => {}
    }
    unsafe {
        let _ = InvalidateRect(Some(child), None, true);
    }
    TRUE
}

fn is_check_or_radio(kind: u32) -> bool {
    // BS_CHECKBOX, BS_AUTOCHECKBOX, BS_RADIOBUTTON, BS_3STATE, BS_AUTO3STATE, BS_AUTORADIOBUTTON
    matches!(kind, 2 | 3 | 4 | 5 | 6 | 9)
}

struct Brushes {
    dlg: isize,
    ctl: isize,
    menu: isize,
    menu_hot: isize,
}

fn brushes() -> &'static Brushes {
    static B: OnceLock<Brushes> = OnceLock::new();
    B.get_or_init(|| unsafe {
        Brushes {
            dlg: CreateSolidBrush(colorref(DLG_BG)).0 as isize,
            ctl: CreateSolidBrush(colorref(CTL_BG)).0 as isize,
            menu: CreateSolidBrush(colorref(MENU_BG)).0 as isize,
            menu_hot: CreateSolidBrush(colorref(MENU_HOT)).0 as isize,
        }
    })
}

fn brush(h: isize) -> HBRUSH {
    HBRUSH(h as *mut _)
}

/// Handles WM_CTLCOLOR* in dialogs. Returns the brush to return from the dialog proc.
pub fn ctl_color(msg: u32, wp: WPARAM) -> Option<isize> {
    if !is_dark() {
        return None;
    }
    let hdc = HDC(wp.0 as *mut _);
    let b = brushes();
    unsafe {
        match msg {
            WM_CTLCOLORDLG => Some(b.dlg),
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                SetTextColor(hdc, colorref(DLG_TEXT));
                SetBkColor(hdc, colorref(DLG_BG));
                Some(b.dlg)
            }
            WM_CTLCOLOREDIT | WM_CTLCOLORLISTBOX => {
                SetTextColor(hdc, colorref(DLG_TEXT));
                SetBkColor(hdc, colorref(CTL_BG));
                Some(b.ctl)
            }
            _ => None,
        }
    }
}

/// Check boxes and radio buttons ignore WM_CTLCOLORSTATIC text colours when themed,
/// so in dark mode they are painted here.
unsafe extern "system" fn check_subclass(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, _id: usize, _data: usize) -> LRESULT {
    if !is_dark() {
        return unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
    }
    match msg {
        WM_PAINT => {
            unsafe { paint_check(hwnd) };
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_KEYDOWN | WM_KEYUP | BM_SETCHECK | BM_SETSTATE | WM_ENABLE | WM_SETFOCUS
        | WM_KILLFOCUS | WM_UPDATEUISTATE | WM_SETTEXT | WM_MOUSELEAVE | WM_CAPTURECHANGED => {
            let r = unsafe { DefSubclassProc(hwnd, msg, wp, lp) };
            unsafe {
                let _ = InvalidateRect(Some(hwnd), None, false);
            }
            r
        }
        _ => unsafe { DefSubclassProc(hwnd, msg, wp, lp) },
    }
}

unsafe fn paint_check(hwnd: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let hdc = BeginPaint(hwnd, &mut ps);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        FillRect(hdc, &rc, brush(brushes().dlg));

        let kind = GetWindowLongW(hwnd, GWL_STYLE) as u32 & 0xF;
        let radio = kind == 4 || kind == 9;
        let checked = SendMessageW(hwnd, BM_GETCHECK, None, None).0 == 1;
        let st = SendMessageW(hwnd, BM_GETSTATE, None, None).0 as u32;
        let enabled = IsWindowEnabled(hwnd).as_bool();
        let pushed = st & 0x4 != 0; // BST_PUSHED
        let hot = st & 0x200 != 0; // BST_HOT
        let base = if !enabled { 4 } else if pushed { 3 } else if hot { 2 } else { 1 };
        let state = base + if checked { 4 } else { 0 };
        let part = if radio { 2 } else { 3 }; // BP_RADIOBUTTON / BP_CHECKBOX

        let dpi = GetDpiForWindow(hwnd).max(96);
        let size = crate::util::scale(13, dpi);
        let top = (rc.top + rc.bottom - size) / 2;
        let glyph = RECT { left: rc.left, top, right: rc.left + size, bottom: top + size };
        let theme = OpenThemeData(Some(hwnd), w!("Button"));
        if !theme.is_invalid() {
            let _ = DrawThemeBackground(theme, hdc, part, state, &glyph, None);
            let _ = CloseThemeData(theme);
        }

        let mut text: Vec<u16> = crate::util::window_text(hwnd).encode_utf16().collect();
        let font = HFONT(SendMessageW(hwnd, WM_GETFONT, None, None).0 as *mut _);
        let old = SelectObject(hdc, font.into());
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, colorref(if enabled { DLG_TEXT } else { DISABLED_TEXT }));
        let ui = SendMessageW(hwnd, WM_QUERYUISTATE, None, None).0 as u32;
        let mut flags = DT_SINGLELINE | DT_VCENTER | DT_LEFT;
        if ui & UISF_HIDEACCEL != 0 {
            flags |= DT_HIDEPREFIX;
        }
        let mut tr = rc;
        tr.left = glyph.right + crate::util::scale(5, dpi);
        DrawTextW(hdc, &mut text, &mut tr, flags);
        if GetFocus() == hwnd && ui & UISF_HIDEFOCUS == 0 {
            let mut calc = RECT { left: tr.left, top: 0, right: tr.right, bottom: 0 };
            DrawTextW(hdc, &mut text, &mut calc, (flags & !DT_VCENTER) | DT_CALCRECT);
            let h = calc.bottom - calc.top;
            let y = (tr.top + tr.bottom - h) / 2;
            let fr = RECT { left: calc.left - 1, top: y - 1, right: calc.right + 1, bottom: y + h + 1 };
            let _ = DrawFocusRect(hdc, &fr);
        }
        SelectObject(hdc, old);
        let _ = EndPaint(hwnd, &ps);
    }
}

// ---------------------------------------------------------------------------
// Dark menu bar. The menu bar itself is not covered by the app mode, so it is
// painted through the undocumented WM_UAHDRAWMENU / WM_UAHDRAWMENUITEM messages.

const WM_UAHDRAWMENU: u32 = 0x0091;
const WM_UAHDRAWMENUITEM: u32 = 0x0092;

#[repr(C)]
struct UahMenu {
    hmenu: HMENU,
    hdc: HDC,
    flags: u32,
}

#[repr(C)]
struct UahMenuItem {
    position: i32,
    metrics: [u32; 8],
    popup_metrics: [u32; 5],
}

#[repr(C)]
struct UahDrawMenuItem {
    dis: DRAWITEMSTRUCT,
    um: UahMenu,
    umi: UahMenuItem,
}

thread_local! {
    static MENU_THEME: Cell<isize> = const { Cell::new(0) };
}

/// Call on WM_THEMECHANGED so the cached menu theme is reopened.
pub fn reset_menu_theme() {
    MENU_THEME.with(|t| {
        let h = t.replace(0);
        if h != 0 {
            unsafe {
                let _ = CloseThemeData(HTHEME(h));
            }
        }
    });
}

fn menu_theme(hwnd: HWND) -> HTHEME {
    MENU_THEME.with(|t| {
        if t.get() == 0 {
            t.set(unsafe { OpenThemeData(Some(hwnd), w!("Menu")) }.0);
        }
        HTHEME(t.get())
    })
}

/// Paints the menu bar in dark mode. Returns Some when the message was handled.
pub fn menubar_message(hwnd: HWND, msg: u32, lp: LPARAM) -> Option<LRESULT> {
    if !is_dark() {
        return None;
    }
    unsafe {
        match msg {
            WM_UAHDRAWMENU => {
                let um = &*(lp.0 as *const UahMenu);
                let mut mbi = MENUBARINFO { cbSize: std::mem::size_of::<MENUBARINFO>() as u32, ..Default::default() };
                GetMenuBarInfo(hwnd, OBJID_MENU, 0, &mut mbi).ok()?;
                let mut rw = RECT::default();
                GetWindowRect(hwnd, &mut rw).ok()?;
                let mut rc = mbi.rcBar;
                let _ = OffsetRect(&mut rc, -rw.left, -rw.top);
                FillRect(um.hdc, &rc, brush(brushes().menu));
                Some(LRESULT(0))
            }
            WM_UAHDRAWMENUITEM => {
                let item = &mut *(lp.0 as *mut UahDrawMenuItem);
                let mut text = [0u16; 256];
                let mut mii = MENUITEMINFOW {
                    cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
                    fMask: MIIM_STRING,
                    dwTypeData: windows::core::PWSTR(text.as_mut_ptr()),
                    cch: (text.len() - 1) as u32,
                    ..Default::default()
                };
                let _ = GetMenuItemInfoW(item.um.hmenu, item.umi.position as u32, true, &mut mii);
                let len = text.iter().position(|&c| c == 0).unwrap_or(0);

                let s = item.dis.itemState;
                let hot = s.0 & (ODS_HOTLIGHT.0 | ODS_SELECTED.0) != 0;
                let disabled = s.0 & (ODS_GRAYED.0 | ODS_DISABLED.0 | ODS_INACTIVE.0) != 0;
                let mut flags = DT_CENTER | DT_SINGLELINE | DT_VCENTER;
                if s.0 & ODS_NOACCEL.0 != 0 {
                    flags |= DT_HIDEPREFIX;
                }
                FillRect(item.dis.hDC, &item.dis.rcItem, brush(if hot { brushes().menu_hot } else { brushes().menu }));
                let opts = DTTOPTS {
                    dwSize: std::mem::size_of::<DTTOPTS>() as u32,
                    dwFlags: DTT_TEXTCOLOR,
                    crText: colorref(if disabled { DISABLED_TEXT } else { DLG_TEXT }),
                    ..Default::default()
                };
                let theme = menu_theme(hwnd);
                let mut rc = item.dis.rcItem;
                let _ = DrawThemeTextEx(theme, item.dis.hDC, MENU_BARITEM.0, MBI_NORMAL.0, &text[..len], flags, &mut rc, Some(&opts));
                Some(LRESULT(0))
            }
            _ => None,
        }
    }
}

/// Covers the light line Windows draws under the menu bar.
pub fn paint_menubar_line(hwnd: HWND) {
    if !is_dark() {
        return;
    }
    unsafe {
        let mut rc = RECT::default();
        let mut rw = RECT::default();
        if GetClientRect(hwnd, &mut rc).is_err() || GetWindowRect(hwnd, &mut rw).is_err() {
            return;
        }
        let mut pts = [POINT { x: rc.left, y: rc.top }, POINT { x: rc.right, y: rc.bottom }];
        MapWindowPoints(Some(hwnd), None, &mut pts);
        let line = RECT { left: pts[0].x - rw.left, top: pts[0].y - rw.top - 1, right: pts[1].x - rw.left, bottom: pts[0].y - rw.top };
        let hdc = GetWindowDC(Some(hwnd));
        FillRect(hdc, &line, brush(brushes().menu));
        ReleaseDC(Some(hwnd), hdc);
    }
}

