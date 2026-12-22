//! The Windows console: input records in, VT sequences out.
//!
//! Input is read with ReadConsoleInputW, which gives full key, mouse and resize events
//! in both Windows Terminal and the classic console. Output is VT text written with
//! WriteConsoleW to the alternate screen buffer. Everything is restored on exit, and
//! also on panic (release builds abort, so Drop alone would not do it).

use crate::screen::Screen;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use windows::core::{w, BOOL};
use windows::Win32::Foundation::{HANDLE, HWND, WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows::Win32::System::Console::*;
use windows::Win32::System::Diagnostics::Debug::MessageBeep;
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject, INFINITE};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    /// A character. With Ctrl or Alt it is the lowercase letter or digit of the key.
    Char(char),
    Enter,
    Esc,
    Tab,
    Backspace,
    Delete,
    Insert,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    F(u8),
    /// Alt pressed and released on its own.
    AltTap,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeyEvent {
    pub key: Key,
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MouseKind {
    LeftDown,
    LeftDrag,
    LeftUp,
    RightDown,
    WheelUp,
    WheelDown,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MouseEvent {
    pub x: i32,
    pub y: i32,
    pub kind: MouseKind,
    pub shift: bool,
}

#[derive(Clone, Debug)]
pub enum Event {
    Key(KeyEvent),
    /// Text that arrived as a burst of characters: the terminal pasting.
    Paste(String),
    Mouse(MouseEvent),
    Resize,
    /// Another thread called `Waker::wake`.
    Wake,
}

/// Wakes the event loop from another thread.
#[derive(Clone)]
pub struct Waker(isize);

impl Waker {
    pub fn wake(&self) {
        unsafe {
            let _ = SetEvent(HANDLE(self.0 as *mut _));
        }
    }
}

// The original console modes, for restoring from the panic hook.
static ACTIVE: AtomicBool = AtomicBool::new(false);
static IN_MODE: AtomicU32 = AtomicU32::new(0);
static OUT_MODE: AtomicU32 = AtomicU32::new(0);

const ENTER_SEQ: &str = "\x1b[?1049h\x1b[?7l\x1b[?25l\x1b[H\x1b[2J";
const LEAVE_SEQ: &str = "\x1b[0m\x1b[0 q\x1b[?25h\x1b[?7h\x1b[?1049l";
/// How long to wait for the rest of a paste that arrives in pieces.
const PASTE_GAP_MS: u32 = 15;

pub struct Term {
    input: HANDLE,
    output: HANDLE,
    wake: HANDLE,
    hwnd: HWND,
    pending: VecDeque<Event>,
    buttons: u32,
    alt_alone: bool,
    high: Option<u16>,
    prev: Option<Screen>,
    title: String,
}

impl Term {
    pub fn new() -> Result<Term, String> {
        unsafe {
            let input = GetStdHandle(STD_INPUT_HANDLE).map_err(|e| e.message())?;
            let output = GetStdHandle(STD_OUTPUT_HANDLE).map_err(|e| e.message())?;
            let (mut in_mode, mut out_mode) = (CONSOLE_MODE(0), CONSOLE_MODE(0));
            if GetConsoleMode(input, &mut in_mode).is_err() || GetConsoleMode(output, &mut out_mode).is_err() {
                return Err("fe16c needs a console. Run it in Windows Terminal or a console window, \
                            without redirecting its input or output."
                    .into());
            }
            let vt = out_mode | ENABLE_PROCESSED_OUTPUT | ENABLE_VIRTUAL_TERMINAL_PROCESSING | DISABLE_NEWLINE_AUTO_RETURN;
            if SetConsoleMode(output, vt).is_err() {
                return Err("This console doesn't support VT sequences (Windows 10 or later is needed).".into());
            }
            IN_MODE.store(in_mode.0, Ordering::Relaxed);
            OUT_MODE.store(out_mode.0, Ordering::Relaxed);
            ACTIVE.store(true, Ordering::Relaxed);
            // No line input, echo, Ctrl+C processing or Quick Edit: keys and mouse come to us.
            let _ = SetConsoleMode(input, ENABLE_EXTENDED_FLAGS | ENABLE_WINDOW_INPUT | ENABLE_MOUSE_INPUT);
            let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);

            let prev_hook = std::panic::take_hook();
            std::panic::set_hook(Box::new(move |info| {
                restore();
                prev_hook(info);
            }));

            let wake = CreateEventW(None, false, false, None).map_err(|e| e.message())?;
            // A message-only window to own the clipboard.
            let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("STATIC"), w!("fe16c"), WINDOW_STYLE(0), 0, 0, 0, 0, Some(HWND_MESSAGE), None, None, None)
                .unwrap_or_default();

            let t = Term {
                input,
                output,
                wake,
                hwnd,
                pending: VecDeque::new(),
                buttons: 0,
                alt_alone: false,
                high: None,
                prev: None,
                title: String::new(),
            };
            t.write(ENTER_SEQ);
            Ok(t)
        }
    }

    /// The window that owns the clipboard for us.
    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn waker(&self) -> Waker {
        Waker(self.wake.0 as isize)
    }

    /// Visible size in cells.
    pub fn size(&self) -> (u16, u16) {
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        if unsafe { GetConsoleScreenBufferInfo(self.output, &mut info) }.is_err() {
            return (80, 25);
        }
        let r = info.srWindow;
        (((r.Right - r.Left + 1).max(1)) as u16, ((r.Bottom - r.Top + 1).max(1)) as u16)
    }

    fn window_top(&self) -> i32 {
        let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
        if unsafe { GetConsoleScreenBufferInfo(self.output, &mut info) }.is_err() {
            return 0;
        }
        info.srWindow.Top as i32
    }

    pub fn beep(&self) {
        unsafe {
            let _ = MessageBeep(MB_OK);
        }
    }

    pub fn set_title(&mut self, title: &str) {
        if title != self.title {
            let clean: String = title.chars().filter(|c| !c.is_control()).collect();
            self.write(&format!("\x1b]0;{clean}\x07"));
            self.title = title.to_string();
        }
    }

    /// Draws a frame, sending only the rows that changed since the last one.
    pub fn present(&mut self, scr: Screen) {
        let prev = self.prev.take().filter(|p| p.w == scr.w && p.h == scr.h);
        let mut out = String::with_capacity(scr.w as usize * scr.h as usize * 2);
        scr.render(prev.as_ref(), &mut out);
        self.write(&out);
        self.prev = Some(scr);
    }

    /// Forces the next frame to be drawn in full.
    pub fn invalidate(&mut self) {
        self.prev = None;
    }

    fn write(&self, s: &str) {
        let units: Vec<u16> = s.encode_utf16().collect();
        let mut rest = &units[..];
        while !rest.is_empty() {
            let mut n = rest.len().min(16 * 1024);
            if n < rest.len() && (0xD800..0xDC00).contains(&rest[n - 1]) {
                n -= 1; // keep surrogate pairs together
            }
            let mut written = 0u32;
            if unsafe { WriteConsoleW(self.output, &rest[..n], Some(&mut written), None) }.is_err() || written == 0 {
                return;
            }
            rest = &rest[(written as usize).min(n)..];
        }
    }

    /// Waits for the next event. `timeout_ms` None waits forever; Some returns None
    /// when nothing happened in time.
    pub fn next_event(&mut self, timeout_ms: Option<u32>) -> Option<Event> {
        loop {
            if let Some(e) = self.pending.pop_front() {
                return Some(e);
            }
            let handles = [self.input, self.wake];
            let r = unsafe { MsgWaitForMultipleObjects(Some(&handles), false, timeout_ms.unwrap_or(INFINITE), QS_ALLINPUT) };
            if r == WAIT_OBJECT_0 {
                self.read_input();
            } else if r.0 == WAIT_OBJECT_0.0 + 1 {
                return Some(Event::Wake);
            } else if r.0 == WAIT_OBJECT_0.0 + 2 {
                pump_messages();
            } else if r == WAIT_TIMEOUT {
                return None;
            } else {
                // The console is gone; don't spin.
                std::thread::sleep(std::time::Duration::from_millis(50));
                return None;
            }
        }
    }

    fn read_records(&self) -> Vec<INPUT_RECORD> {
        let mut n = 0u32;
        if unsafe { GetNumberOfConsoleInputEvents(self.input, &mut n) }.is_err() || n == 0 {
            return Vec::new();
        }
        let mut buf = vec![INPUT_RECORD::default(); n.min(512) as usize];
        let mut got = 0u32;
        if unsafe { ReadConsoleInputW(self.input, &mut buf, &mut got) }.is_err() {
            return Vec::new();
        }
        buf.truncate(got as usize);
        buf
    }

    /// Reads what is available and turns it into events. Runs of plain characters
    /// (more than one in a single read) are a paste and become one Paste event.
    fn read_input(&mut self) {
        let mut run: Vec<KeyEvent> = Vec::new();
        let mut records = self.read_records();
        loop {
            for rec in &records {
                match rec.EventType as u32 {
                    KEY_EVENT => {
                        let k = unsafe { rec.Event.KeyEvent };
                        for ev in self.translate_key(&k) {
                            if is_paste_char(&ev) {
                                run.push(ev);
                            } else {
                                self.flush_run(&mut run);
                                self.pending.push_back(Event::Key(ev));
                            }
                        }
                    }
                    MOUSE_EVENT => {
                        let m = unsafe { rec.Event.MouseEvent };
                        if let Some(ev) = self.translate_mouse(&m) {
                            self.flush_run(&mut run);
                            self.pending.push_back(Event::Mouse(ev));
                        }
                    }
                    WINDOW_BUFFER_SIZE_EVENT => {
                        self.flush_run(&mut run);
                        self.prev = None;
                        self.pending.push_back(Event::Resize);
                    }
                    _ => {}
                }
            }
            // A paste can arrive in several reads; wait briefly for the rest of it.
            if run.is_empty() || unsafe { WaitForSingleObject(self.input, PASTE_GAP_MS) } != WAIT_OBJECT_0 {
                break;
            }
            records = self.read_records();
        }
        self.flush_run(&mut run);
    }

    fn flush_run(&mut self, run: &mut Vec<KeyEvent>) {
        if run.len() > 1 {
            let text: String = run
                .iter()
                .map(|e| match e.key {
                    Key::Char(c) => c,
                    Key::Enter => '\n',
                    _ => '\t',
                })
                .collect();
            self.pending.push_back(Event::Paste(text));
        } else if let Some(&e) = run.first() {
            self.pending.push_back(Event::Key(e));
        }
        run.clear();
    }

    fn translate_key(&mut self, k: &KEY_EVENT_RECORD) -> Vec<KeyEvent> {
        let st = k.dwControlKeyState;
        let ctrl = st & (LEFT_CTRL_PRESSED | RIGHT_CTRL_PRESSED) != 0;
        let alt = st & (LEFT_ALT_PRESSED | RIGHT_ALT_PRESSED) != 0;
        let shift = st & SHIFT_PRESSED != 0;
        let vk = VIRTUAL_KEY(k.wVirtualKeyCode);
        let down = k.bKeyDown.as_bool();

        if vk == VK_MENU {
            if down {
                self.alt_alone = true;
            } else if std::mem::take(&mut self.alt_alone) {
                return vec![KeyEvent { key: Key::AltTap, ctrl: false, alt: false, shift: false }];
            }
            return Vec::new();
        }
        if !down || matches!(vk, VK_SHIFT | VK_CONTROL | VK_CAPITAL | VK_LWIN | VK_RWIN) {
            return Vec::new();
        }
        self.alt_alone = false;

        let special = match vk {
            VK_RETURN => Some(Key::Enter),
            VK_ESCAPE => Some(Key::Esc),
            VK_TAB => Some(Key::Tab),
            VK_BACK => Some(Key::Backspace),
            VK_DELETE => Some(Key::Delete),
            VK_INSERT => Some(Key::Insert),
            VK_LEFT => Some(Key::Left),
            VK_RIGHT => Some(Key::Right),
            VK_UP => Some(Key::Up),
            VK_DOWN => Some(Key::Down),
            VK_HOME => Some(Key::Home),
            VK_END => Some(Key::End),
            VK_PRIOR => Some(Key::PageUp),
            VK_NEXT => Some(Key::PageDown),
            v if (VK_F1.0..=VK_F12.0).contains(&v.0) => Some(Key::F((v.0 - VK_F1.0 + 1) as u8)),
            _ => None,
        };
        let unit = unsafe { k.uChar.UnicodeChar };
        let ev = if let Some(key) = special {
            KeyEvent { key, ctrl, alt, shift }
        } else if ctrl != alt {
            // Ctrl+key or Alt+key: report the key, not the character it makes.
            let c = vk.0 as u8 as char;
            if c.is_ascii_uppercase() || c.is_ascii_digit() {
                KeyEvent { key: Key::Char(c.to_ascii_lowercase()), ctrl, alt, shift }
            } else {
                return Vec::new();
            }
        } else {
            // Plain, Shift or AltGr (Ctrl+Alt) characters.
            if (0xD800..0xDC00).contains(&unit) {
                self.high = Some(unit);
                return Vec::new();
            }
            let c = if (0xDC00..0xE000).contains(&unit) {
                match self.high.take().and_then(|hi| char::decode_utf16([hi, unit]).next()?.ok()) {
                    Some(c) => c,
                    None => return Vec::new(),
                }
            } else {
                self.high = None;
                match char::from_u32(unit as u32) {
                    Some(c) if !c.is_control() => c,
                    _ => return Vec::new(),
                }
            };
            KeyEvent { key: Key::Char(c), ctrl: false, alt: false, shift }
        };
        vec![ev; k.wRepeatCount.max(1) as usize]
    }

    fn translate_mouse(&mut self, m: &MOUSE_EVENT_RECORD) -> Option<MouseEvent> {
        let x = m.dwMousePosition.X as i32;
        let y = m.dwMousePosition.Y as i32 - self.window_top();
        let shift = m.dwControlKeyState & SHIFT_PRESSED != 0;
        let ev = |kind| Some(MouseEvent { x, y, kind, shift });
        if m.dwEventFlags & MOUSE_WHEELED != 0 {
            let delta = (m.dwButtonState >> 16) as i16;
            return ev(if delta > 0 { MouseKind::WheelUp } else { MouseKind::WheelDown });
        }
        if m.dwEventFlags & MOUSE_HWHEELED != 0 {
            return None;
        }
        let before = self.buttons;
        let now = m.dwButtonState;
        self.buttons = now;
        let left = FROM_LEFT_1ST_BUTTON_PRESSED;
        let right = RIGHTMOST_BUTTON_PRESSED;
        if now & left != 0 && before & left == 0 {
            ev(MouseKind::LeftDown)
        } else if now & left == 0 && before & left != 0 {
            ev(MouseKind::LeftUp)
        } else if now & left != 0 && m.dwEventFlags & MOUSE_MOVED != 0 {
            ev(MouseKind::LeftDrag)
        } else if now & right != 0 && before & right == 0 {
            ev(MouseKind::RightDown)
        } else {
            None
        }
    }
}

impl Drop for Term {
    fn drop(&mut self) {
        restore();
        unsafe {
            if !self.hwnd.is_invalid() {
                let _ = DestroyWindow(self.hwnd);
            }
            let _ = windows::Win32::Foundation::CloseHandle(self.wake);
        }
    }
}

fn is_paste_char(e: &KeyEvent) -> bool {
    !e.ctrl && !e.alt && matches!(e.key, Key::Char(_) | Key::Enter | Key::Tab)
}

fn pump_messages() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// Leaves the alternate screen and restores the console modes. Safe to call twice.
fn restore() {
    if !ACTIVE.swap(false, Ordering::Relaxed) {
        return;
    }
    unsafe {
        if let Ok(out) = GetStdHandle(STD_OUTPUT_HANDLE) {
            let units: Vec<u16> = LEAVE_SEQ.encode_utf16().collect();
            let _ = WriteConsoleW(out, &units, None, None);
            let _ = SetConsoleMode(out, CONSOLE_MODE(OUT_MODE.load(Ordering::Relaxed)));
        }
        if let Ok(inp) = GetStdHandle(STD_INPUT_HANDLE) {
            let _ = SetConsoleMode(inp, CONSOLE_MODE(IN_MODE.load(Ordering::Relaxed)));
        }
    }
}

/// Ctrl+C arrives as a key (processed input is off); ignore Ctrl+Break too.
unsafe extern "system" fn ctrl_handler(kind: u32) -> BOOL {
    BOOL::from(kind == CTRL_C_EVENT || kind == CTRL_BREAK_EVENT)
}
