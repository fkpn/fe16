//! The console editor: hex view, menus, prompts, status line and commands.

use crate::menu::{self, Action, BoxRect, Cmd, Item, Menu, MenuState, Root, BAR};
use crate::prompt::{complete_path, LineEdit};
use crate::screen::{str_width, CursorShape, Screen, Style, BOLD, REVERSE, UNDERLINE};
use crate::term::{Event, Key, KeyEvent, MouseEvent, MouseKind, Term};
use fe16::clipboard::{self, Clip};
use fe16::doc::Document;
use fe16::editor::{Editor, Move, Pane};
use fe16::encoding::{Codec, TextEncoding};
use fe16::layout::{offset_digits, Layout};
use fe16::search::{self, Outcome, SearchSpec};
use fe16::settings::Settings;
use fe16::util::{describe_io_error, hex_string, parse_offset};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

/// Largest selection that can be copied to the clipboard.
const COPY_LIMIT: u64 = 256 << 20;
/// Blank column left of the offsets.
const MARGIN: usize = 1;
/// Rows above the data: menu bar and column header.
const TOP: u16 = 2;
const WHEEL_ROWS: i64 = 3;

const NORMAL: Style = Style::new(0, 0, 0);
const DIM: Style = Style::new(90, 0, 0);
const MODIFIED: Style = Style::new(91, 0, 0);
const ERROR: Style = Style::new(91, 0, 0);
const SEL_INACTIVE_BG: u8 = 100;

/// What to do once unsaved changes are dealt with.
#[derive(Clone, Debug)]
enum After {
    New,
    Open,
    OpenPath(PathBuf),
    Exit,
}

enum PromptKind {
    Open,
    SaveAs(Option<After>),
    Goto { hex: bool },
    Find { hex: bool, match_case: bool },
}

struct Prompt {
    kind: PromptKind,
    line: LineEdit,
    /// Shown after the field in red; cleared by the next key.
    error: Option<String>,
    /// Shown after the field when there is no error (e.g. completion matches).
    note: Option<String>,
}

enum Ask {
    /// "Save changes to ...?" before doing something else.
    SaveChanges(After),
    /// "... already exists. Replace it?" from Save As.
    Replace(PathBuf, Option<After>),
}

enum Mode {
    Normal,
    Menu(MenuState),
    Prompt(Prompt),
    Message(String),
    Ask(Ask),
    Help,
}

struct ConsoleSearch {
    running: search::Running,
    progress: Arc<AtomicU32>,
    result: Arc<Mutex<Option<Outcome>>>,
}

pub struct App {
    term: Term,
    ed: Editor,
    settings: Settings,
    w: u16,
    h: u16,
    layout: Layout,
    top_row: u64,
    x_scroll: usize,
    mode: Mode,
    status_msg: String,
    last_search: Option<SearchSpec>,
    search: Option<ConsoleSearch>,
    shown_progress: u32,
    goto_hex: bool,
    /// Byte where a mouse drag started.
    drag: Option<u64>,
    quit: bool,
}

/// Runs the editor until the user quits; returns the exit code.
pub fn run(term: Term, file: Option<PathBuf>) -> i32 {
    let settings = Settings::load();
    let ed = Editor::new(Document::new_empty(), Codec::new(settings.encoding), settings.insert_mode);
    let mut app = App {
        term,
        ed,
        settings,
        w: 0,
        h: 0,
        layout: Layout::new(16, 1, 8, true),
        top_row: 0,
        x_scroll: 0,
        mode: Mode::Normal,
        status_msg: String::new(),
        last_search: None,
        search: None,
        shown_progress: u32::MAX,
        goto_hex: true,
        drag: None,
        quit: false,
    };
    app.resize();
    if let Some(f) = file {
        app.open_path(&f);
    }
    while !app.quit {
        app.draw();
        if let Some(ev) = app.term.next_event(None) {
            app.on_event(ev);
        }
        app.poll_search();
    }
    app.cancel_search();
    app.save_settings();
    0
}

impl App {
    // ----- Geometry --------------------------------------------------------------------------

    fn bpr(&self) -> u64 {
        self.layout.bpr as u64
    }

    /// Rows below the data: the status bar and an open prompt.
    fn bottom_rows(&self) -> u16 {
        u16::from(self.settings.show_status) + u16::from(matches!(self.mode, Mode::Prompt(_)))
    }

    fn visible_rows(&self) -> u64 {
        self.h.saturating_sub(TOP + self.bottom_rows()).max(1) as u64
    }

    fn visible_cols(&self) -> usize {
        (self.w as usize).saturating_sub(MARGIN).max(1)
    }

    fn total_rows(&self) -> u64 {
        self.ed.doc.len() / self.bpr() + 1
    }

    fn max_top(&self) -> u64 {
        self.total_rows().saturating_sub(self.visible_rows())
    }

    fn resize(&mut self) {
        let (w, h) = self.term.size();
        if (w, h) != (self.w, self.h) {
            self.w = w;
            self.h = h;
            self.term.invalidate();
            self.relayout();
        }
    }

    fn relayout(&mut self) {
        let s = &self.settings;
        let digits = offset_digits(self.ed.doc.len(), s.hex_offsets);
        let group = s.group_size as usize;
        self.layout = if s.bytes_per_row == 0 {
            Layout::auto(self.visible_cols(), group, digits, s.show_text)
        } else {
            Layout::new(s.bytes_per_row as usize, group, digits, s.show_text)
        };
        self.top_row = self.top_row.min(self.max_top());
        self.x_scroll = self.x_scroll.min(self.layout.width.saturating_sub(self.visible_cols()));
    }

    fn scroll_to(&mut self, top: i64) {
        self.top_row = top.clamp(0, self.max_top() as i64) as u64;
    }

    fn scroll_x(&mut self, x: i64) {
        let max_x = self.layout.width.saturating_sub(self.visible_cols()) as i64;
        self.x_scroll = x.clamp(0, max_x) as usize;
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
        let c = match self.ed.pane {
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

    /// After an edit or caret move: the length may have changed; show the caret.
    fn after_edit(&mut self) {
        self.relayout();
        self.scroll_into_view(self.ed.caret, false);
    }

    /// Selects [start, end) and scrolls it into view, like a search result.
    fn select(&mut self, start: u64, end: u64) {
        self.ed.select(start, end);
        self.scroll_into_view(self.ed.anchor, true);
        self.scroll_into_view(self.ed.caret.saturating_sub(1).max(self.ed.anchor), false);
    }

    /// Screen column of layout column `col`, if it is visible.
    fn col_x(&self, col: usize) -> Option<u16> {
        let x = (col + MARGIN).checked_sub(self.x_scroll)?;
        (x >= MARGIN && x < self.w as usize).then_some(x as u16)
    }

    /// Byte position, pane and nibble under a screen cell in the data area.
    fn hit(&self, x: i32, y: i32) -> (u64, Pane, u8) {
        let c = (x - MARGIN as i32) as f32 + self.x_scroll as f32 + 0.5;
        let row = (y - TOP as i32) as i64 + self.top_row as i64;
        let row = row.clamp(0, self.total_rows() as i64 - 1) as u64;
        let l = &self.layout;
        let (col, pane, nib) = if l.in_text(c) {
            (l.hit_text(c), Pane::Text, 0)
        } else {
            let (col, nib) = l.hit_hex(c.max(l.hex_start as f32));
            (col, Pane::Hex, nib)
        };
        let pos = (row * self.bpr() + col as u64).min(self.ed.doc.len());
        (pos, pane, nib)
    }

    // ----- Drawing ------------------------------------------------------------------------------

    fn draw(&mut self) {
        self.resize();
        // An open prompt takes a row from the view.
        self.relayout();
        let (w, h) = (self.w, self.h);
        let mut scr = Screen::new(w, h);
        if w < 20 || h < 5 {
            scr.text(0, 0, "Fe16: too small", NORMAL, w);
            self.term.present(scr);
            return;
        }
        let menus = self.menus();
        let bar = menu::bar_positions(&menus);
        let open_bar = match &self.mode {
            Mode::Menu(m) => match m.root {
                Root::Bar(i) => Some(i),
                Root::Context(..) => None,
            },
            _ => None,
        };
        menu::draw_bar(&mut scr, &menus, open_bar);
        let name = format!(" {}{} ", self.ed.doc.display_name(), if self.ed.doc.is_dirty() { "*" } else { "" });
        let menus_end = bar.last().map_or(0, |b| b.0 + b.1) + 2;
        let nw = str_width(&name) as u16;
        if menus_end + nw < w {
            scr.text(w - nw, 0, &name, BAR, w);
        }

        self.draw_view(&mut scr);
        self.draw_bottom(&mut scr);

        match &self.mode {
            Mode::Menu(m) => m.draw(&mut scr, &self.root_items(m.root), &bar),
            Mode::Message(text) => draw_dialog(&mut scr, "Fe16", text, "Enter: OK"),
            Mode::Ask(Ask::SaveChanges(_)) => {
                let text = format!("Do you want to save changes to {}?", self.ed.doc.display_name());
                draw_dialog(&mut scr, "Fe16", &text, "Y: Save   N: Don't Save   Esc: Cancel");
            }
            Mode::Ask(Ask::Replace(p, _)) => {
                let text = format!("{} already exists.\nDo you want to replace it?", p.display());
                draw_dialog(&mut scr, "Save As", &text, "Y: Replace   N: Choose another name   Esc: Cancel");
            }
            Mode::Help => draw_dialog(&mut scr, "Keyboard", HELP, "Esc: Close"),
            Mode::Normal | Mode::Prompt(_) => {}
        }

        self.term.set_title(&format!("{}{} - Fe16", self.ed.doc.display_name(), if self.ed.doc.is_dirty() { "*" } else { "" }));
        self.term.present(scr);
    }

    fn draw_view(&self, scr: &mut Screen) {
        let l = self.layout;
        let bpr = self.bpr();
        let len = self.ed.doc.len();
        let upper = self.settings.uppercase;
        let digits: &[u8; 16] = if upper { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
        let hex = |v: u8| (digits[(v >> 4) as usize] as char, digits[(v & 15) as usize] as char);

        // Column header.
        let hy = TOP - 1;
        for i in 0..l.bpr {
            let (a, b) = hex((i % 256) as u8);
            self.put(scr, l.hex_col(i), hy, a, DIM);
            self.put(scr, l.hex_col(i) + 1, hy, b, DIM);
        }
        let label = if self.settings.hex_offsets { "Offset (h)" } else { "Offset" };
        if label.len() <= l.offset_digits + 1 {
            self.put_str(scr, 0, hy, label, DIM);
        }
        if l.show_text {
            let enc = self.ed.codec.enc.short_name();
            if enc.len() <= l.bpr {
                self.put_str(scr, l.text_start, hy, enc, DIM);
            }
        }

        // Rows: read them all at once, plus a few bytes before for multi-byte characters.
        let rows = self.visible_rows();
        let first = self.top_row;
        let last = (first + rows).min(self.total_rows());
        let start = first * bpr;
        let count = (last - first) * bpr;
        let back = start.min(4);
        let block_start = start - back;
        let want = (back + count + 4).min(len.saturating_sub(block_start)) as usize;
        let mut data = vec![0u8; want];
        let mut mods = vec![false; want];
        let got = self.ed.doc.read_marked(block_start, &mut data, &mut mods);
        let mut text = Vec::new();
        self.ed.codec.decode_block(&data[..got], block_start, &mut text);

        let (s0, s1) = self.ed.selection();
        let active = self.ed.pane;
        let style = |pane: Pane, selected: bool, modified: bool| -> Style {
            let mut s = if modified { MODIFIED } else { NORMAL };
            if selected {
                if pane == active {
                    s.attr |= REVERSE;
                } else {
                    s.bg = SEL_INACTIVE_BG;
                    if !modified {
                        s.fg = 97;
                    }
                }
            }
            s
        };

        for row in first..last {
            let y = TOP + (row - first) as u16;
            let row_start = row * bpr;
            let offset = if self.settings.hex_offsets {
                if upper {
                    format!("{:0w$X}", row_start, w = l.offset_digits)
                } else {
                    format!("{:0w$x}", row_start, w = l.offset_digits)
                }
            } else {
                format!("{:0w$}", row_start, w = l.offset_digits)
            };
            self.put_str(scr, 0, y, &offset, DIM);

            let row_bytes = len.saturating_sub(row_start).min(bpr) as usize;
            let base = (row_start - block_start) as usize;
            for i in 0..row_bytes {
                let k = base + i;
                if k >= got {
                    break;
                }
                let pos = row_start + i as u64;
                let sel = pos >= s0 && pos < s1;
                let st = style(Pane::Hex, sel, mods[k]);
                let (a, b) = hex(data[k]);
                self.put(scr, l.hex_col(i), y, a, st);
                self.put(scr, l.hex_col(i) + 1, y, b, st);
                // Fill the gap to the next byte when both are selected.
                if sel && pos + 1 < s1 && i + 1 < row_bytes {
                    for c in l.hex_col(i) + 2..l.hex_col(i + 1) {
                        self.put(scr, c, y, ' ', style(Pane::Hex, true, false));
                    }
                }
                if l.show_text {
                    let ch = text.get(k).and_then(|&u| char::from_u32(u as u32)).unwrap_or('.');
                    self.put(scr, l.text_col(i), y, ch, style(Pane::Text, sel, mods[k]));
                }
            }
        }

        // Caret: the terminal cursor in the active pane, an underline in the other.
        let row = self.ed.caret / bpr;
        if row >= first && row < last {
            let y = TOP + (row - first) as u16;
            let col = (self.ed.caret % bpr) as usize;
            let hex_c = l.hex_col(col);
            let text_c = l.text_col(col);
            let (cursor_c, other) = match self.ed.pane {
                Pane::Hex => (hex_c + self.ed.nibble as usize, (text_c, 1)),
                Pane::Text => (text_c, (hex_c, 2)),
            };
            if l.show_text {
                for c in other.0..other.0 + other.1 {
                    if let Some(x) = self.col_x(c) {
                        scr.restyle(x, y, |s| s.with(UNDERLINE));
                    }
                }
            }
            if matches!(self.mode, Mode::Normal) {
                if let Some(x) = self.col_x(cursor_c) {
                    let shape = if self.ed.insert_mode { CursorShape::Bar } else { CursorShape::Underline };
                    scr.cursor = Some((x, y, shape));
                }
            }
        }
    }

    fn put(&self, scr: &mut Screen, col: usize, y: u16, ch: char, style: Style) {
        if let Some(x) = self.col_x(col) {
            scr.put(x, y, ch, style);
        }
    }

    fn put_str(&self, scr: &mut Screen, col: usize, y: u16, s: &str, style: Style) {
        for (i, ch) in s.chars().enumerate() {
            self.put(scr, col + i, y, ch, style);
        }
    }

    fn draw_bottom(&self, scr: &mut Screen) {
        let (w, h) = (self.w, self.h);
        let mut y = h - 1;
        if let Mode::Prompt(p) = &self.mode {
            draw_prompt(scr, y, p, self.ed.codec.enc);
            y = y.saturating_sub(1);
        }
        if !self.settings.show_status {
            return;
        }
        scr.fill(0, y, w, BAR);
        let msg = if self.status_msg.is_empty() { String::new() } else { format!("{}    ", self.status_msg) };
        let right = format!("{msg}{}    {} ", self.ed.codec.enc.short_name(), if self.ed.insert_mode { "INS" } else { "OVR" });
        let rw = str_width(&right) as u16;
        let left_end = w.saturating_sub(rw + 2);
        let left = self.ed.status_text();
        let end = scr.text(1, y, &left, BAR, left_end);
        if (end as usize) < 1 + str_width(&left) && end > 2 {
            scr.put(end - 1, y, '…', BAR);
        }
        scr.text(w.saturating_sub(rw), y, &right, BAR, w);
    }

    // ----- Events -------------------------------------------------------------------------------

    fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Resize => self.resize(),
            Event::Wake => {}
            Event::Key(k) => self.on_key(k),
            Event::Paste(s) => self.on_paste(s),
            Event::Mouse(m) => self.on_mouse(m),
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => self.normal_key(k),
            Mode::Menu(m) => self.menu_key(m, k),
            Mode::Prompt(p) => self.prompt_key(p, k),
            Mode::Message(text) => {
                if !matches!(k.key, Key::Enter | Key::Esc | Key::Char(' ')) {
                    self.mode = Mode::Message(text);
                }
            }
            Mode::Ask(ask) => self.ask_key(ask, k),
            Mode::Help => {
                if !matches!(k.key, Key::Enter | Key::Esc | Key::F(1) | Key::Char('q')) {
                    self.mode = Mode::Help;
                }
            }
        }
    }

    fn normal_key(&mut self, k: KeyEvent) {
        let KeyEvent { key, ctrl, alt, shift } = k;
        let cmd = match (key, ctrl, alt, shift) {
            (Key::Char('n'), true, false, false) => Some(Cmd::New),
            (Key::Char('o'), true, false, false) => Some(Cmd::Open),
            (Key::Char('s'), true, false, false) => Some(Cmd::Save),
            (Key::Char('s'), true, false, true) => Some(Cmd::SaveAs),
            (Key::Char('q'), true, false, _) => Some(Cmd::Exit),
            (Key::Char('z'), true, false, false) | (Key::Backspace, false, true, _) => Some(Cmd::Undo),
            (Key::Char('y'), true, false, _) | (Key::Char('z'), true, false, true) => Some(Cmd::Redo),
            (Key::Char('x'), true, false, _) | (Key::Delete, false, false, true) => Some(Cmd::Cut),
            (Key::Char('c'), true, false, _) | (Key::Insert, true, false, _) => Some(Cmd::Copy),
            (Key::Char('v'), true, false, _) | (Key::Insert, false, false, true) => Some(Cmd::Paste),
            (Key::Char('a'), true, false, _) => Some(Cmd::SelectAll),
            (Key::Char('f'), true, false, _) => Some(Cmd::Find),
            (Key::F(3), false, false, false) => Some(Cmd::FindNext),
            (Key::F(3), false, false, true) => Some(Cmd::FindPrev),
            (Key::Char('g'), true, false, _) => Some(Cmd::Goto),
            (Key::F(1), ..) => Some(Cmd::Keys),
            _ => None,
        };
        if let Some(c) = cmd {
            self.run_cmd(c);
            return;
        }
        let page = self.visible_rows().saturating_sub(1).max(1);
        let top = self.top_row as i64;
        let m = match key {
            Key::F(10) | Key::AltTap => {
                self.open_menu(0);
                return;
            }
            Key::Char(c) if alt && !ctrl => {
                if let Some(i) = self.menus().iter().position(|m| menu::access_key(m.label) == Some(c)) {
                    self.open_menu(i);
                }
                return;
            }
            Key::Left => Move::Left,
            Key::Right => Move::Right,
            Key::Up if ctrl => {
                self.scroll_to(top - 1);
                return;
            }
            Key::Down if ctrl => {
                self.scroll_to(top + 1);
                return;
            }
            Key::Up => Move::Up,
            Key::Down => Move::Down,
            Key::PageUp => {
                self.scroll_to(top - page as i64);
                Move::PageUp(page)
            }
            Key::PageDown => {
                self.scroll_to(top + page as i64);
                Move::PageDown(page)
            }
            Key::Home => if ctrl { Move::DocStart } else { Move::RowStart },
            Key::End => if ctrl { Move::DocEnd } else { Move::RowEnd },
            Key::Tab if !ctrl && self.settings.show_text => {
                self.ed.toggle_pane(true);
                self.scroll_into_view(self.ed.caret, false);
                return;
            }
            Key::Insert if !shift && !ctrl => {
                self.ed.toggle_insert_mode();
                return;
            }
            Key::Delete if !shift && !ctrl => {
                self.run_cmd(Cmd::Delete);
                return;
            }
            Key::Backspace if !ctrl => {
                self.ed.backspace();
                self.after_edit();
                return;
            }
            Key::Esc => {
                if self.search.is_some() {
                    self.cancel_search();
                    self.status_msg = "Search cancelled".into();
                }
                return;
            }
            Key::Char(c) if !ctrl && !alt => {
                if self.ed.type_char(c) {
                    self.after_edit();
                } else {
                    self.term.beep();
                }
                return;
            }
            _ => return,
        };
        self.ed.move_caret(m, shift, self.bpr());
        self.scroll_into_view(self.ed.caret, false);
    }

    /// Text the terminal pasted (Ctrl+V, Shift+Insert or right-click in Windows Terminal).
    fn on_paste(&mut self, s: String) {
        match &mut self.mode {
            Mode::Prompt(p) => {
                p.line.insert(&s);
                p.error = None;
            }
            Mode::Normal => {
                // A short burst may just be fast typing.
                if s.chars().count() <= 3 && !s.contains('\n') {
                    for c in s.chars() {
                        self.normal_key(KeyEvent { key: Key::Char(c), ctrl: false, alt: false, shift: false });
                    }
                    return;
                }
                // If it is the text of something Fe16 copied, paste the exact bytes instead.
                let hwnd = self.term.hwnd();
                let squash = |t: &str| t.chars().filter(|c| !matches!(c, '\r' | '\n')).collect::<String>();
                if let Some(Clip::Bytes(b)) = clipboard::get(hwnd) {
                    if clipboard::get_text(hwnd).is_some_and(|t| squash(&t) == squash(&s)) {
                        self.ed.paste_bytes(&b);
                        self.after_edit();
                        return;
                    }
                }
                self.paste_text(&s);
            }
            _ => {}
        }
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        let (w, h) = (self.w, self.h);
        let (x, y) = (m.x.clamp(0, w as i32 - 1) as u16, m.y.clamp(0, h as i32 - 1) as u16);
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Menu(mut state) => {
                if !matches!(m.kind, MouseKind::LeftDown | MouseKind::RightDown) {
                    self.mode = Mode::Menu(state);
                    return;
                }
                let menus = self.menus();
                let bar = menu::bar_positions(&menus);
                if y == 0 {
                    if let Some(i) = bar.iter().position(|b| x >= b.0 && x < b.0 + b.1) {
                        if state.root != Root::Bar(i) {
                            self.open_menu(i);
                        }
                        return;
                    }
                }
                let items = self.root_items(state.root);
                match state.click(&items, &bar, w, h, x, y) {
                    Some(Action::Run(c)) => self.run_cmd(c),
                    Some(Action::Close) | None => {}
                    Some(Action::Switch(i)) => self.open_menu(i),
                    Some(Action::None) => self.mode = Mode::Menu(state),
                }
            }
            Mode::Normal => self.normal_mouse(m, x, y),
            Mode::Prompt(p) => {
                self.mode = Mode::Prompt(p);
                self.wheel(m.kind);
            }
            other => self.mode = other,
        }
    }

    fn wheel(&mut self, kind: MouseKind) {
        match kind {
            MouseKind::WheelUp => self.scroll_to(self.top_row as i64 - WHEEL_ROWS),
            MouseKind::WheelDown => self.scroll_to(self.top_row as i64 + WHEEL_ROWS),
            _ => {}
        }
    }

    fn normal_mouse(&mut self, m: MouseEvent, x: u16, y: u16) {
        let data_end = TOP as u64 + self.visible_rows();
        let in_data = y >= TOP && (y as u64) < data_end;
        match m.kind {
            MouseKind::WheelUp | MouseKind::WheelDown => self.wheel(m.kind),
            MouseKind::LeftDown if y == 0 => {
                let menus = self.menus();
                if let Some(i) = menu::bar_positions(&menus).iter().position(|b| x >= b.0 && x < b.0 + b.1) {
                    self.open_menu(i);
                }
            }
            MouseKind::LeftDown if in_data => {
                let (pos, pane, nib) = self.hit(x as i32, y as i32);
                self.ed.pane = pane;
                self.ed.doc.break_coalescing();
                if m.shift {
                    self.ed.caret = if pos >= self.ed.anchor { (pos + 1).min(self.ed.doc.len()) } else { pos };
                    self.ed.nibble = 0;
                } else {
                    self.ed.anchor = pos;
                    self.ed.caret = pos;
                    self.ed.nibble = if pane == Pane::Hex && pos < self.ed.doc.len() { nib } else { 0 };
                    self.drag = Some(pos);
                }
            }
            MouseKind::LeftDrag => {
                let Some(o) = self.drag else { return };
                // Dragging above or below the data scrolls.
                if y < TOP {
                    self.scroll_to(self.top_row as i64 - 1);
                } else if y as u64 >= data_end {
                    self.scroll_to(self.top_row as i64 + 1);
                }
                let (pos, _, _) = self.hit(x as i32, y as i32);
                let len = self.ed.doc.len();
                if pos == o {
                    self.ed.anchor = o;
                    self.ed.caret = o;
                } else if pos > o {
                    self.ed.anchor = o;
                    self.ed.caret = (pos + 1).min(len);
                    self.ed.nibble = 0;
                } else {
                    self.ed.anchor = (o + 1).min(len);
                    self.ed.caret = pos;
                    self.ed.nibble = 0;
                }
            }
            MouseKind::LeftUp => self.drag = None,
            MouseKind::RightDown if in_data => {
                let items = self.context_items();
                self.mode = Mode::Menu(MenuState::new(Root::Context(x, y), &items));
            }
            _ => {}
        }
    }

    // ----- Menus --------------------------------------------------------------------------------

    fn menus(&self) -> Vec<Menu> {
        let s = &self.settings;
        let e = &self.ed;
        let mut recent: Vec<Item> = s
            .recent
            .iter()
            .enumerate()
            .map(|(i, p)| Item::new(&format!("&{} {}", (i + 1) % 10, p.replace('&', "")), "", Cmd::Recent(i)))
            .collect();
        if recent.is_empty() {
            recent.push(Item::new("(empty)", "", Cmd::ClearRecent).enabled(false));
        } else {
            recent.push(Item::sep());
            recent.push(Item::new("&Clear Recent Files", "", Cmd::ClearRecent));
        }
        let file = vec![
            Item::new("&New", "Ctrl+N", Cmd::New),
            Item::new("&Open...", "Ctrl+O", Cmd::Open),
            Item::new("&Save", "Ctrl+S", Cmd::Save),
            Item::new("Save &As...", "Ctrl+Shift+S", Cmd::SaveAs),
            Item::sep(),
            Item::submenu("Recent &Files", recent),
            Item::sep(),
            Item::new("E&xit", "Ctrl+Q", Cmd::Exit),
        ];
        let has_sel = e.has_selection();
        let edit = vec![
            Item::new("&Undo", "Ctrl+Z", Cmd::Undo).enabled(e.doc.can_undo()),
            Item::new("&Redo", "Ctrl+Y", Cmd::Redo).enabled(e.doc.can_redo()),
            Item::sep(),
            Item::new("Cu&t", "Ctrl+X", Cmd::Cut).enabled(has_sel),
            Item::new("&Copy", "Ctrl+C", Cmd::Copy).enabled(has_sel),
            Item::new("&Paste", "Ctrl+V", Cmd::Paste).enabled(clipboard::has_data()),
            Item::new("&Delete", "Del", Cmd::Delete).enabled(e.can_delete()),
            Item::sep(),
            Item::new("Select &All", "Ctrl+A", Cmd::SelectAll),
            Item::sep(),
            Item::new("&Find...", "Ctrl+F", Cmd::Find),
            Item::new("Find &Next", "F3", Cmd::FindNext),
            Item::new("Find Pre&vious", "Shift+F3", Cmd::FindPrev),
            Item::new("&Go To Offset...", "Ctrl+G", Cmd::Goto),
            Item::sep(),
            Item::new("&Insert Mode", "Ins", Cmd::InsertMode).check(e.insert_mode),
        ];
        let bpr = [(0, "&Fit to Window"), (8, "&8"), (16, "&16"), (32, "&32")]
            .into_iter()
            .map(|(n, l)| Item::new(l, "", Cmd::BytesPerRow(n)).radio(s.bytes_per_row == n))
            .collect();
        let group = [(1, "&1 (Byte)"), (2, "&2 (Word)"), (4, "&4 (Dword)"), (8, "&8 (Qword)")]
            .into_iter()
            .map(|(n, l)| Item::new(l, "", Cmd::Group(n)).radio(s.group_size == n))
            .collect();
        let enc_labels = ["&ASCII", "ISO-8859-1 (&Latin-1)", "&Windows-1252", "IBM &PC (CP437)", "&EBCDIC (CP037)", "UTF-&8", "UTF-16 &LE", "UTF-16 &BE"];
        let enc = TextEncoding::ALL
            .into_iter()
            .zip(enc_labels)
            .map(|(t, l)| Item::new(l, "", Cmd::Encoding(t)).radio(s.encoding == t))
            .collect();
        let view = vec![
            Item::submenu("&Bytes per Row", bpr),
            Item::submenu("&Group Bytes", group),
            Item::submenu("Text &Encoding", enc),
            Item::sep(),
            Item::new("&Text Pane", "", Cmd::TextPane).check(s.show_text),
            Item::new("&Status Bar", "", Cmd::StatusBar).check(s.show_status),
            Item::new("&Hexadecimal Offsets", "", Cmd::HexOffsets).check(s.hex_offsets),
            Item::new("&Uppercase Hex", "", Cmd::Uppercase).check(s.uppercase),
        ];
        let help = vec![Item::new("&Keyboard Shortcuts", "F1", Cmd::Keys), Item::new("&About Fe16", "", Cmd::About)];
        vec![
            Menu { label: "&File", items: file },
            Menu { label: "&Edit", items: edit },
            Menu { label: "&View", items: view },
            Menu { label: "&Help", items: help },
        ]
    }

    fn context_items(&self) -> Vec<Item> {
        let e = &self.ed;
        let has_sel = e.has_selection();
        vec![
            Item::new("Cu&t", "Ctrl+X", Cmd::Cut).enabled(has_sel),
            Item::new("&Copy", "Ctrl+C", Cmd::Copy).enabled(has_sel),
            Item::new("&Paste", "Ctrl+V", Cmd::Paste).enabled(clipboard::has_data()),
            Item::new("&Delete", "Del", Cmd::Delete).enabled(e.can_delete()),
            Item::sep(),
            Item::new("Select &All", "Ctrl+A", Cmd::SelectAll),
            Item::new("&Go To Offset...", "Ctrl+G", Cmd::Goto),
        ]
    }

    /// The items of an open menu, built from the current state.
    fn root_items(&self, root: Root) -> Vec<Item> {
        match root {
            Root::Bar(i) => {
                let mut menus = self.menus();
                let i = i.min(menus.len() - 1);
                menus.swap_remove(i).items
            }
            Root::Context(..) => self.context_items(),
        }
    }

    fn open_menu(&mut self, i: usize) {
        let menus = self.menus();
        let i = i.min(menus.len() - 1);
        self.mode = Mode::Menu(MenuState::new(Root::Bar(i), &menus[i].items));
    }

    fn menu_key(&mut self, mut state: MenuState, k: KeyEvent) {
        let menus = self.menus();
        let items = self.root_items(state.root);
        let items = &items[..];
        let action = match k.key {
            Key::Up => {
                state.up_down(items, false);
                Action::None
            }
            Key::Down => {
                state.up_down(items, true);
                Action::None
            }
            Key::Right => state.right(items, menus.len()),
            Key::Left => state.left(menus.len()),
            Key::Enter | Key::Char(' ') => state.activate(items),
            Key::Esc => state.escape(),
            Key::F(10) | Key::AltTap => Action::Close,
            Key::Char(c) if k.alt => match menus.iter().position(|m| menu::access_key(m.label) == Some(c)) {
                Some(i) => Action::Switch(i),
                None => Action::None,
            },
            Key::Char(c) if !k.ctrl => state.access(items, c),
            _ => Action::None,
        };
        match action {
            Action::None => self.mode = Mode::Menu(state),
            Action::Close => {}
            Action::Run(c) => self.run_cmd(c),
            Action::Switch(i) => self.open_menu(i),
        }
    }

    // ----- Commands -----------------------------------------------------------------------------

    fn run_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::New => self.confirm_then(After::New),
            Cmd::Open => self.confirm_then(After::Open),
            Cmd::Save => self.save(None),
            Cmd::SaveAs => self.prompt_save_as(None, None),
            Cmd::Recent(i) => {
                if let Some(p) = self.settings.recent.get(i).cloned() {
                    self.confirm_then(After::OpenPath(PathBuf::from(p)));
                }
            }
            Cmd::ClearRecent => self.settings.recent.clear(),
            Cmd::Exit => self.confirm_then(After::Exit),
            Cmd::Undo => {
                if self.ed.undo() {
                    self.after_edit();
                }
            }
            Cmd::Redo => {
                if self.ed.redo() {
                    self.after_edit();
                }
            }
            Cmd::Cut => {
                if self.copy() {
                    self.ed.cut();
                    self.after_edit();
                }
            }
            Cmd::Copy => {
                self.copy();
            }
            Cmd::Paste => self.paste(),
            Cmd::Delete => {
                if self.ed.can_delete() {
                    self.ed.delete();
                    self.after_edit();
                }
            }
            Cmd::SelectAll => self.ed.select_all(),
            Cmd::Find => self.show_find(),
            Cmd::FindNext | Cmd::FindPrev => match self.last_search.clone() {
                Some(spec) if !spec.text.is_empty() => {
                    if let Err(e) = self.start_search(spec, cmd == Cmd::FindNext) {
                        self.mode = Mode::Message(e);
                    }
                }
                _ => self.show_find(),
            },
            Cmd::Goto => {
                let hex = self.goto_hex;
                let c = self.ed.caret;
                let text = if hex { format!("{c:X}") } else { c.to_string() };
                self.open_prompt(PromptKind::Goto { hex }, &text);
            }
            Cmd::InsertMode => self.ed.toggle_insert_mode(),
            Cmd::BytesPerRow(n) => self.change_settings(|s| s.bytes_per_row = n),
            Cmd::Group(n) => self.change_settings(|s| s.group_size = n),
            Cmd::Encoding(e) => self.change_settings(|s| s.encoding = e),
            Cmd::TextPane => self.change_settings(|s| s.show_text = !s.show_text),
            Cmd::StatusBar => self.change_settings(|s| s.show_status = !s.show_status),
            Cmd::HexOffsets => self.change_settings(|s| s.hex_offsets = !s.hex_offsets),
            Cmd::Uppercase => self.change_settings(|s| s.uppercase = !s.uppercase),
            Cmd::Keys => self.mode = Mode::Help,
            Cmd::About => {
                self.mode = Mode::Message(format!(
                    "Fe16 {} – Hex Editor\n\nA small, fast hex editor for Windows.\nThis is the console version, for Windows Terminal\nand other terminals.",
                    env!("CARGO_PKG_VERSION")
                ))
            }
        }
    }

    fn change_settings(&mut self, f: impl FnOnce(&mut Settings)) {
        f(&mut self.settings);
        self.settings.sanitize();
        self.ed.codec = Codec::new(self.settings.encoding);
        if !self.settings.show_text {
            self.ed.pane = Pane::Hex;
        }
        self.relayout();
    }

    /// Keeps the view settings this version changes, without touching the rest
    /// (window position, font, theme) that the window version keeps in the same file.
    fn save_settings(&mut self) {
        let mut on_disk = Settings::load();
        let s = &self.settings;
        on_disk.bytes_per_row = s.bytes_per_row;
        on_disk.group_size = s.group_size;
        on_disk.hex_offsets = s.hex_offsets;
        on_disk.uppercase = s.uppercase;
        on_disk.show_text = s.show_text;
        on_disk.show_status = s.show_status;
        on_disk.encoding = s.encoding;
        on_disk.insert_mode = self.ed.insert_mode;
        on_disk.recent = s.recent.clone();
        on_disk.save();
    }

    // ----- Files --------------------------------------------------------------------------------

    /// Does `after`, first asking about unsaved changes.
    fn confirm_then(&mut self, after: After) {
        if self.ed.doc.is_dirty() {
            self.mode = Mode::Ask(Ask::SaveChanges(after));
        } else {
            self.do_after(after);
        }
    }

    fn do_after(&mut self, after: After) {
        match after {
            After::New => {
                self.cancel_search();
                self.set_document(Document::new_empty());
                self.status_msg.clear();
            }
            After::Open => {
                let dir = self
                    .ed
                    .doc
                    .path()
                    .and_then(Path::parent)
                    .map(|d| format!("{}\\", d.display()))
                    .unwrap_or_default();
                self.open_prompt(PromptKind::Open, &dir);
            }
            After::OpenPath(p) => self.open_path(&p),
            After::Exit => self.quit = true,
        }
    }

    fn set_document(&mut self, doc: Document) {
        self.ed.set_document(doc);
        self.top_row = 0;
        self.x_scroll = 0;
        self.relayout();
    }

    fn open_path(&mut self, path: &Path) {
        self.cancel_search();
        let path = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
        let shown = path.display().to_string();
        match Document::open(&path) {
            Ok(doc) => {
                self.set_document(doc);
                self.settings.add_recent(&shown);
                self.status_msg.clear();
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound {
                    self.settings.remove_recent(&shown);
                }
                self.mode = Mode::Message(format!("Couldn't open {shown}.\n\n{}", describe_io_error(&e)));
            }
        }
    }

    /// Saves to the current file, or asks for a name; then does `then`.
    fn save(&mut self, then: Option<After>) {
        match self.ed.doc.path().map(Path::to_path_buf) {
            Some(p) => {
                if self.save_to(&p) {
                    if let Some(a) = then {
                        self.do_after(a);
                    }
                }
            }
            None => self.prompt_save_as(then, None),
        }
    }

    fn prompt_save_as(&mut self, then: Option<After>, text: Option<String>) {
        let text = text.unwrap_or_else(|| self.ed.doc.path().map(|p| p.display().to_string()).unwrap_or_default());
        self.open_prompt(PromptKind::SaveAs(then), &text);
    }

    fn save_to(&mut self, path: &Path) -> bool {
        // A running search holds the file mapping open, which would block replacing the file.
        self.cancel_search();
        let result = self.ed.doc.save_as(path);
        self.ed.clamp();
        self.relayout();
        match result {
            Ok(()) => {
                self.settings.add_recent(&path.display().to_string());
                self.status_msg = "Saved".into();
                true
            }
            Err(e) => {
                self.mode = Mode::Message(format!("Couldn't save {}.\n\n{}", path.display(), describe_io_error(&e)));
                false
            }
        }
    }

    fn ask_key(&mut self, ask: Ask, k: KeyEvent) {
        let key = match k.key {
            Key::Char(c) if !k.ctrl && !k.alt => Some(c.to_ascii_lowercase()),
            Key::Enter => Some('y'),
            Key::Esc => Some('\x1b'),
            _ => None,
        };
        match (ask, key) {
            (Ask::SaveChanges(after), Some('y')) => self.save(Some(after)),
            (Ask::SaveChanges(after), Some('n')) => self.do_after(after),
            (Ask::Replace(p, then), Some('y')) => {
                if self.save_to(&p) {
                    if let Some(a) = then {
                        self.do_after(a);
                    }
                }
            }
            (Ask::Replace(p, then), Some('n')) => self.prompt_save_as(then, Some(p.display().to_string())),
            (_, Some('\x1b')) => {}
            (ask, _) => self.mode = Mode::Ask(ask),
        }
    }

    // ----- Clipboard ----------------------------------------------------------------------------

    fn copy(&mut self) -> bool {
        match self.ed.copy_data(COPY_LIMIT, self.settings.uppercase) {
            Ok(Some((bytes, text))) => {
                if clipboard::set(self.term.hwnd(), &bytes, &text) {
                    true
                } else {
                    self.mode = Mode::Message("Couldn't copy to the clipboard.".into());
                    false
                }
            }
            Ok(None) => false,
            Err(n) => {
                self.mode = Mode::Message(format!(
                    "The selection ({} bytes) is too large to copy. The limit is {} MB.",
                    fe16::util::thousands(n),
                    COPY_LIMIT >> 20
                ));
                false
            }
        }
    }

    fn paste(&mut self) {
        match clipboard::get(self.term.hwnd()) {
            Some(Clip::Bytes(b)) => {
                self.ed.paste_bytes(&b);
                self.after_edit();
            }
            Some(Clip::Text(t)) => self.paste_text(&t),
            None => self.term.beep(),
        }
    }

    fn paste_text(&mut self, t: &str) {
        if self.ed.paste_text(t) {
            self.after_edit();
        } else {
            let enc = self.ed.codec.enc.name();
            self.mode = Mode::Message(format!("The clipboard text has characters that {enc} can't represent."));
        }
    }

    // ----- Prompts ------------------------------------------------------------------------------

    fn open_prompt(&mut self, kind: PromptKind, text: &str) {
        let select = matches!(kind, PromptKind::Goto { .. } | PromptKind::Find { .. });
        self.mode = Mode::Prompt(Prompt { kind, line: LineEdit::new(text, select), error: None, note: None });
        // The prompt takes a row from the view.
        self.relayout();
        self.scroll_into_view(self.ed.caret, false);
    }

    fn show_find(&mut self) {
        let mut spec = self.last_search.clone().unwrap_or_default();
        self.ed.prefill_search(&mut spec);
        self.open_prompt(PromptKind::Find { hex: spec.hex, match_case: spec.match_case }, &spec.text);
    }

    fn prompt_key(&mut self, mut p: Prompt, k: KeyEvent) {
        p.error = None;
        let keep = |app: &mut App, p: Prompt| app.mode = Mode::Prompt(p);
        match (&mut p.kind, k.key) {
            (_, Key::Esc) => {
                if self.search.is_some() {
                    self.cancel_search();
                    self.status_msg = "Search cancelled".into();
                    keep(self, p);
                    return;
                }
                if let PromptKind::Find { hex, match_case } = p.kind {
                    let spec = SearchSpec { text: p.line.text(), hex, match_case };
                    if !spec.text.is_empty() {
                        self.last_search = Some(spec);
                    }
                }
                self.relayout();
            }
            (PromptKind::Open | PromptKind::SaveAs(_), Key::Tab) => {
                let (text, names) = complete_path(&p.line.text());
                match text {
                    Some(t) => p.line.set(&t),
                    None if names.is_empty() => self.term.beep(),
                    None => {}
                }
                p.note = (names.len() > 1).then(|| format!("{} matches: {}", names.len(), names.join("  ")));
                keep(self, p);
            }
            (PromptKind::Goto { hex }, Key::Tab) | (PromptKind::Find { hex, .. }, Key::Tab) => {
                *hex = !*hex;
                keep(self, p);
            }
            (PromptKind::Find { match_case, .. }, Key::Char('c')) if k.alt => {
                *match_case = !*match_case;
                keep(self, p);
            }
            (PromptKind::Find { hex, match_case }, Key::Enter | Key::F(3)) => {
                let spec = SearchSpec { text: p.line.text(), hex: *hex, match_case: *match_case };
                if let Err(e) = self.start_search(spec, !k.shift) {
                    p.error = Some(e);
                }
                keep(self, p);
            }
            (PromptKind::Goto { hex }, Key::Enter) => {
                let hex = *hex;
                match parse_offset(&p.line.text(), hex, self.ed.doc.len(), self.ed.caret) {
                    Ok(pos) => {
                        self.goto_hex = hex;
                        self.relayout();
                        self.select(pos, pos);
                    }
                    Err(e) => {
                        p.error = Some(e);
                        keep(self, p);
                    }
                }
            }
            (PromptKind::Open, Key::Enter) => {
                let path = clean_path(&p.line.text());
                if path.is_empty() {
                    p.error = Some("Enter a file name.".into());
                    keep(self, p);
                } else {
                    self.relayout();
                    self.open_path(Path::new(&path));
                }
            }
            (PromptKind::SaveAs(then), Key::Enter) => {
                let then = then.take();
                let path = clean_path(&p.line.text());
                if path.is_empty() {
                    p.error = Some("Enter a file name.".into());
                    p.kind = PromptKind::SaveAs(then);
                    keep(self, p);
                    return;
                }
                self.relayout();
                let path = std::path::absolute(&path).unwrap_or_else(|_| PathBuf::from(&path));
                let is_current = self.ed.doc.path().is_some_and(|c| c == path);
                if path.exists() && !is_current {
                    self.mode = Mode::Ask(Ask::Replace(path, then));
                } else if self.save_to(&path) {
                    if let Some(a) = then {
                        self.do_after(a);
                    }
                }
            }
            (_, Key::Char('v')) if k.ctrl => {
                let hwnd = self.term.hwnd();
                let text = match clipboard::get(hwnd) {
                    Some(Clip::Text(t)) => Some(t),
                    Some(Clip::Bytes(b)) => Some(match p.kind {
                        PromptKind::Find { hex: true, .. } => hex_string(&b, true),
                        _ => clipboard::get_text(hwnd).unwrap_or_else(|| self.ed.codec.decode_to_string(&b)),
                    }),
                    None => None,
                };
                if let Some(t) = text {
                    p.line.insert(&t);
                }
                keep(self, p);
            }
            _ => {
                p.line.key(&k);
                p.note = None;
                keep(self, p);
            }
        }
    }

    // ----- Search -------------------------------------------------------------------------------

    fn start_search(&mut self, spec: SearchSpec, forward: bool) -> Result<(), String> {
        let pat = spec.pattern(&self.ed.codec)?;
        self.cancel_search();
        self.last_search = Some(spec);
        let start = self.ed.search_start(forward);
        let snap = self.ed.doc.snapshot();
        let progress = Arc::new(AtomicU32::new(u32::MAX));
        let result = Arc::new(Mutex::new(None));
        let (p, r) = (progress.clone(), result.clone());
        let (w1, w2) = (self.term.waker(), self.term.waker());
        let running = search::spawn(
            snap,
            pat,
            start,
            forward,
            move |pct| {
                p.store(pct, Ordering::Relaxed);
                w1.wake();
            },
            move |outcome| {
                *r.lock().unwrap() = Some(outcome);
                w2.wake();
            },
        );
        self.search = Some(ConsoleSearch { running, progress, result });
        self.shown_progress = u32::MAX;
        self.status_msg = "Searching...".into();
        Ok(())
    }

    fn cancel_search(&mut self) {
        if let Some(s) = self.search.take() {
            s.running.cancel();
        }
    }

    fn poll_search(&mut self) {
        let Some(s) = &self.search else { return };
        let done = s.result.lock().unwrap().take();
        match done {
            Some(outcome) => {
                if let Some(s) = self.search.take() {
                    s.running.join();
                }
                self.on_search_done(outcome);
            }
            None => {
                let p = s.progress.load(Ordering::Relaxed);
                if p != self.shown_progress && p != u32::MAX {
                    self.shown_progress = p;
                    self.status_msg = format!("Searching... {p}%");
                }
            }
        }
    }

    fn on_search_done(&mut self, outcome: Outcome) {
        if outcome.cancelled {
            self.status_msg = "Search cancelled".into();
            return;
        }
        match outcome.found {
            Some((pos, len)) if pos + len <= self.ed.doc.len() => {
                self.select(pos, pos + len);
                let wrapped = if outcome.wrapped { " (wrapped around)" } else { "" };
                self.status_msg = format!("Found at 0x{pos:X}{wrapped}");
            }
            _ => {
                self.status_msg = "Not found".into();
                self.term.beep();
            }
        }
    }
}

/// Strips quotes (from pasting or dropping a path) and surrounding spaces.
fn clean_path(s: &str) -> String {
    let t = s.trim();
    let t = t.strip_prefix('"').unwrap_or(t);
    let t = t.strip_suffix('"').unwrap_or(t);
    t.trim().to_string()
}

fn draw_prompt(scr: &mut Screen, y: u16, p: &Prompt, enc: TextEncoding) {
    let w = scr.w;
    scr.fill(0, y, w, NORMAL);
    let (label, hint) = match &p.kind {
        PromptKind::Open => ("Open: ".to_string(), "Tab: complete   Enter: open   Esc: cancel".to_string()),
        PromptKind::SaveAs(_) => ("Save as: ".to_string(), "Tab: complete   Enter: save   Esc: cancel".to_string()),
        PromptKind::Goto { hex } => (
            format!("Go to offset ({}): ", if *hex { "hex" } else { "decimal" }),
            "Tab: hex/decimal   +n/-n: relative   Enter: go   Esc: cancel".to_string(),
        ),
        PromptKind::Find { hex: true, .. } => (
            "Find hex: ".to_string(),
            "?? = any byte   Tab: text   Enter/Shift+Enter: next/previous   Esc: close".to_string(),
        ),
        PromptKind::Find { hex: false, match_case } => (
            format!("Find {} text{}: ", enc.short_name(), if *match_case { ", match case" } else { "" }),
            "Tab: hex   Alt+C: match case   Enter/Shift+Enter: next/previous   Esc: close".to_string(),
        ),
    };
    let x = scr.text(0, y, &label, NORMAL.with(BOLD), w);
    let field_w = (w.saturating_sub(x) as usize).min(60.max(str_width(&p.line.text()) + 1)).max(8);
    let (shown, cursor) = p.line.visible(field_w);
    let field_style = if p.line.is_selected() { NORMAL.with(REVERSE) } else { NORMAL };
    let end = scr.text(x, y, &shown, field_style, w);
    scr.cursor = Some(((x + cursor as u16).min(w - 1), y, CursorShape::Bar));
    let after = end.max(x + cursor as u16 + 1) + 3;
    if let Some(e) = &p.error {
        scr.text(after, y, e, ERROR, w);
    } else {
        let note = p.note.as_deref().unwrap_or(&hint);
        if after as usize + str_width(note) <= w as usize || p.note.is_some() {
            scr.text(after, y, note, DIM, w);
        }
    }
}

/// A centred box with a title, text and a line of key hints.
fn draw_dialog(scr: &mut Screen, title: &str, text: &str, keys: &str) {
    let max_w = scr.w.saturating_sub(4) as usize;
    let mut lines: Vec<String> = Vec::new();
    for para in text.split('\n') {
        lines.extend(wrap(para, max_w.saturating_sub(4).max(10)));
    }
    let inner = lines.iter().map(|l| str_width(l)).chain([str_width(keys), str_width(title) + 2]).max().unwrap_or(10);
    let w = (inner as u16 + 4).min(scr.w);
    let h = (lines.len() as u16 + 4).min(scr.h);
    let b = BoxRect { x: (scr.w - w) / 2, y: (scr.h - h) / 2, w, h };
    menu::draw_box(scr, b, BAR);
    scr.text(b.x + 2, b.y, &format!(" {title} "), BAR.with(BOLD), b.x + b.w - 1);
    for (i, l) in lines.iter().enumerate() {
        let y = b.y + 1 + i as u16;
        if y + 2 >= b.y + b.h {
            break;
        }
        scr.text(b.x + 2, y, l, BAR, b.x + b.w - 2);
    }
    scr.text(b.x + 2, b.y + b.h - 2, keys, Style::new(90, 47, 0), b.x + b.w - 2);
}

/// Word-wraps a paragraph to `width` cells.
fn wrap(s: &str, width: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in s.split(' ') {
        if !line.is_empty() && str_width(&line) + 1 + str_width(word) > width {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    out.push(line);
    out
}

const HELP: &str = "\
Ctrl+O / Ctrl+S / Ctrl+Shift+S   Open / Save / Save As
Ctrl+N / Ctrl+Q                  New / Exit
Ctrl+Z / Ctrl+Y                  Undo / Redo
Ctrl+X / Ctrl+C / Ctrl+V         Cut / Copy / Paste
Del, Backspace                   Delete (Backspace only in insert mode)
Ins                              Insert / overwrite mode
Tab                              Switch between hex and text
Shift+arrows, mouse drag         Select
Ctrl+A                           Select all
Ctrl+F, F3, Shift+F3             Find, find next, find previous
Esc                              Cancel a running search
Ctrl+G                           Go to offset (1A2B, 0x1A2B, +100, -0x10)
Ctrl+Up / Ctrl+Down, wheel       Scroll
F10, Alt                         Menu
F1                               This list";
