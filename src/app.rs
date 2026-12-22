//! The main window: menus, commands, status bar, theme, files and searching.

use crate::clipboard::{self, Clip};
use crate::dialogs;
use crate::doc::Document;
use crate::encoding::TextEncoding;
use crate::filedlg;
use crate::ids::*;
use crate::search::{self, Pattern};
use crate::settings::{Settings, ThemeMode, WindowPos, DEFAULT_FONT_SIZE};
use crate::theme;
use crate::util::*;
use crate::view::{HexView, Pane, WM_VIEW_CHANGED};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use windows::core::{w, Result, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, SystemParametersInfoForDpi};
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetActiveWindow, SetFocus};
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS: PCWSTR = w!("Fe16MainWindow");
const WM_SEARCH_PROGRESS: u32 = WM_APP + 2;
const WM_SEARCH_DONE: u32 = WM_APP + 3;
/// Largest selection that can be copied to the clipboard.
const COPY_LIMIT: u64 = 256 << 20;

thread_local! {
    /// The modeless Find dialog, for IsDialogMessage in the message loop.
    static FIND_DLG: Cell<isize> = const { Cell::new(0) };
}

#[derive(Clone, Debug, Default)]
pub struct SearchSpec {
    pub text: String,
    pub hex: bool,
    pub match_case: bool,
}

struct RunningSearch {
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

pub struct App {
    hwnd: HWND,
    view: *mut HexView,
    settings: Settings,
    dark: bool,
    dpi: u32,
    status_font: HFONT,
    status_h: i32,
    status_msg: String,
    title: String,
    find_dlg: HWND,
    last_search: Option<SearchSpec>,
    search: Option<RunningSearch>,
    search_gen: usize,
    goto_hex: bool,
}

/// Runs the application and returns the process exit code.
pub fn run(file: Option<PathBuf>) -> i32 {
    let settings = Settings::load();
    theme::set_app_mode(settings.theme);
    let dark = theme::effective_dark(settings.theme);
    theme::set_dark(dark);

    unsafe {
        let Ok(hinst) = GetModuleHandleW(None) else { return 1 };
        if register_class(hinst.into()).is_err() || HexView::register_class().is_err() {
            return 1;
        }
        let app = Box::into_raw(Box::new(App {
            hwnd: HWND::default(),
            view: std::ptr::null_mut(),
            settings,
            dark,
            dpi: 96,
            status_font: HFONT::default(),
            status_h: 0,
            status_msg: String::new(),
            title: String::new(),
            find_dlg: HWND::default(),
            last_search: None,
            search: None,
            search_gen: 0,
            goto_hex: true,
        }));
        let menu = LoadMenuW(Some(hinst.into()), res_id(IDR_MENU)).ok();
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("Fe16 – Hex Editor"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            None,
            menu,
            Some(hinst.into()),
            Some(app as *const _),
        );
        let Ok(hwnd) = hwnd else {
            drop(Box::from_raw(app));
            return 1;
        };
        if (*app).view.is_null() {
            let _ = DestroyWindow(hwnd);
            drop(Box::from_raw(app));
            return 1;
        }

        (*app).show_initial();
        if let Some(f) = file {
            (*app).open_path(&f);
        }

        let accel = LoadAcceleratorsW(Some(hinst.into()), res_id(IDR_ACCEL)).ok();
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let find = FIND_DLG.get();
            if find != 0 && IsDialogMessageW(HWND(find as *mut _), &msg).as_bool() {
                continue;
            }
            if let Some(a) = accel {
                if TranslateAcceleratorW(hwnd, a, &msg) != 0 {
                    continue;
                }
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        drop(Box::from_raw(app));
        msg.wParam.0 as i32
    }
}

unsafe fn register_class(hinst: HINSTANCE) -> Result<()> {
    unsafe {
        let icon = LoadImageW(Some(hinst), res_id(IDI_APP), IMAGE_ICON, 0, 0, LR_DEFAULTSIZE).ok().map(|h| HICON(h.0));
        let small = LoadImageW(
            Some(hinst),
            res_id(IDI_APP),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            IMAGE_FLAGS(0),
        )
        .ok()
        .map(|h| HICON(h.0));
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(main_proc),
            hInstance: hinst,
            hIcon: icon.unwrap_or_default(),
            hIconSm: small.unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            lpszClassName: CLASS,
            ..Default::default()
        };
        if RegisterClassExW(&wc) == 0 {
            return Err(windows::core::Error::from_thread());
        }
        Ok(())
    }
}

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            let app = cs.lpCreateParams as *mut App;
            (*app).hwnd = hwnd;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, app as isize);
        }
        let app = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
        if app.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        (*app).handle(msg, wp, lp)
    }
}

impl App {
    fn view(&mut self) -> &mut HexView {
        assert!(!self.view.is_null(), "hex view used after the window was destroyed");
        unsafe { &mut *self.view }
    }

    fn handle(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if let Some(r) = theme::menubar_message(self.hwnd, msg, lp) {
            return r;
        }
        unsafe {
            match msg {
                WM_CREATE => {
                    if self.on_create().is_err() {
                        return LRESULT(-1);
                    }
                    LRESULT(0)
                }
                WM_SIZE => {
                    self.layout();
                    LRESULT(0)
                }
                WM_PAINT => {
                    self.paint_status();
                    LRESULT(0)
                }
                WM_ERASEBKGND => LRESULT(1),
                WM_SETFOCUS => {
                    if !self.view.is_null() {
                        let _ = SetFocus(Some(self.view().hwnd()));
                    }
                    LRESULT(0)
                }
                WM_COMMAND => {
                    self.on_command(loword(wp.0));
                    LRESULT(0)
                }
                WM_INITMENUPOPUP => {
                    self.update_menu();
                    LRESULT(0)
                }
                WM_VIEW_CHANGED => {
                    self.refresh_status();
                    LRESULT(0)
                }
                WM_SEARCH_PROGRESS => {
                    if wp.0 >> 8 == self.search_gen && self.search.is_some() {
                        self.set_status(&format!("Searching... {}%", wp.0 & 0xFF));
                    }
                    LRESULT(0)
                }
                WM_SEARCH_DONE => {
                    let outcome = *Box::from_raw(lp.0 as *mut search::Outcome);
                    if wp.0 == self.search_gen {
                        self.on_search_done(outcome);
                    }
                    LRESULT(0)
                }
                WM_DROPFILES => {
                    self.on_drop(HDROP(wp.0 as *mut _));
                    LRESULT(0)
                }
                WM_SETTINGCHANGE => {
                    if lp.0 != 0 {
                        let s = PCWSTR(lp.0 as *const u16).to_string().unwrap_or_default();
                        if s == "ImmersiveColorSet" {
                            theme::refresh_policy();
                            if self.settings.theme == ThemeMode::System {
                                self.update_theme();
                            }
                        }
                    }
                    DefWindowProcW(self.hwnd, msg, wp, lp)
                }
                WM_THEMECHANGED => {
                    theme::reset_menu_theme();
                    DefWindowProcW(self.hwnd, msg, wp, lp)
                }
                WM_DPICHANGED => {
                    self.dpi = hiword(wp.0) as u32;
                    let r = &*(lp.0 as *const RECT);
                    let _ = SetWindowPos(self.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                    self.create_status_font();
                    self.layout();
                    LRESULT(0)
                }
                WM_NCPAINT | WM_NCACTIVATE => {
                    let r = DefWindowProcW(self.hwnd, msg, wp, lp);
                    theme::paint_menubar_line(self.hwnd);
                    r
                }
                WM_CLOSE => {
                    if self.confirm_discard() {
                        self.save_window_pos();
                        self.settings.insert_mode = self.view().insert_mode();
                        self.settings.save();
                        let _ = DestroyWindow(self.hwnd);
                    }
                    LRESULT(0)
                }
                WM_DESTROY => {
                    self.cancel_search();
                    if !self.find_dlg.is_invalid() {
                        let _ = DestroyWindow(self.find_dlg);
                    }
                    self.view = std::ptr::null_mut();
                    if !self.status_font.is_invalid() {
                        let _ = DeleteObject(self.status_font.into());
                    }
                    PostQuitMessage(0);
                    LRESULT(0)
                }
                _ => DefWindowProcW(self.hwnd, msg, wp, lp),
            }
        }
    }

    fn on_create(&mut self) -> Result<()> {
        unsafe {
            self.dpi = GetDpiForWindow(self.hwnd).max(96);
            theme::apply_window(self.hwnd, self.dark);
            DragAcceptFiles(self.hwnd, true);
        }
        self.create_status_font();
        self.view = HexView::create(self.hwnd, &self.settings, self.dark)?;
        self.update_title();
        Ok(())
    }

    fn show_initial(&mut self) {
        unsafe {
            if let Some(wp) = self.settings.window {
                let pl = WINDOWPLACEMENT {
                    length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                    showCmd: if wp.maximized { SW_SHOWMAXIMIZED.0 as u32 } else { SW_SHOWNORMAL.0 as u32 },
                    rcNormalPosition: RECT { left: wp.x, top: wp.y, right: wp.x + wp.width, bottom: wp.y + wp.height },
                    ..Default::default()
                };
                let _ = SetWindowPlacement(self.hwnd, &pl);
            } else {
                let w = scale(980, self.dpi);
                let h = scale(680, self.dpi);
                let _ = SetWindowPos(self.hwnd, None, 0, 0, w, h, SWP_NOMOVE | SWP_NOZORDER);
                let _ = ShowWindow(self.hwnd, SW_SHOWDEFAULT);
            }
            let _ = UpdateWindow(self.hwnd);
            let _ = SetFocus(Some(self.view().hwnd()));
        }
    }

    fn save_window_pos(&mut self) {
        let mut pl = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
        if unsafe { GetWindowPlacement(self.hwnd, &mut pl) }.is_ok() {
            let r = pl.rcNormalPosition;
            self.settings.window = Some(WindowPos {
                x: r.left,
                y: r.top,
                width: r.right - r.left,
                height: r.bottom - r.top,
                maximized: pl.showCmd == SW_SHOWMAXIMIZED.0 as u32,
            });
        }
    }

    // ----- Layout and status bar --------------------------------------------------------

    fn create_status_font(&mut self) {
        unsafe {
            if !self.status_font.is_invalid() {
                let _ = DeleteObject(self.status_font.into());
            }
            let mut ncm = NONCLIENTMETRICSW { cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32, ..Default::default() };
            let _ = SystemParametersInfoForDpi(SPI_GETNONCLIENTMETRICS.0, ncm.cbSize, Some((&mut ncm as *mut NONCLIENTMETRICSW).cast()), 0, self.dpi);
            self.status_font = CreateFontIndirectW(&ncm.lfStatusFont);
            let hdc = GetDC(Some(self.hwnd));
            let old = SelectObject(hdc, self.status_font.into());
            let mut tm = TEXTMETRICW::default();
            let _ = GetTextMetricsW(hdc, &mut tm);
            SelectObject(hdc, old);
            ReleaseDC(Some(self.hwnd), hdc);
            self.status_h = tm.tmHeight + scale(10, self.dpi);
        }
    }

    fn status_height(&self) -> i32 {
        if self.settings.show_status { self.status_h } else { 0 }
    }

    fn layout(&mut self) {
        if self.view.is_null() {
            return;
        }
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
            let h = (rc.bottom - self.status_height()).max(0);
            let _ = MoveWindow(self.view().hwnd(), 0, 0, rc.right, h, true);
            self.invalidate_status();
        }
    }

    fn status_rect(&self) -> RECT {
        let mut rc = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut rc);
        }
        rc.top = rc.bottom - self.status_height();
        rc
    }

    fn invalidate_status(&self) {
        let rc = self.status_rect();
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), Some(&rc), false);
        }
    }

    fn set_status(&mut self, msg: &str) {
        self.status_msg = msg.to_string();
        self.invalidate_status();
    }

    fn status_texts(&mut self) -> (String, String) {
        let msg = if self.status_msg.is_empty() { String::new() } else { format!("{}    ", self.status_msg) };
        let v = self.view();
        let caret = v.caret();
        let (s, e) = v.selection();
        let len = v.doc.len();
        let mut left = format!("Offset: 0x{caret:X} ({})", thousands(caret));
        if let Some(b) = v.doc.byte_at(caret) {
            left += &format!("    Value: 0x{b:02X} ({b})");
        }
        if e > s {
            left += &format!("    Selection: {} bytes (0x{s:X}\u{2013}0x{:X})", thousands(e - s), e - 1);
        }
        left += &format!("    Size: {} bytes", thousands(len));
        let right = format!("{msg}{}    {}", v.codec().enc.short_name(), if v.insert_mode() { "INS" } else { "OVR" });
        (left, right)
    }

    fn paint_status(&mut self) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(self.hwnd, &mut ps);
            if self.settings.show_status && !self.view.is_null() {
                let rc = self.status_rect();
                let pal = theme::palette(self.dark);
                let bg = CreateSolidBrush(theme::colorref(pal.status_bg));
                let line = CreateSolidBrush(theme::colorref(pal.status_border));
                FillRect(hdc, &rc, bg);
                FillRect(hdc, &RECT { bottom: rc.top + 1, ..rc }, line);
                let _ = DeleteObject(bg.into());
                let _ = DeleteObject(line.into());

                let old = SelectObject(hdc, self.status_font.into());
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, theme::colorref(pal.status_text));
                let pad = scale(10, self.dpi);
                let (left, right) = self.status_texts();
                let mut r = RECT { left: rc.left + pad, right: rc.right - pad, top: rc.top + 1, bottom: rc.bottom };
                let mut rt: Vec<u16> = right.encode_utf16().collect();
                let mut measure = r;
                DrawTextW(hdc, &mut rt, &mut measure, DT_SINGLELINE | DT_CALCRECT);
                DrawTextW(hdc, &mut rt, &mut r, DT_SINGLELINE | DT_VCENTER | DT_RIGHT);
                r.right -= (measure.right - measure.left) + pad * 2;
                let mut lt: Vec<u16> = left.encode_utf16().collect();
                DrawTextW(hdc, &mut lt, &mut r, DT_SINGLELINE | DT_VCENTER | DT_LEFT | DT_END_ELLIPSIS);
                SelectObject(hdc, old);
            }
            let _ = EndPaint(self.hwnd, &ps);
        }
    }

    fn refresh_status(&mut self) {
        self.invalidate_status();
        self.update_title();
    }

    fn update_title(&mut self) {
        let v = self.view();
        let dirty = if v.doc.is_dirty() { "*" } else { "" };
        let title = format!("{}{} - Fe16", v.doc.display_name(), dirty);
        if title != self.title {
            unsafe {
                let _ = SetWindowTextW(self.hwnd, &HSTRING::from(title.as_str()));
            }
            self.title = title;
        }
    }

    // ----- Theme and settings ----------------------------------------------------------

    fn update_theme(&mut self) {
        let dark = theme::effective_dark(self.settings.theme);
        self.dark = dark;
        theme::set_dark(dark);
        theme::reset_menu_theme();
        theme::apply_window(self.hwnd, dark);
        self.view().set_dark(dark);
        if !self.find_dlg.is_invalid() {
            theme::apply_dialog(self.find_dlg, dark);
        }
        unsafe {
            let _ = DrawMenuBar(self.hwnd);
            let _ = SetWindowPos(self.hwnd, None, 0, 0, 0, 0, SWP_FRAMECHANGED | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = RedrawWindow(Some(self.hwnd), None, None, RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN);
        }
    }

    fn apply_settings(&mut self) {
        self.settings.sanitize();
        let s = self.settings.clone();
        self.view().apply_settings(&s);
        self.layout();
        self.refresh_status();
    }

    fn set_theme(&mut self, mode: ThemeMode) {
        self.settings.theme = mode;
        theme::set_app_mode(mode);
        self.update_theme();
    }

    fn zoom(&mut self, delta: f32) {
        let size = if delta == 0.0 { DEFAULT_FONT_SIZE } else { (self.settings.font_size + delta).clamp(6.0, 72.0) };
        if size != self.settings.font_size {
            self.settings.font_size = size;
            self.apply_settings();
            self.set_status(&format!("Font size {size} pt"));
        }
    }

    // ----- Menu ----------------------------------------------------------------------------

    fn update_menu(&mut self) {
        let menu = unsafe { GetMenu(self.hwnd) };
        if menu.is_invalid() || self.view.is_null() {
            return;
        }
        let v = self.view();
        let has_sel = v.has_selection();
        let can_undo = v.doc.can_undo();
        let can_redo = v.doc.can_redo();
        let can_delete = has_sel || v.caret() < v.doc.len();
        let insert = v.insert_mode();
        let s = self.settings.clone();
        let enable = |id: u16, on: bool| unsafe {
            let _ = EnableMenuItem(menu, id as u32, MF_BYCOMMAND | if on { MF_ENABLED } else { MF_GRAYED });
        };
        let check = |id: u16, on: bool| unsafe {
            CheckMenuItem(menu, id as u32, (MF_BYCOMMAND | if on { MF_CHECKED } else { MF_UNCHECKED }).0);
        };
        let radio = |first: u16, last: u16, chosen: u16| unsafe {
            let _ = CheckMenuRadioItem(menu, first as u32, last as u32, chosen as u32, MF_BYCOMMAND.0);
        };
        enable(ID_EDIT_UNDO, can_undo);
        enable(ID_EDIT_REDO, can_redo);
        enable(ID_EDIT_CUT, has_sel);
        enable(ID_EDIT_COPY, has_sel);
        enable(ID_EDIT_DELETE, can_delete);
        enable(ID_EDIT_PASTE, clipboard::has_data());
        check(ID_EDIT_INSERTMODE, insert);
        let bpr = match s.bytes_per_row {
            8 => ID_VIEW_BPR_8,
            16 => ID_VIEW_BPR_16,
            32 => ID_VIEW_BPR_32,
            _ => ID_VIEW_BPR_AUTO,
        };
        radio(ID_VIEW_BPR_AUTO, ID_VIEW_BPR_32, bpr);
        let group = match s.group_size {
            2 => ID_VIEW_GROUP_2,
            4 => ID_VIEW_GROUP_4,
            8 => ID_VIEW_GROUP_8,
            _ => ID_VIEW_GROUP_1,
        };
        radio(ID_VIEW_GROUP_1, ID_VIEW_GROUP_8, group);
        radio(ID_VIEW_ENC_FIRST, ID_VIEW_ENC_LAST, ID_VIEW_ENC_FIRST + s.encoding.index() as u16);
        check(ID_VIEW_TEXTPANE, s.show_text);
        check(ID_VIEW_STATUSBAR, s.show_status);
        check(ID_VIEW_HEXOFFSET, s.hex_offsets);
        check(ID_VIEW_UPPERCASE, s.uppercase);
        let theme_id = match s.theme {
            ThemeMode::System => ID_VIEW_THEME_SYSTEM,
            ThemeMode::Light => ID_VIEW_THEME_LIGHT,
            ThemeMode::Dark => ID_VIEW_THEME_DARK,
        };
        radio(ID_VIEW_THEME_SYSTEM, ID_VIEW_THEME_DARK, theme_id);
        self.rebuild_recent_menu(menu);
    }

    fn rebuild_recent_menu(&self, menu: HMENU) {
        unsafe {
            let file = GetSubMenu(menu, 0);
            let recent = GetSubMenu(file, 5);
            if recent.is_invalid() {
                return;
            }
            while GetMenuItemCount(Some(recent)) > 0 {
                let _ = DeleteMenu(recent, 0, MF_BYPOSITION);
            }
            if self.settings.recent.is_empty() {
                let _ = AppendMenuW(recent, MF_STRING | MF_GRAYED, ID_FILE_RECENT_NONE as usize, w!("(empty)"));
                return;
            }
            for (i, p) in self.settings.recent.iter().enumerate() {
                let label = format!("&{} {}", (i + 1) % 10, p.replace('&', "&&"));
                let _ = AppendMenuW(recent, MF_STRING, (ID_RECENT_FIRST as usize) + i, &HSTRING::from(label.as_str()));
            }
            let _ = AppendMenuW(recent, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(recent, MF_STRING, ID_FILE_RECENT_CLEAR as usize, w!("&Clear Recent Files"));
        }
    }

    // ----- Commands ------------------------------------------------------------------------

    fn on_command(&mut self, id: u16) {
        if self.view.is_null() {
            return;
        }
        match id {
            ID_FILE_NEW => {
                if self.confirm_discard() {
                    self.cancel_search();
                    self.view().set_document(Document::new_empty());
                    self.set_status("");
                }
            }
            ID_FILE_OPEN => {
                if self.confirm_discard() {
                    if let Some(p) = filedlg::open_file(self.hwnd) {
                        self.open_path(&p);
                    }
                }
            }
            ID_FILE_SAVE => {
                self.save();
            }
            ID_FILE_SAVEAS => {
                self.save_as();
            }
            ID_FILE_EXIT => unsafe {
                let _ = PostMessageW(Some(self.hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            },
            ID_FILE_RECENT_CLEAR => self.settings.recent.clear(),
            x if (ID_RECENT_FIRST..ID_RECENT_FIRST + 10).contains(&x) => {
                if let Some(p) = self.settings.recent.get((x - ID_RECENT_FIRST) as usize).cloned() {
                    if self.confirm_discard() {
                        self.open_path(Path::new(&p));
                    }
                }
            }
            ID_EDIT_UNDO => self.view().undo(),
            ID_EDIT_REDO => self.view().redo(),
            ID_EDIT_CUT => {
                if self.copy() {
                    self.view().cut();
                }
            }
            ID_EDIT_COPY => {
                self.copy();
            }
            ID_EDIT_PASTE => self.paste(),
            ID_EDIT_DELETE => self.view().delete(),
            ID_EDIT_SELECTALL => self.view().select_all(),
            ID_EDIT_FIND => self.show_find(),
            ID_EDIT_FINDNEXT | ID_EDIT_FINDPREV => match self.last_search.clone() {
                Some(spec) if !spec.text.is_empty() => self.start_search(spec, id == ID_EDIT_FINDNEXT),
                _ => self.show_find(),
            },
            ID_EDIT_GOTO => {
                let (len, caret) = (self.view().doc.len(), self.view().caret());
                let mut hex = self.goto_hex;
                if let Some(pos) = dialogs::goto::show(self.hwnd, len, caret, &mut hex) {
                    self.view().goto(pos);
                }
                self.goto_hex = hex;
            }
            ID_EDIT_INSERTMODE => self.view().toggle_insert_mode(),
            ID_SEARCH_CANCEL => {
                if self.search.is_some() {
                    self.cancel_search();
                    self.set_status("Search cancelled");
                }
            }
            ID_VIEW_BPR_AUTO | ID_VIEW_BPR_8 | ID_VIEW_BPR_16 | ID_VIEW_BPR_32 => {
                self.settings.bytes_per_row = [0, 8, 16, 32][(id - ID_VIEW_BPR_AUTO) as usize];
                self.apply_settings();
            }
            ID_VIEW_GROUP_1 | ID_VIEW_GROUP_2 | ID_VIEW_GROUP_4 | ID_VIEW_GROUP_8 => {
                self.settings.group_size = 1 << (id - ID_VIEW_GROUP_1);
                self.apply_settings();
            }
            x if (ID_VIEW_ENC_FIRST..=ID_VIEW_ENC_LAST).contains(&x) => {
                self.settings.encoding = TextEncoding::from_index((x - ID_VIEW_ENC_FIRST) as usize);
                self.apply_settings();
            }
            ID_VIEW_TEXTPANE => {
                self.settings.show_text = !self.settings.show_text;
                self.apply_settings();
            }
            ID_VIEW_STATUSBAR => {
                self.settings.show_status = !self.settings.show_status;
                self.apply_settings();
            }
            ID_VIEW_HEXOFFSET => {
                self.settings.hex_offsets = !self.settings.hex_offsets;
                self.apply_settings();
            }
            ID_VIEW_UPPERCASE => {
                self.settings.uppercase = !self.settings.uppercase;
                self.apply_settings();
            }
            ID_VIEW_ZOOMIN => self.zoom(1.0),
            ID_VIEW_ZOOMOUT => self.zoom(-1.0),
            ID_VIEW_ZOOMRESET => self.zoom(0.0),
            ID_VIEW_THEME_SYSTEM => self.set_theme(ThemeMode::System),
            ID_VIEW_THEME_LIGHT => self.set_theme(ThemeMode::Light),
            ID_VIEW_THEME_DARK => self.set_theme(ThemeMode::Dark),
            ID_VIEW_OPTIONS => {
                let fonts = self.view().monospace_families();
                let current = self.view().font_family().to_string();
                if let Some(s) = dialogs::options::show(self.hwnd, &self.settings, fonts, &current) {
                    let theme_changed = s.theme != self.settings.theme;
                    self.settings = s;
                    self.apply_settings();
                    if theme_changed {
                        self.set_theme(self.settings.theme);
                    }
                    self.settings.save();
                }
            }
            ID_HELP_ABOUT => {
                msg_box(
                    self.hwnd,
                    &format!(
                        "Fe16 {} – Hex Editor\n\nA small, fast hex editor for Windows.\nWritten in Rust with Win32 and Direct2D.",
                        env!("CARGO_PKG_VERSION")
                    ),
                    MB_OK | MB_ICONINFORMATION,
                );
            }
            _ => {}
        }
    }

    // ----- Files ----------------------------------------------------------------------------

    fn open_path(&mut self, path: &Path) {
        self.cancel_search();
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let shown = path.display().to_string();
        unsafe {
            SetCursor(LoadCursorW(None, IDC_WAIT).ok());
        }
        match Document::open(&path) {
            Ok(doc) => {
                self.view().set_document(doc);
                self.settings.add_recent(&shown);
                self.set_status("");
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    self.settings.remove_recent(&shown);
                }
                error_box(self.hwnd, &format!("Couldn't open {shown}.\n\n{}", describe_io_error(&e)));
            }
        }
        self.refresh_status();
    }

    /// Saves to the current file (or asks for a name). Returns true on success.
    fn save(&mut self) -> bool {
        match self.view().doc.path().map(Path::to_path_buf) {
            Some(p) => self.save_to(&p),
            None => self.save_as(),
        }
    }

    fn save_as(&mut self) -> bool {
        let current = self.view().doc.path().map(Path::to_path_buf);
        match filedlg::save_file(self.hwnd, current.as_deref()) {
            Some(p) => self.save_to(&p),
            None => false,
        }
    }

    fn save_to(&mut self, path: &Path) -> bool {
        // A running search holds the file mapping open, which would block replacing the file.
        self.cancel_search();
        unsafe {
            SetCursor(LoadCursorW(None, IDC_WAIT).ok());
        }
        let result = self.view().doc.save_as(path);
        self.view().refresh();
        match result {
            Ok(()) => {
                self.settings.add_recent(&path.display().to_string());
                self.set_status("Saved");
                true
            }
            Err(e) => {
                error_box(self.hwnd, &format!("Couldn't save {}.\n\n{}", path.display(), describe_io_error(&e)));
                false
            }
        }
    }

    /// Asks whether to save unsaved changes. Returns false if the user cancelled.
    fn confirm_discard(&mut self) -> bool {
        if self.view.is_null() || !self.view().doc.is_dirty() {
            return true;
        }
        let name = self.view().doc.display_name();
        let r = msg_box(self.hwnd, &format!("Do you want to save changes to {name}?"), MB_YESNOCANCEL | MB_ICONWARNING);
        if r == IDYES {
            self.save()
        } else {
            r == IDNO
        }
    }

    fn on_drop(&mut self, drop: HDROP) {
        let path = unsafe {
            let n = DragQueryFileW(drop, 0, None);
            let mut buf = vec![0u16; n as usize + 1];
            DragQueryFileW(drop, 0, Some(&mut buf));
            DragFinish(drop);
            String::from_utf16_lossy(&buf[..n as usize])
        };
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
        if !path.is_empty() && self.confirm_discard() {
            self.open_path(Path::new(&path));
        }
    }

    // ----- Clipboard --------------------------------------------------------------------------

    fn copy(&mut self) -> bool {
        match self.view().copy_data(COPY_LIMIT) {
            Ok(Some((bytes, text))) => {
                if clipboard::set(self.hwnd, &bytes, &text) {
                    true
                } else {
                    error_box(self.hwnd, "Couldn't copy to the clipboard.");
                    false
                }
            }
            Ok(None) => false,
            Err(n) => {
                error_box(
                    self.hwnd,
                    &format!("The selection ({} bytes) is too large to copy. The limit is {} MB.", thousands(n), COPY_LIMIT >> 20),
                );
                false
            }
        }
    }

    fn paste(&mut self) {
        match clipboard::get(self.hwnd) {
            Some(Clip::Bytes(b)) => self.view().paste_bytes(&b),
            Some(Clip::Text(t)) => {
                if !self.view().paste_text(&t) {
                    let enc = self.view().codec().enc.name();
                    error_box(self.hwnd, &format!("The clipboard text has characters that {enc} can't represent."));
                }
            }
            None => unsafe {
                let _ = MessageBeep(MB_OK);
            },
        }
    }

    // ----- Search ------------------------------------------------------------------------------

    pub fn encoding_name(&self) -> &'static str {
        self.settings.encoding.name()
    }

    fn show_find(&mut self) {
        let mut spec = self.last_search.clone().unwrap_or_default();
        // Search for the current selection if it is short.
        let v = self.view();
        let (s, e) = v.selection();
        if e > s && e - s <= 64 {
            let bytes = v.doc.read_vec(s, e - s);
            match v.pane() {
                Pane::Hex => {
                    spec.text = hex_string(&bytes, true);
                    spec.hex = true;
                }
                Pane::Text => {
                    spec.text = v.codec().decode_to_string(&bytes);
                    spec.hex = false;
                }
            }
        }
        if self.find_dlg.is_invalid() {
            let me = self as *mut App;
            if let Some(h) = dialogs::find::create(self.hwnd, me, &spec) {
                self.find_dlg = h;
                FIND_DLG.set(h.0 as isize);
            }
        } else {
            dialogs::find::fill(self.find_dlg, &spec);
            unsafe {
                let _ = SetActiveWindow(self.find_dlg);
            }
        }
    }

    pub fn find_from_dialog(&mut self, spec: SearchSpec, forward: bool) {
        self.start_search(spec, forward);
    }

    pub fn find_dialog_closed(&mut self, spec: SearchSpec) {
        if !spec.text.is_empty() {
            self.last_search = Some(spec);
        }
        self.find_dlg = HWND::default();
        FIND_DLG.set(0);
        if !self.view.is_null() {
            unsafe {
                let _ = SetFocus(Some(self.view().hwnd()));
            }
        }
    }

    fn pattern(&mut self, spec: &SearchSpec) -> std::result::Result<Pattern, String> {
        if spec.hex {
            search::parse_hex(&spec.text)
        } else {
            search::text_pattern(self.view().codec(), &spec.text, spec.match_case)
        }
    }

    fn start_search(&mut self, spec: SearchSpec, forward: bool) {
        let owner = if self.find_dlg.is_invalid() { self.hwnd } else { self.find_dlg };
        let pat = match self.pattern(&spec) {
            Ok(p) => p,
            Err(e) => {
                error_box(owner, &e);
                return;
            }
        };
        self.cancel_search();
        self.last_search = Some(spec);

        let v = self.view();
        let (s, e) = v.selection();
        let start = match (forward, e > s) {
            (true, true) => s + 1,
            (false, true) => s,
            _ => v.caret(),
        };
        let snap = v.doc.snapshot();

        self.search_gen = (self.search_gen + 1) & (usize::MAX >> 8);
        let generation = self.search_gen;
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let hwnd = self.hwnd.0 as isize;
        let thread = std::thread::spawn(move || {
            let post = |msg: u32, wp: usize, lp: isize| unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), msg, WPARAM(wp), LPARAM(lp)) };
            let mut last = u32::MAX;
            let outcome = search::run(&snap, &pat, start, forward, &stop, |p| {
                if p != last {
                    last = p;
                    let _ = post(WM_SEARCH_PROGRESS, (generation << 8) | p.min(100) as usize, 0);
                }
            });
            drop(snap); // release the file before the UI hears about it
            let b = Box::into_raw(Box::new(outcome));
            if post(WM_SEARCH_DONE, generation, b as isize).is_err() {
                drop(unsafe { Box::from_raw(b) });
            }
        });
        self.search = Some(RunningSearch { cancel, thread });
        self.set_status("Searching...");
    }

    fn cancel_search(&mut self) {
        if let Some(s) = self.search.take() {
            s.cancel.store(true, Ordering::Relaxed);
            let _ = s.thread.join();
            // Ignore messages the cancelled search already posted.
            self.search_gen = (self.search_gen + 1) & (usize::MAX >> 8);
        }
    }

    fn on_search_done(&mut self, outcome: search::Outcome) {
        if let Some(s) = self.search.take() {
            let _ = s.thread.join();
        }
        if outcome.cancelled {
            self.set_status("Search cancelled");
            return;
        }
        match outcome.found {
            Some((pos, len)) if pos + len <= self.view().doc.len() => {
                self.view().select(pos, pos + len);
                let wrapped = if outcome.wrapped { " (wrapped around)" } else { "" };
                self.set_status(&format!("Found at 0x{pos:X}{wrapped}"));
            }
            _ => {
                self.set_status("Not found");
                unsafe {
                    let _ = MessageBeep(MB_ICONASTERISK);
                }
            }
        }
    }
}

fn describe_io_error(e: &std::io::Error) -> String {
    match e.raw_os_error() {
        Some(5) => "Access is denied. You may need administrator rights, or the file is read-only.".into(),
        Some(32) => "The file is in use by another program.".into(),
        Some(112) => "There isn't enough space on the disk.".into(),
        _ => e.to_string(),
    }
}
