//! The hex view control: a child window drawn with Direct2D that shows and edits a Document.

use super::layout::{offset_digits, Layout};
use super::render::{color, rect, Gfx};
use crate::doc::{Document, GroupMode};
use crate::encoding::Codec;
use crate::ids::*;
use crate::settings::Settings;
use crate::theme::{self, Palette};
use crate::util::{hex_string, hiword, loword, lparam_xy, parse_hex_bytes, wide};
use std::fmt::Write as _;
use windows::core::{w, Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::D2D1_DRAW_TEXT_OPTIONS_NONE;
use windows::Win32::Graphics::DirectWrite::DWRITE_MEASURING_MODE_NATURAL;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::UI::Controls::SetScrollInfo;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Posted to the parent whenever caret, selection, contents or mode change.
pub const WM_VIEW_CHANGED: u32 = WM_APP + 1;

const CLASS: PCWSTR = w!("Fe16HexView");
const TIMER_CARET: usize = 1;
const TIMER_SCROLL: usize = 2;
/// Above this many rows the scroll bar position is scaled to fit in 32 bits.
const SCROLL_LIMIT: u64 = 1 << 30;
const WM_DPICHANGED_AFTERPARENT: u32 = 0x02E3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Pane {
    Hex,
    Text,
}

pub struct HexView {
    hwnd: HWND,
    parent: HWND,
    pub doc: Document,
    gfx: Gfx,
    opts: Settings,
    font_family: String,
    codec: Codec,
    palette: Palette,
    dpi: u32,
    client_w: i32,
    client_h: i32,
    layout: Layout,

    top_row: u64,
    x_scroll: usize,
    caret: u64,
    anchor: u64,
    nibble: u8,
    pane: Pane,
    insert_mode: bool,
    caret_on: bool,
    focused: bool,
    dragging: bool,
    drag_origin: u64,
    mouse: (i32, i32),
    wheel_accum: i32,
    pending_high: Option<u16>,

    // Scratch buffers reused for every paint.
    data: Vec<u8>,
    mods: Vec<bool>,
    text: Vec<u16>,
    line: Vec<u16>,
    line_mod: Vec<u16>,
    scratch: String,
}

impl HexView {
    pub fn register_class() -> Result<()> {
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(view_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_IBEAM)?,
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err(windows::core::Error::from_thread());
            }
            Ok(())
        }
    }

    /// Creates the control. The returned pointer stays valid until the window is destroyed.
    pub fn create(parent: HWND, settings: &Settings, dark: bool) -> Result<*mut HexView> {
        let gfx = Gfx::new()?;
        let view = Box::new(HexView {
            hwnd: HWND::default(),
            parent,
            doc: Document::new_empty(),
            gfx,
            opts: settings.clone(),
            font_family: String::new(),
            codec: Codec::new(settings.encoding),
            palette: theme::palette(dark),
            dpi: 96,
            client_w: 0,
            client_h: 0,
            layout: Layout::new(16, 1, 8, true),
            top_row: 0,
            x_scroll: 0,
            caret: 0,
            anchor: 0,
            nibble: 0,
            pane: Pane::Hex,
            insert_mode: settings.insert_mode,
            caret_on: true,
            focused: false,
            dragging: false,
            drag_origin: 0,
            mouse: (0, 0),
            wheel_accum: 0,
            pending_high: None,
            data: Vec::new(),
            mods: Vec::new(),
            text: Vec::new(),
            line: Vec::new(),
            line_mod: Vec::new(),
            scratch: String::new(),
        });
        let ptr = Box::into_raw(view);
        unsafe {
            let hinst = GetModuleHandleW(None)?;
            let created = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                CLASS,
                w!(""),
                WS_CHILD | WS_VISIBLE | WS_VSCROLL | WS_HSCROLL | WS_TABSTOP,
                0,
                0,
                0,
                0,
                Some(parent),
                None,
                Some(hinst.into()),
                Some(ptr as *const _),
            );
            if let Err(e) = created {
                drop(Box::from_raw(ptr));
                return Err(e);
            }
            let v = &mut *ptr;
            v.dpi = GetDpiForWindow(v.hwnd).max(96);
            v.set_dark(dark);
            v.apply_settings(settings);
        }
        Ok(ptr)
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    // ----- State for the app -------------------------------------------------

    pub fn caret(&self) -> u64 {
        self.caret
    }

    /// Selected range as [start, end).
    pub fn selection(&self) -> (u64, u64) {
        (self.anchor.min(self.caret), self.anchor.max(self.caret))
    }

    pub fn has_selection(&self) -> bool {
        self.anchor != self.caret
    }

    pub fn pane(&self) -> Pane {
        self.pane
    }

    pub fn insert_mode(&self) -> bool {
        self.insert_mode
    }

    pub fn codec(&self) -> &Codec {
        &self.codec
    }

    pub fn font_family(&self) -> &str {
        &self.font_family
    }

    pub fn monospace_families(&self) -> Vec<String> {
        self.gfx.monospace_families()
    }

    pub fn set_document(&mut self, doc: Document) {
        self.doc = doc;
        self.caret = 0;
        self.anchor = 0;
        self.nibble = 0;
        self.top_row = 0;
        self.x_scroll = 0;
        self.relayout();
        self.changed();
    }

    /// Call after saving: contents are unchanged but "modified" marks are gone.
    pub fn refresh(&mut self) {
        self.caret = self.caret.min(self.doc.len());
        self.anchor = self.anchor.min(self.doc.len());
        self.relayout();
        self.changed();
    }

    pub fn set_dark(&mut self, dark: bool) {
        self.palette = theme::palette(dark);
        self.gfx.reset_brushes();
        theme::apply_control(self.hwnd, dark, w!("DarkMode_Explorer"));
        self.invalidate();
    }

    pub fn apply_settings(&mut self, s: &Settings) {
        self.opts = s.clone();
        self.codec = Codec::new(s.encoding);
        if !s.show_text {
            self.pane = Pane::Hex;
        }
        self.update_font();
        self.relayout();
        self.changed();
    }

    fn update_font(&mut self) {
        let mut family = self.opts.font_name.clone();
        if family.is_empty() || !self.gfx.font_exists(&family) {
            family = ["Cascadia Mono", "Consolas", "Courier New"]
                .into_iter()
                .find(|f| self.gfx.font_exists(f))
                .unwrap_or("Consolas")
                .to_string();
        }
        let px = self.opts.font_size * self.dpi as f32 / 72.0;
        if self.gfx.set_font(&family, px).is_ok() {
            self.font_family = family;
        }
    }

    // ----- Commands ------------------------------------------------------------

    pub fn toggle_insert_mode(&mut self) {
        self.insert_mode = !self.insert_mode;
        self.nibble = 0;
        self.changed();
    }

    pub fn select_all(&mut self) {
        self.anchor = 0;
        self.caret = self.doc.len();
        self.nibble = 0;
        self.changed();
    }

    /// Selects [start, end) and scrolls it into view.
    pub fn select(&mut self, start: u64, end: u64) {
        let len = self.doc.len();
        self.anchor = start.min(len);
        self.caret = end.min(len);
        self.nibble = 0;
        self.doc.break_coalescing();
        self.scroll_into_view(self.anchor, true);
        self.scroll_into_view(self.caret.saturating_sub(1).max(self.anchor), false);
        self.changed();
    }

    pub fn goto(&mut self, pos: u64) {
        self.select(pos, pos);
    }

    pub fn undo(&mut self) {
        if let Some(p) = self.doc.undo() {
            self.after_edit(p);
        }
    }

    pub fn redo(&mut self) {
        if let Some(p) = self.doc.redo() {
            self.after_edit(p);
        }
    }

    pub fn delete(&mut self) {
        if self.has_selection() {
            self.delete_selection(GroupMode::New);
        } else if self.caret < self.doc.len() {
            self.doc.edit(self.caret, 1, &[], GroupMode::New);
            self.after_edit(self.caret);
        }
    }

    /// The selection as raw bytes plus the text to put on the clipboard:
    /// hex digits from the hex pane, decoded text from the text pane.
    pub fn copy_data(&self, limit: u64) -> std::result::Result<Option<(Vec<u8>, String)>, u64> {
        let (s, e) = self.selection();
        if s == e {
            return Ok(None);
        }
        if e - s > limit {
            return Err(e - s);
        }
        let bytes = self.doc.read_vec(s, e - s);
        let text = match self.pane {
            Pane::Hex => hex_string(&bytes, self.opts.uppercase),
            Pane::Text => self.codec.decode_to_string(&bytes),
        };
        Ok(Some((bytes, text)))
    }

    pub fn cut(&mut self) {
        if self.has_selection() {
            self.delete_selection(GroupMode::New);
        }
    }

    /// Pastes bytes: replaces the selection, or inserts/overwrites at the caret.
    pub fn paste_bytes(&mut self, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        let n = data.len() as u64;
        let pos = if self.has_selection() {
            let (s, e) = self.selection();
            self.doc.edit(s, e - s, data, GroupMode::New);
            s
        } else if self.insert_mode {
            self.doc.edit(self.caret, 0, data, GroupMode::New);
            self.caret
        } else {
            let over = n.min(self.doc.len() - self.caret);
            self.doc.edit(self.caret, over, data, GroupMode::New);
            self.caret
        };
        self.after_edit(pos + n);
    }

    /// Pastes clipboard text: hex digits in the hex pane, encoded text otherwise.
    /// Returns false if the text can't be represented in the current encoding.
    pub fn paste_text(&mut self, s: &str) -> bool {
        let bytes = match self.pane {
            Pane::Hex => parse_hex_bytes(s).or_else(|| self.codec.encode(s)),
            Pane::Text => self.codec.encode(s),
        };
        match bytes {
            Some(b) => {
                self.paste_bytes(&b);
                true
            }
            None => false,
        }
    }

    // ----- Editing internals ------------------------------------------------------

    fn delete_selection(&mut self, mode: GroupMode) {
        let (s, e) = self.selection();
        self.doc.edit(s, e - s, &[], mode);
        self.after_edit(s);
    }

    fn after_edit(&mut self, caret: u64) {
        self.caret = caret.min(self.doc.len());
        self.anchor = self.caret;
        self.nibble = 0;
        self.relayout();
        self.scroll_into_view(self.caret, false);
        self.changed();
    }

    /// Prepares for typing: replaces or collapses the selection.
    fn begin_typing(&mut self) {
        if self.has_selection() {
            let (s, _) = self.selection();
            if self.insert_mode {
                self.doc.break_coalescing();
                self.delete_selection(GroupMode::Typing);
            } else {
                self.caret = s;
                self.anchor = s;
                self.nibble = 0;
            }
        }
    }

    fn type_hex_digit(&mut self, d: u8) {
        self.begin_typing();
        let pos = self.caret;
        let len = self.doc.len();
        if self.nibble == 0 {
            if self.insert_mode || pos >= len {
                self.doc.edit(pos, 0, &[d << 4], GroupMode::Typing);
            } else {
                let b = self.doc.byte_at(pos).unwrap_or(0);
                self.doc.edit(pos, 1, &[(d << 4) | (b & 0x0F)], GroupMode::Typing);
            }
            self.nibble = 1;
            self.caret = pos;
        } else {
            let b = self.doc.byte_at(pos).unwrap_or(0);
            self.doc.edit(pos, 1, &[(b & 0xF0) | d], GroupMode::Typing);
            self.nibble = 0;
            self.caret = pos + 1;
        }
        self.anchor = self.caret;
        let nib = self.nibble;
        self.relayout();
        self.scroll_into_view(self.caret, false);
        self.nibble = nib;
        self.changed();
    }

    fn type_text(&mut self, s: &str) {
        let Some(bytes) = self.codec.encode(s) else {
            unsafe {
                let _ = MessageBeep(MB_OK);
            }
            return;
        };
        self.begin_typing();
        let pos = self.caret;
        let n = bytes.len() as u64;
        let del = if self.insert_mode { 0 } else { n.min(self.doc.len() - pos) };
        self.doc.edit(pos, del, &bytes, GroupMode::Typing);
        self.after_edit(pos + n);
    }

    // ----- Geometry ----------------------------------------------------------------

    fn bpr(&self) -> u64 {
        self.layout.bpr as u64
    }

    fn margin(&self) -> f32 {
        (self.gfx.char_w * 0.75).round()
    }

    fn header_h(&self) -> f32 {
        (self.gfx.line_h + 6.0 * self.dpi as f32 / 96.0).round()
    }

    fn total_rows(&self) -> u64 {
        self.doc.len() / self.bpr() + 1
    }

    fn visible_rows(&self) -> u64 {
        (((self.client_h as f32 - self.header_h()) / self.gfx.line_h).floor() as i64).max(1) as u64
    }

    fn visible_cols(&self) -> usize {
        (((self.client_w as f32 - self.margin()) / self.gfx.char_w).floor() as i64).max(1) as usize
    }

    fn max_top(&self) -> u64 {
        self.total_rows().saturating_sub(self.visible_rows())
    }

    fn relayout(&mut self) {
        let digits = offset_digits(self.doc.len(), self.opts.hex_offsets);
        let group = self.opts.group_size as usize;
        self.layout = if self.opts.bytes_per_row == 0 {
            Layout::auto(self.visible_cols(), group, digits, self.opts.show_text)
        } else {
            Layout::new(self.opts.bytes_per_row as usize, group, digits, self.opts.show_text)
        };
        self.top_row = self.top_row.min(self.max_top());
        let max_x = self.layout.width.saturating_sub(self.visible_cols());
        self.x_scroll = self.x_scroll.min(max_x);
        self.update_scrollbars();
        self.invalidate();
    }

    fn update_scrollbars(&mut self) {
        let total = self.total_rows();
        let vis = self.visible_rows();
        let mut si = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE | SIF_POS | SIF_DISABLENOSCROLL,
            ..Default::default()
        };
        if total <= SCROLL_LIMIT {
            si.nMax = (total - 1) as i32;
            si.nPage = vis as u32;
            si.nPos = self.top_row as i32;
        } else {
            let f = total as f64 / SCROLL_LIMIT as f64;
            si.nMax = (SCROLL_LIMIT - 1) as i32;
            si.nPage = ((vis as f64 / f) as u32).max(1);
            si.nPos = (self.top_row as f64 / f) as i32;
        }
        let hs = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_PAGE | SIF_POS,
            nMin: 0,
            nMax: self.layout.width as i32 - 1,
            nPage: self.visible_cols() as u32,
            nPos: self.x_scroll as i32,
            nTrackPos: 0,
        };
        unsafe {
            SetScrollInfo(self.hwnd, SB_VERT, &si, true);
            SetScrollInfo(self.hwnd, SB_HORZ, &hs, true);
        }
    }

    fn scroll_to(&mut self, top: i64) {
        let top = top.clamp(0, self.max_top() as i64) as u64;
        if top != self.top_row {
            self.top_row = top;
            self.update_scrollbars();
            self.invalidate();
        }
    }

    fn scroll_x(&mut self, x: i64) {
        let max_x = self.layout.width.saturating_sub(self.visible_cols()) as i64;
        let x = x.clamp(0, max_x) as usize;
        if x != self.x_scroll {
            self.x_scroll = x;
            self.update_scrollbars();
            self.invalidate();
        }
    }

    /// Scrolls so the byte at `pos` is visible (centred when `center` and off screen).
    fn scroll_into_view(&mut self, pos: u64, center: bool) {
        let row = pos / self.bpr();
        let vis = self.visible_rows();
        if row < self.top_row || row >= self.top_row + vis {
            let top = if center {
                row.saturating_sub(vis / 3)
            } else if row < self.top_row {
                row
            } else {
                row + 1 - vis
            };
            self.scroll_to(top as i64);
        }
        let col = (pos % self.bpr()) as usize;
        let c = match self.pane {
            Pane::Hex => self.layout.hex_col(col),
            Pane::Text => self.layout.text_col(col),
        };
        let vc = self.visible_cols();
        if c < self.x_scroll {
            self.scroll_x(c.saturating_sub(2) as i64);
        } else if c + 3 > self.x_scroll + vc {
            self.scroll_x((c + 3).saturating_sub(vc) as i64);
        }
    }

    /// Byte position, pane and nibble under a client point.
    fn hit(&self, x: i32, y: i32) -> (u64, Pane, u8) {
        let c = (x as f32 - self.margin()) / self.gfx.char_w + self.x_scroll as f32;
        let row = ((y as f32 - self.header_h()) / self.gfx.line_h).floor() as i64 + self.top_row as i64;
        let row = row.clamp(0, self.total_rows() as i64 - 1) as u64;
        let (col, pane, nib) = if self.layout.in_text(c) {
            (self.layout.hit_text(c), Pane::Text, 0)
        } else {
            let (col, nib) = self.layout.hit_hex(c);
            (col, Pane::Hex, nib)
        };
        let pos = (row * self.bpr() + col as u64).min(self.doc.len());
        (pos, pane, nib)
    }

    // ----- Notifications ---------------------------------------------------------

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(Some(self.hwnd), None, false);
        }
    }

    fn changed(&mut self) {
        self.restart_blink();
        self.invalidate();
        unsafe {
            let _ = PostMessageW(Some(self.parent), WM_VIEW_CHANGED, WPARAM(0), LPARAM(0));
        }
    }

    fn restart_blink(&mut self) {
        self.caret_on = true;
        if self.focused {
            unsafe {
                let t = GetCaretBlinkTime();
                if t != 0 && t != u32::MAX {
                    SetTimer(Some(self.hwnd), TIMER_CARET, t, None);
                }
            }
        }
    }

    fn command(&self, id: u16) {
        unsafe {
            let _ = PostMessageW(Some(self.parent), WM_COMMAND, WPARAM(id as usize), LPARAM(0));
        }
    }

    // ----- Input ------------------------------------------------------------------------

    fn move_caret(&mut self, pos: u64, extend: bool) {
        let pos = pos.min(self.doc.len());
        self.caret = pos;
        if !extend {
            self.anchor = pos;
        }
        self.nibble = 0;
        self.doc.break_coalescing();
        self.scroll_into_view(pos, false);
        self.changed();
    }

    fn on_key(&mut self, vk: u16) -> bool {
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        let bpr = self.bpr();
        let len = self.doc.len();
        let c = self.caret;
        let (s, e) = self.selection();
        let collapse = !shift && s != e;
        match VIRTUAL_KEY(vk) {
            VK_LEFT => {
                if collapse {
                    self.move_caret(s, false);
                } else if self.nibble == 1 && !shift {
                    self.nibble = 0;
                    self.changed();
                } else {
                    self.move_caret(c.saturating_sub(1), shift);
                }
            }
            VK_RIGHT => {
                if collapse {
                    self.move_caret(e, false);
                } else {
                    self.move_caret(c + 1, shift);
                }
            }
            VK_UP if ctrl => self.scroll_to(self.top_row as i64 - 1),
            VK_DOWN if ctrl => self.scroll_to(self.top_row as i64 + 1),
            VK_UP => {
                if c >= bpr {
                    self.move_caret(c - bpr, shift);
                } else {
                    self.move_caret(c, shift);
                }
            }
            VK_DOWN => {
                let to = if c + bpr <= len { c + bpr } else { c };
                self.move_caret(to, shift);
            }
            VK_PRIOR | VK_NEXT => {
                let page = self.visible_rows().saturating_sub(1).max(1);
                let up = VIRTUAL_KEY(vk) == VK_PRIOR;
                let top = if up { self.top_row as i64 - page as i64 } else { self.top_row as i64 + page as i64 };
                self.scroll_to(top);
                let to = if up { c.saturating_sub(page * bpr) } else { (c + page * bpr).min(len) };
                self.move_caret(to, shift);
            }
            VK_HOME => self.move_caret(if ctrl { 0 } else { c - c % bpr }, shift),
            VK_END => {
                let to = if ctrl { len } else { (c - c % bpr + bpr - 1).min(len) };
                self.move_caret(to, shift);
            }
            VK_TAB if self.opts.show_text => {
                self.pane = if self.pane == Pane::Hex { Pane::Text } else { Pane::Hex };
                self.nibble = 0;
                self.scroll_into_view(self.caret, false);
                self.changed();
            }
            VK_INSERT if !shift && !ctrl => self.toggle_insert_mode(),
            VK_DELETE if !shift && !ctrl => self.delete(),
            VK_BACK if !ctrl => {
                if self.has_selection() {
                    self.delete_selection(GroupMode::New);
                } else if self.insert_mode && c > 0 {
                    self.doc.edit(c - 1, 1, &[], GroupMode::New);
                    self.after_edit(c - 1);
                } else {
                    self.move_caret(c.saturating_sub(1), false);
                }
            }
            VK_ESCAPE => self.command(ID_SEARCH_CANCEL),
            _ => return false,
        }
        true
    }

    fn on_char(&mut self, unit: u16) {
        if (0xD800..0xDC00).contains(&unit) {
            self.pending_high = Some(unit);
            return;
        }
        let s = if (0xDC00..0xE000).contains(&unit) {
            match self.pending_high.take() {
                Some(hi) => String::from_utf16_lossy(&[hi, unit]),
                None => return,
            }
        } else {
            self.pending_high = None;
            if unit < 0x20 || unit == 0x7F {
                return;
            }
            String::from_utf16_lossy(&[unit])
        };
        match self.pane {
            Pane::Hex => {
                if let Some(d) = s.chars().next().and_then(|c| c.to_digit(16)) {
                    self.type_hex_digit(d as u8);
                } else {
                    unsafe {
                        let _ = MessageBeep(MB_OK);
                    }
                }
            }
            Pane::Text => self.type_text(&s),
        }
    }

    fn on_mouse_down(&mut self, x: i32, y: i32) {
        unsafe {
            let _ = SetFocus(Some(self.hwnd));
        }
        let shift = unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0;
        let (pos, pane, nib) = self.hit(x, y);
        self.pane = pane;
        self.doc.break_coalescing();
        if shift {
            self.caret = if pos >= self.anchor { (pos + 1).min(self.doc.len()) } else { pos };
            self.nibble = 0;
        } else {
            self.anchor = pos;
            self.caret = pos;
            self.nibble = if pane == Pane::Hex && pos < self.doc.len() { nib } else { 0 };
            self.drag_origin = pos;
        }
        self.dragging = true;
        self.mouse = (x, y);
        unsafe {
            SetCapture(self.hwnd);
        }
        self.changed();
    }

    fn on_mouse_drag(&mut self, x: i32, y: i32) {
        self.mouse = (x, y);
        let (pos, _, _) = self.hit(x, y);
        let len = self.doc.len();
        let o = self.drag_origin;
        if pos == o {
            self.anchor = o;
            self.caret = o;
        } else if pos > o {
            self.anchor = o;
            self.caret = (pos + 1).min(len);
            self.nibble = 0;
        } else {
            self.anchor = (o + 1).min(len);
            self.caret = pos;
            self.nibble = 0;
        }
        let outside = (y as f32) < self.header_h() || y > self.client_h;
        unsafe {
            if outside {
                SetTimer(Some(self.hwnd), TIMER_SCROLL, 50, None);
            } else {
                let _ = KillTimer(Some(self.hwnd), TIMER_SCROLL);
            }
        }
        self.changed();
    }

    fn autoscroll(&mut self) {
        if !self.dragging {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_SCROLL);
            }
            return;
        }
        let (x, y) = self.mouse;
        if (y as f32) < self.header_h() {
            self.scroll_to(self.top_row as i64 - 1);
        } else if y > self.client_h {
            self.scroll_to(self.top_row as i64 + 1);
        }
        self.on_mouse_drag(x, y);
    }

    fn on_wheel(&mut self, delta: i16) {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        if ctrl {
            self.command(if delta > 0 { ID_VIEW_ZOOMIN } else { ID_VIEW_ZOOMOUT });
            return;
        }
        let mut lines: u32 = 3;
        unsafe {
            let _ = SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, Some((&mut lines as *mut u32).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
        }
        let lines = if lines == u32::MAX { self.visible_rows() as i32 } else { lines as i32 };
        self.wheel_accum += delta as i32;
        let rows = self.wheel_accum * lines / 120;
        if rows != 0 {
            self.wheel_accum -= rows * 120 / lines.max(1);
            self.scroll_to(self.top_row as i64 - rows as i64);
        }
    }

    fn on_vscroll(&mut self, code: u16) {
        let vis = self.visible_rows() as i64;
        let top = self.top_row as i64;
        match SCROLLBAR_COMMAND(code as i32) {
            SB_LINEUP => self.scroll_to(top - 1),
            SB_LINEDOWN => self.scroll_to(top + 1),
            SB_PAGEUP => self.scroll_to(top - vis),
            SB_PAGEDOWN => self.scroll_to(top + vis),
            SB_TOP => self.scroll_to(0),
            SB_BOTTOM => self.scroll_to(i64::MAX),
            SB_THUMBTRACK | SB_THUMBPOSITION => {
                let mut si = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_TRACKPOS, ..Default::default() };
                unsafe {
                    let _ = GetScrollInfo(self.hwnd, SB_VERT, &mut si);
                }
                let total = self.total_rows();
                let pos = si.nTrackPos.max(0) as u64;
                let top = if total <= SCROLL_LIMIT { pos } else { (pos as f64 * total as f64 / SCROLL_LIMIT as f64) as u64 };
                self.scroll_to(top as i64);
            }
            _ => {}
        }
    }

    fn on_hscroll(&mut self, code: u16) {
        let x = self.x_scroll as i64;
        let page = self.visible_cols() as i64;
        match SCROLLBAR_COMMAND(code as i32) {
            SB_LINELEFT => self.scroll_x(x - 1),
            SB_LINERIGHT => self.scroll_x(x + 1),
            SB_PAGELEFT => self.scroll_x(x - page),
            SB_PAGERIGHT => self.scroll_x(x + page),
            SB_LEFT => self.scroll_x(0),
            SB_RIGHT => self.scroll_x(i64::MAX),
            SB_THUMBTRACK | SB_THUMBPOSITION => {
                let mut si = SCROLLINFO { cbSize: std::mem::size_of::<SCROLLINFO>() as u32, fMask: SIF_TRACKPOS, ..Default::default() };
                unsafe {
                    let _ = GetScrollInfo(self.hwnd, SB_HORZ, &mut si);
                }
                self.scroll_x(si.nTrackPos as i64);
            }
            _ => {}
        }
    }

    fn on_context_menu(&mut self, lp: LPARAM) {
        let (mut x, mut y) = lparam_xy(lp);
        if x == -1 && y == -1 {
            // Opened from the keyboard: show it at the caret.
            let row = (self.caret / self.bpr()).saturating_sub(self.top_row) as f32;
            let mut pt = POINT { x: self.margin() as i32, y: (self.header_h() + (row + 1.0) * self.gfx.line_h) as i32 };
            unsafe {
                let _ = ClientToScreen(self.hwnd, &mut pt);
            }
            (x, y) = (pt.x, pt.y);
        }
        let has_sel = self.has_selection();
        let items: [(u16, &str, bool); 7] = [
            (ID_EDIT_CUT, "Cu&t", has_sel),
            (ID_EDIT_COPY, "&Copy", has_sel),
            (ID_EDIT_PASTE, "&Paste", crate::clipboard::has_data()),
            (ID_EDIT_DELETE, "&Delete", has_sel || self.caret < self.doc.len()),
            (0, "", true),
            (ID_EDIT_SELECTALL, "Select &All", true),
            (ID_EDIT_GOTO, "&Go To Offset...", true),
        ];
        unsafe {
            let Ok(menu) = CreatePopupMenu() else { return };
            for (id, text, enabled) in items {
                if id == 0 {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                } else {
                    let flags = if enabled { MF_STRING } else { MF_STRING | MF_GRAYED };
                    let t = wide(text);
                    let _ = AppendMenuW(menu, flags, id as usize, PCWSTR(t.as_ptr()));
                }
            }
            let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, None, self.hwnd, None);
            let _ = DestroyMenu(menu);
            if cmd.0 != 0 {
                self.command(cmd.0 as u16);
            }
        }
    }

    // ----- Painting ------------------------------------------------------------------------

    fn paint(&mut self) {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(self.hwnd, &mut ps);
            if let Err(e) = self.render() {
                if e.code() == D2DERR_RECREATE_TARGET {
                    self.gfx.discard();
                    self.invalidate();
                }
            }
            let _ = EndPaint(self.hwnd, &ps);
        }
    }

    fn render(&mut self) -> Result<()> {
        let (w, h) = (self.client_w.max(1) as u32, self.client_h.max(1) as u32);
        let pal = self.palette;
        self.gfx.ensure_target(self.hwnd, w, h, &pal)?;
        let t = self.gfx.target.clone().unwrap();
        let br = self.gfx.brushes.clone().unwrap();
        let fmt = self.gfx.format.clone().unwrap();
        let cw = self.gfx.char_w;
        let lh = self.gfx.line_h;
        let hh = self.header_h();
        let l = self.layout;
        let bpr = self.bpr();
        let len = self.doc.len();
        let upper = self.opts.uppercase;
        let digits: &[u8; 16] = if upper { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
        let margin = self.margin();
        let xs = self.x_scroll as f32;
        let col_x = |col: usize| margin + (col as f32 - xs) * cw;

        unsafe {
            t.BeginDraw();
            t.Clear(Some(&color(pal.bg)));

            let draw = |s: &[u16], col: usize, y: f32, brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush| {
                let x = col_x(col);
                let r = rect(x, y, x + s.len() as f32 * cw + cw, y + lh);
                t.DrawText(s, &fmt, &r, brush, D2D1_DRAW_TEXT_OPTIONS_NONE, DWRITE_MEASURING_MODE_NATURAL);
            };

            // Column header.
            let hy = ((hh - lh) / 2.0).floor();
            self.line.clear();
            self.line.resize(l.hex_width, b' ' as u16);
            for i in 0..l.bpr {
                let p = l.hex_col(i) - l.hex_start;
                let v = (i % 256) as u8;
                self.line[p] = digits[(v >> 4) as usize] as u16;
                self.line[p + 1] = digits[(v & 15) as usize] as u16;
            }
            draw(&self.line, l.hex_start, hy, &br.header);
            let label: Vec<u16> = if self.opts.hex_offsets { "Offset (h)" } else { "Offset" }.encode_utf16().collect();
            if label.len() <= l.offset_digits + 1 {
                draw(&label, 0, hy, &br.header);
            }
            if l.show_text {
                let enc: Vec<u16> = self.codec.enc.short_name().encode_utf16().collect();
                if enc.len() <= l.bpr {
                    draw(&enc, l.text_start, hy, &br.header);
                }
            }
            t.FillRectangle(&rect(0.0, hh - 1.0, w as f32, hh), &br.grid);
            if l.show_text {
                let x = col_x(l.text_start - 1) - cw * 0.5;
                t.FillRectangle(&rect(x.floor(), 0.0, x.floor() + 1.0, h as f32), &br.grid);
            }

            // Rows.
            let rows = (((h as f32 - hh) / lh).ceil() as u64).max(1);
            let first = self.top_row;
            let last = (first + rows).min(self.total_rows());
            let start = first * bpr;
            let count = (last - first) * bpr;
            let back = start.min(4);
            let block_start = start - back;
            let want = (back + count + 4).min(len.saturating_sub(block_start)) as usize;
            self.data.resize(want, 0);
            self.mods.resize(want, false);
            let got = self.doc.read_marked(block_start, &mut self.data, &mut self.mods);
            self.codec.decode_block(&self.data[..got], block_start, &mut self.text);

            let (s0, s1) = self.selection();
            let (sel_hex, sel_text) = match (self.focused, self.pane) {
                (false, _) => (&br.sel_inactive, &br.sel_inactive),
                (true, Pane::Hex) => (&br.sel, &br.sel_inactive),
                (true, Pane::Text) => (&br.sel_inactive, &br.sel),
            };

            for row in first..last {
                let y = hh + (row - first) as f32 * lh;
                let row_start = row * bpr;
                let row_bytes = (len.saturating_sub(row_start)).min(bpr) as usize;

                // Selection background.
                let a = s0.max(row_start);
                let b = s1.min(row_start + bpr);
                if a < b {
                    let ca = (a - row_start) as usize;
                    let cb = (b - row_start - 1) as usize;
                    let x0 = col_x(l.hex_col(ca));
                    let x1 = col_x(l.hex_col(cb) + 2);
                    t.FillRectangle(&rect(x0, y, x1, y + lh), sel_hex);
                    if l.show_text {
                        let x0 = col_x(l.text_col(ca));
                        let x1 = col_x(l.text_col(cb) + 1);
                        t.FillRectangle(&rect(x0, y, x1, y + lh), sel_text);
                    }
                }

                // Offset.
                self.scratch.clear();
                if self.opts.hex_offsets {
                    if upper {
                        let _ = write!(self.scratch, "{:0w$X}", row_start, w = l.offset_digits);
                    } else {
                        let _ = write!(self.scratch, "{:0w$x}", row_start, w = l.offset_digits);
                    }
                } else {
                    let _ = write!(self.scratch, "{:0w$}", row_start, w = l.offset_digits);
                }
                self.line.clear();
                self.line.extend(self.scratch.encode_utf16());
                draw(&self.line, 0, y, &br.offset);

                if row_bytes == 0 {
                    continue;
                }

                // Hex digits (modified bytes go to a second line drawn in another colour).
                let base = (row_start - block_start) as usize;
                self.line.clear();
                self.line.resize(l.hex_width, b' ' as u16);
                self.line_mod.clear();
                self.line_mod.resize(l.hex_width, b' ' as u16);
                let mut any_mod = false;
                for i in 0..row_bytes {
                    let k = base + i;
                    if k >= got {
                        break;
                    }
                    let v = self.data[k];
                    let p = l.hex_col(i) - l.hex_start;
                    let dst = if self.mods[k] {
                        any_mod = true;
                        &mut self.line_mod
                    } else {
                        &mut self.line
                    };
                    dst[p] = digits[(v >> 4) as usize] as u16;
                    dst[p + 1] = digits[(v & 15) as usize] as u16;
                }
                draw(&self.line, l.hex_start, y, &br.text);
                if any_mod {
                    draw(&self.line_mod, l.hex_start, y, &br.modified);
                }

                // Text column.
                if l.show_text {
                    let end = (base + row_bytes).min(self.text.len());
                    if base < end {
                        self.line.clear();
                        self.line.extend_from_slice(&self.text[base..end]);
                        if any_mod {
                            self.line_mod.clear();
                            self.line_mod.resize(end - base, b' ' as u16);
                            for i in 0..end - base {
                                if self.mods[base + i] {
                                    self.line_mod[i] = self.line[i];
                                    self.line[i] = b' ' as u16;
                                }
                            }
                        }
                        draw(&self.line, l.text_start, y, &br.text);
                        if any_mod {
                            draw(&self.line_mod, l.text_start, y, &br.modified);
                        }
                    }
                }
            }

            // Caret: a bar (insert) or underline (overwrite) in the active pane, an
            // outline of the byte in the other pane.
            let row = self.caret / bpr;
            if row >= first && row < last {
                let y = hh + (row - first) as f32 * lh;
                let col = (self.caret % bpr) as usize;
                let px = (self.dpi as f32 / 96.0).max(1.0);
                let hex_x = col_x(l.hex_col(col));
                let text_x = col_x(l.text_col(col));
                let (active_x, active_w, other) = match self.pane {
                    Pane::Hex => (hex_x + self.nibble as f32 * cw, cw, Some((text_x, cw))),
                    Pane::Text => (text_x, cw, Some((hex_x, 2.0 * cw))),
                };
                if self.focused && self.caret_on {
                    let r = if self.insert_mode {
                        rect(active_x - px, y, active_x + px, y + lh)
                    } else {
                        rect(active_x, y + lh - 2.0 * px, active_x + active_w, y + lh)
                    };
                    t.FillRectangle(&r, &br.caret);
                }
                if let Some((ox, ow)) = other.filter(|_| l.show_text) {
                    t.DrawRectangle(&rect(ox + 0.5, y + 0.5, ox + ow - 0.5, y + lh - 0.5), &br.offset, 1.0, None);
                }
            }

            t.EndDraw(None, None)
        }
    }

    // ----- Window procedure --------------------------------------------------------------

    fn handle(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        unsafe {
            match msg {
                WM_ERASEBKGND => return LRESULT(1),
                WM_PAINT => {
                    self.paint();
                    return LRESULT(0);
                }
                WM_SIZE => {
                    self.client_w = loword(lp.0 as usize) as i32;
                    self.client_h = hiword(lp.0 as usize) as i32;
                    self.gfx.resize(self.client_w.max(1) as u32, self.client_h.max(1) as u32);
                    self.relayout();
                    return LRESULT(0);
                }
                WM_SETFOCUS => {
                    self.focused = true;
                    self.restart_blink();
                    self.invalidate();
                    return LRESULT(0);
                }
                WM_KILLFOCUS => {
                    self.focused = false;
                    let _ = KillTimer(Some(self.hwnd), TIMER_CARET);
                    self.invalidate();
                    return LRESULT(0);
                }
                WM_TIMER => {
                    match wp.0 {
                        TIMER_CARET => {
                            self.caret_on = !self.caret_on;
                            self.invalidate();
                        }
                        TIMER_SCROLL => self.autoscroll(),
                        _ => {}
                    }
                    return LRESULT(0);
                }
                WM_KEYDOWN => {
                    if self.on_key(wp.0 as u16) {
                        return LRESULT(0);
                    }
                }
                WM_CHAR => {
                    self.on_char(wp.0 as u16);
                    return LRESULT(0);
                }
                WM_LBUTTONDOWN => {
                    let (x, y) = lparam_xy(lp);
                    self.on_mouse_down(x, y);
                    return LRESULT(0);
                }
                WM_MOUSEMOVE => {
                    if self.dragging {
                        let (x, y) = lparam_xy(lp);
                        self.on_mouse_drag(x, y);
                    }
                    return LRESULT(0);
                }
                WM_LBUTTONUP => {
                    if self.dragging {
                        self.dragging = false;
                        let _ = ReleaseCapture();
                    }
                    return LRESULT(0);
                }
                WM_CAPTURECHANGED => {
                    self.dragging = false;
                    let _ = KillTimer(Some(self.hwnd), TIMER_SCROLL);
                    return LRESULT(0);
                }
                WM_MOUSEWHEEL => {
                    self.on_wheel(hiword(wp.0) as i16);
                    return LRESULT(0);
                }
                WM_VSCROLL => {
                    self.on_vscroll(loword(wp.0));
                    return LRESULT(0);
                }
                WM_HSCROLL => {
                    self.on_hscroll(loword(wp.0));
                    return LRESULT(0);
                }
                WM_CONTEXTMENU => {
                    self.on_context_menu(lp);
                    return LRESULT(0);
                }
                WM_DPICHANGED_AFTERPARENT => {
                    self.dpi = GetDpiForWindow(self.hwnd).max(96);
                    self.update_font();
                    self.relayout();
                    return LRESULT(0);
                }
                _ => {}
            }
            DefWindowProcW(self.hwnd, msg, wp, lp)
        }
    }
}

unsafe extern "system" fn view_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_NCCREATE {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            let p = cs.lpCreateParams as *mut HexView;
            (*p).hwnd = hwnd;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, p as isize);
        }
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut HexView;
        if p.is_null() {
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(p));
            return DefWindowProcW(hwnd, msg, wp, lp);
        }
        (*p).handle(msg, wp, lp)
    }
}
