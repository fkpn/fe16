//! A one-line text field for prompts, and file name completion.

use crate::screen::{char_width, str_width};
use crate::term::{Key, KeyEvent};
use std::path::Path;

pub struct LineEdit {
    chars: Vec<char>,
    cur: usize,
    /// The whole text is selected: typing replaces it, moving the cursor keeps it.
    selected: bool,
}

impl LineEdit {
    pub fn new(text: &str, selected: bool) -> Self {
        let chars: Vec<char> = text.chars().collect();
        let cur = chars.len();
        LineEdit { chars, cur, selected: selected && cur > 0 }
    }

    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }

    pub fn is_selected(&self) -> bool {
        self.selected
    }

    pub fn set(&mut self, text: &str) {
        *self = LineEdit::new(text, false);
    }

    /// Inserts text at the cursor (only its first line).
    pub fn insert(&mut self, s: &str) {
        if self.selected {
            self.chars.clear();
            self.cur = 0;
            self.selected = false;
        }
        let line = s.split(['\r', '\n']).next().unwrap_or("");
        for c in line.chars().filter(|c| !c.is_control()) {
            self.chars.insert(self.cur, c);
            self.cur += 1;
        }
    }

    /// Handles editing keys; false if the key isn't one.
    pub fn key(&mut self, k: &KeyEvent) -> bool {
        if k.alt {
            return false;
        }
        let n = self.chars.len();
        match k.key {
            Key::Char(c) if !k.ctrl => self.insert(c.encode_utf8(&mut [0; 4])),
            Key::Left => self.cur = if k.ctrl { self.word_left() } else { self.cur.saturating_sub(1) },
            Key::Right => self.cur = if k.ctrl { self.word_right() } else { (self.cur + 1).min(n) },
            Key::Home => self.cur = 0,
            Key::End => self.cur = n,
            Key::Backspace | Key::Delete if self.selected => {
                self.chars.clear();
                self.cur = 0;
            }
            Key::Backspace => {
                let from = if k.ctrl { self.word_left() } else { self.cur.saturating_sub(1) };
                self.chars.drain(from..self.cur);
                self.cur = from;
            }
            Key::Delete => {
                let to = if k.ctrl { self.word_right() } else { (self.cur + 1).min(n) };
                self.chars.drain(self.cur..to);
            }
            _ => return false,
        }
        self.selected = false;
        true
    }

    fn word_left(&self) -> usize {
        let mut i = self.cur;
        while i > 0 && !is_word(self.chars[i - 1]) {
            i -= 1;
        }
        while i > 0 && is_word(self.chars[i - 1]) {
            i -= 1;
        }
        i
    }

    fn word_right(&self) -> usize {
        let n = self.chars.len();
        let mut i = self.cur;
        while i < n && is_word(self.chars[i]) {
            i += 1;
        }
        while i < n && !is_word(self.chars[i]) {
            i += 1;
        }
        i
    }

    /// The part of the text to show in `width` cells and the cursor's cell within it.
    pub fn visible(&self, width: usize) -> (String, usize) {
        let width = width.max(2);
        let before: usize = self.chars[..self.cur].iter().map(|&c| char_width(c)).sum();
        // Scroll so the cursor (and the cell it sits on) stays visible.
        let mut skip = 0;
        let mut skipped = 0;
        while before - skipped >= width {
            skipped += char_width(self.chars[skip]);
            skip += 1;
        }
        let mut s = String::new();
        let mut used = 0;
        for &c in &self.chars[skip..] {
            let w = char_width(c);
            if used + w > width {
                break;
            }
            s.push(c);
            used += w;
        }
        debug_assert!(str_width(&s) <= width);
        (s, before - skipped)
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Completes the file name at the end of `input`. Returns the new text, if it could
/// be extended, and the names that match.
pub fn complete_path(input: &str) -> (Option<String>, Vec<String>) {
    let unquoted = input.strip_prefix('"').unwrap_or(input);
    let split = unquoted.rfind(['\\', '/']).map(|i| i + 1).or_else(|| drive_prefix(unquoted)).unwrap_or(0);
    let (dir, prefix) = unquoted.split_at(split);
    let read_from = if dir.is_empty() { Path::new(".") } else { Path::new(dir) };
    let Ok(entries) = std::fs::read_dir(read_from) else { return (None, Vec::new()) };
    let lower = prefix.to_lowercase();
    let mut matches: Vec<(String, bool)> = entries
        .filter_map(|e| e.ok())
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
            name.to_lowercase().starts_with(&lower).then_some((name, is_dir))
        })
        .collect();
    matches.sort_by_key(|m| m.0.to_lowercase());
    let names: Vec<String> = matches.iter().map(|(n, d)| if *d { format!("{n}\\") } else { n.clone() }).collect();
    let completed = match matches.as_slice() {
        [] => None,
        [(name, is_dir)] => Some(format!("{dir}{name}{}", if *is_dir { "\\" } else { "" })),
        [(first, _), rest @ ..] => {
            // The longest prefix all names share, ignoring case.
            let mut common: Vec<char> = first.chars().collect();
            for (name, _) in rest {
                let n = common
                    .iter()
                    .zip(name.chars())
                    .take_while(|(a, b)| a.to_lowercase().eq(b.to_lowercase()))
                    .count();
                common.truncate(n);
            }
            (common.len() > prefix.chars().count()).then(|| format!("{dir}{}", common.iter().collect::<String>()))
        }
    };
    (completed, names)
}

/// "C:" without a separator names the current folder of that drive.
fn drive_prefix(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    (b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic()).then_some(2)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(k: Key) -> KeyEvent {
        KeyEvent { key: k, ctrl: false, alt: false, shift: false }
    }

    #[test]
    fn editing() {
        let mut e = LineEdit::new("hello", true);
        e.key(&key(Key::Char('x')));
        assert_eq!(e.text(), "x", "typing replaces a selected text");
        e.insert("yz\nignored");
        e.key(&key(Key::Left));
        e.key(&key(Key::Backspace));
        assert_eq!(e.text(), "xz");
        let mut e = LineEdit::new("one two", true);
        e.key(&key(Key::End));
        e.key(&KeyEvent { ctrl: true, ..key(Key::Backspace) });
        assert_eq!(e.text(), "one ");
    }

    #[test]
    fn scrolling_keeps_the_cursor_visible() {
        let e = LineEdit::new("abcdefghij", false);
        assert_eq!(e.visible(4), ("hij".to_string(), 3));
        let e = LineEdit::new("ab", false);
        assert_eq!(e.visible(10), ("ab".to_string(), 2));
    }

    #[test]
    fn completion() {
        let dir = std::env::temp_dir().join(format!("fe16c-complete-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("data-one.bin"), b"").unwrap();
        std::fs::write(dir.join("Data-two.bin"), b"").unwrap();
        let base = format!("{}\\", dir.display());
        let (text, names) = complete_path(&format!("{base}da"));
        assert_eq!(text, Some(format!("{base}data-")));
        assert_eq!(names.len(), 2);
        assert_eq!(complete_path(&format!("{base}su")).0, Some(format!("{base}sub\\")));
        assert_eq!(complete_path(&format!("{base}zz")), (None, vec![]));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
