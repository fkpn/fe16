//! Menus: the menu bar, its drop-downs and submenus, and the right-click menu.

use crate::screen::{str_width, Screen, Style, UNDERLINE};
use fe16::encoding::TextEncoding;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cmd {
    New,
    Open,
    Save,
    SaveAs,
    Recent(usize),
    ClearRecent,
    Exit,
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
    Find,
    FindNext,
    FindPrev,
    Goto,
    InsertMode,
    BytesPerRow(u32),
    Group(u32),
    Encoding(TextEncoding),
    TextPane,
    StatusBar,
    HexOffsets,
    Uppercase,
    Keys,
    About,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    None,
    Check(bool),
    Radio(bool),
}

pub struct Item {
    /// "&" marks the access key. Empty for a separator.
    pub label: String,
    pub keys: &'static str,
    pub cmd: Option<Cmd>,
    pub enabled: bool,
    pub mark: Mark,
    pub sub: Vec<Item>,
}

impl Item {
    pub fn new(label: &str, keys: &'static str, cmd: Cmd) -> Item {
        Item { label: label.into(), keys, cmd: Some(cmd), enabled: true, mark: Mark::None, sub: Vec::new() }
    }

    pub fn sep() -> Item {
        Item { label: String::new(), keys: "", cmd: None, enabled: false, mark: Mark::None, sub: Vec::new() }
    }

    pub fn submenu(label: &str, sub: Vec<Item>) -> Item {
        Item { label: label.into(), keys: "", cmd: None, enabled: true, mark: Mark::None, sub }
    }

    pub fn enabled(mut self, on: bool) -> Item {
        self.enabled = on;
        self
    }

    pub fn check(mut self, on: bool) -> Item {
        self.mark = Mark::Check(on);
        self
    }

    pub fn radio(mut self, on: bool) -> Item {
        self.mark = Mark::Radio(on);
        self
    }

    pub fn is_sep(&self) -> bool {
        self.label.is_empty()
    }

    fn access_key(&self) -> Option<char> {
        access_key(&self.label)
    }
}

pub struct Menu {
    pub label: &'static str,
    pub items: Vec<Item>,
}

/// The letter after '&', lowercased.
pub fn access_key(label: &str) -> Option<char> {
    let i = label.find('&')?;
    label[i + 1..].chars().next().map(|c| c.to_ascii_lowercase())
}

/// Draws a label, underlining its access key.
fn draw_label(scr: &mut Screen, x: u16, y: u16, label: &str, style: Style, end: u16) -> u16 {
    let mut x = x;
    let mut next_underlined = false;
    for ch in label.chars() {
        if ch == '&' && !next_underlined {
            next_underlined = true;
            continue;
        }
        let st = if next_underlined { style.with(UNDERLINE) } else { style };
        next_underlined = false;
        if x >= end {
            break;
        }
        x += scr.put(x, y, ch, st);
    }
    x
}

fn label_width(label: &str) -> usize {
    str_width(&label.replacen('&', "", 1))
}

pub const BAR: Style = Style::new(30, 47, 0);
pub const BAR_SELECTED: Style = Style::new(97, 44, 0);
const DISABLED: Style = Style::new(90, 47, 0);

/// Left edge of each menu-bar title.
pub fn bar_positions(menus: &[Menu]) -> Vec<(u16, u16)> {
    let mut x = 1u16;
    menus
        .iter()
        .map(|m| {
            let w = label_width(m.label) as u16 + 2;
            let r = (x, w);
            x += w;
            r
        })
        .collect()
}

pub fn draw_bar(scr: &mut Screen, menus: &[Menu], open: Option<usize>) {
    scr.fill(0, 0, scr.w, BAR);
    for (i, (m, (x, w))) in menus.iter().zip(bar_positions(menus)).enumerate() {
        let st = if open == Some(i) { BAR_SELECTED } else { BAR };
        scr.fill(x, 0, w, st);
        draw_label(scr, x + 1, 0, m.label, st, scr.w);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Root {
    Bar(usize),
    /// A pop-up menu at a screen position.
    Context(u16, u16),
}

/// Which menus are open: `sel[0]` is the selected item of the first drop-down,
/// `sel[1]` of its open submenu, and so on.
pub struct MenuState {
    pub root: Root,
    pub sel: Vec<usize>,
}

#[derive(Clone, Copy, Debug)]
pub struct BoxRect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

pub enum Action {
    None,
    Close,
    Run(Cmd),
    /// Switch to another menu-bar menu.
    Switch(usize),
}

impl MenuState {
    pub fn new(root: Root, items: &[Item]) -> Self {
        MenuState { root, sel: vec![first_selectable(items)] }
    }

    /// The item lists of the open levels, outermost first.
    fn levels<'a>(&self, root_items: &'a [Item]) -> Vec<&'a [Item]> {
        let mut out = vec![root_items];
        for (depth, &i) in self.sel.iter().enumerate() {
            if depth + 1 >= self.sel.len() {
                break;
            }
            match out[depth].get(i) {
                Some(item) if !item.sub.is_empty() => out.push(&item.sub),
                _ => break,
            }
        }
        out
    }

    /// Screen rectangles of the open boxes, outermost first.
    pub fn boxes(&self, root_items: &[Item], bar: &[(u16, u16)], sw: u16, sh: u16) -> Vec<BoxRect> {
        let mut out: Vec<BoxRect> = Vec::new();
        for (depth, items) in self.levels(root_items).into_iter().enumerate() {
            let inner = items
                .iter()
                .map(|it| 4 + label_width(&it.label) + if it.keys.is_empty() { 0 } else { 3 + str_width(it.keys) } + 2)
                .max()
                .unwrap_or(10)
                .max(12) as u16;
            let w = (inner + 2).min(sw);
            let h = (items.len() as u16 + 2).min(sh);
            let (mut x, mut y) = match (depth, self.root) {
                (0, Root::Bar(i)) => (bar.get(i).map_or(0, |b| b.0), 1),
                (0, Root::Context(x, y)) => (x, y),
                _ => {
                    let p = out[depth - 1];
                    let right = p.x + p.w - 1;
                    let x = if right + w <= sw { right } else { p.x.saturating_sub(w - 1) };
                    (x, p.y + 1 + self.sel[depth - 1] as u16)
                }
            };
            if x + w > sw {
                x = sw - w;
            }
            if y + h > sh {
                y = sh.saturating_sub(h);
            }
            out.push(BoxRect { x, y, w, h });
        }
        out
    }

    pub fn draw(&self, scr: &mut Screen, root_items: &[Item], bar: &[(u16, u16)]) {
        let boxes = self.boxes(root_items, bar, scr.w, scr.h);
        for (depth, (items, b)) in self.levels(root_items).into_iter().zip(boxes).enumerate() {
            draw_box(scr, b, BAR);
            let sel = self.sel.get(depth).copied();
            for (i, it) in items.iter().enumerate() {
                let y = b.y + 1 + i as u16;
                if y + 1 >= b.y + b.h {
                    break;
                }
                if it.is_sep() {
                    scr.put(b.x, y, '├', BAR);
                    for x in b.x + 1..b.x + b.w - 1 {
                        scr.put(x, y, '─', BAR);
                    }
                    scr.put(b.x + b.w - 1, y, '┤', BAR);
                    continue;
                }
                let st = if sel == Some(i) {
                    BAR_SELECTED
                } else if it.enabled {
                    BAR
                } else {
                    DISABLED
                };
                let (x0, x1) = (b.x + 1, b.x + b.w - 1);
                scr.fill(x0, y, x1 - x0, st);
                let mark = match it.mark {
                    Mark::Check(true) => '✓',
                    Mark::Radio(true) => '•',
                    _ => ' ',
                };
                scr.put(x0 + 1, y, mark, st);
                draw_label(scr, x0 + 3, y, &it.label, st, x1);
                if !it.sub.is_empty() {
                    scr.put(x1 - 2, y, '›', st);
                } else if !it.keys.is_empty() {
                    let kx = (x1 - 1).saturating_sub(str_width(it.keys) as u16);
                    scr.text(kx, y, it.keys, st, x1);
                }
            }
        }
    }

    /// The items of the innermost open level.
    fn current<'a>(&self, root_items: &'a [Item]) -> &'a [Item] {
        self.levels(root_items).pop().unwrap_or(root_items)
    }

    fn sel_mut(&mut self) -> &mut usize {
        self.sel.last_mut().expect("a menu level is open")
    }

    pub fn up_down(&mut self, root_items: &[Item], down: bool) {
        let items = self.current(root_items);
        let n = items.len();
        if n == 0 {
            return;
        }
        let mut i = *self.sel_mut();
        for _ in 0..n {
            i = if down { (i + 1) % n } else { (i + n - 1) % n };
            if !items[i].is_sep() {
                break;
            }
        }
        *self.sel_mut() = i;
    }

    /// Right: opens a submenu, or moves to the next menu-bar menu.
    pub fn right(&mut self, root_items: &[Item], menus: usize) -> Action {
        let items = self.current(root_items);
        if let Some(it) = items.get(*self.sel.last().unwrap_or(&0)) {
            if !it.sub.is_empty() && it.enabled {
                self.sel.push(first_selectable(&it.sub));
                return Action::None;
            }
        }
        match self.root {
            Root::Bar(i) => Action::Switch((i + 1) % menus),
            Root::Context(..) => Action::None,
        }
    }

    /// Left: closes a submenu, or moves to the previous menu-bar menu.
    pub fn left(&mut self, menus: usize) -> Action {
        if self.sel.len() > 1 {
            self.sel.pop();
            return Action::None;
        }
        match self.root {
            Root::Bar(i) => Action::Switch((i + menus - 1) % menus),
            Root::Context(..) => Action::None,
        }
    }

    pub fn escape(&mut self) -> Action {
        if self.sel.len() > 1 {
            self.sel.pop();
            Action::None
        } else {
            Action::Close
        }
    }

    /// Enter: runs the selected item or opens its submenu.
    pub fn activate(&mut self, root_items: &[Item]) -> Action {
        let items = self.current(root_items);
        let Some(it) = items.get(*self.sel.last().unwrap_or(&0)) else { return Action::None };
        if !it.enabled {
            return Action::None;
        }
        if !it.sub.is_empty() {
            self.sel.push(first_selectable(&it.sub));
            return Action::None;
        }
        it.cmd.map_or(Action::None, Action::Run)
    }

    /// A letter: runs the item with that access key in the innermost menu. If several
    /// items share it, moves to the next of them instead, as Windows menus do.
    pub fn access(&mut self, root_items: &[Item], c: char) -> Action {
        let c = c.to_ascii_lowercase();
        let items = self.current(root_items);
        let hits: Vec<usize> = (0..items.len()).filter(|&i| items[i].access_key() == Some(c)).collect();
        match hits.as_slice() {
            [] => Action::None,
            [i] => {
                *self.sel_mut() = *i;
                self.activate(root_items)
            }
            _ => {
                let cur = *self.sel_mut();
                *self.sel_mut() = hits.iter().copied().find(|&i| i > cur).unwrap_or(hits[0]);
                Action::None
            }
        }
    }

    /// A click: runs the item under it or opens its submenu; None if outside every box.
    pub fn click(&mut self, root_items: &[Item], bar: &[(u16, u16)], sw: u16, sh: u16, x: u16, y: u16) -> Option<Action> {
        let boxes = self.boxes(root_items, bar, sw, sh);
        // Innermost box first, as it is drawn on top.
        for depth in (0..boxes.len()).rev() {
            let b = boxes[depth];
            if x >= b.x && x < b.x + b.w && y >= b.y && y < b.y + b.h {
                if y == b.y || y + 1 == b.y + b.h {
                    return Some(Action::None);
                }
                let i = (y - b.y - 1) as usize;
                self.sel.truncate(depth + 1);
                let items = self.current(root_items);
                if items.get(i).is_none_or(Item::is_sep) {
                    return Some(Action::None);
                }
                self.sel[depth] = i;
                return Some(self.activate(root_items));
            }
        }
        None
    }
}

fn first_selectable(items: &[Item]) -> usize {
    items.iter().position(|it| !it.is_sep()).unwrap_or(0)
}

/// A framed box filled with `style`.
pub fn draw_box(scr: &mut Screen, b: BoxRect, style: Style) {
    if b.w < 2 || b.h < 2 {
        return;
    }
    let (x1, y1) = (b.x + b.w - 1, b.y + b.h - 1);
    for y in b.y..=y1 {
        scr.fill(b.x, y, b.w, style);
    }
    for x in b.x + 1..x1 {
        scr.put(x, b.y, '─', style);
        scr.put(x, y1, '─', style);
    }
    for y in b.y + 1..y1 {
        scr.put(b.x, y, '│', style);
        scr.put(x1, y, '│', style);
    }
    scr.put(b.x, b.y, '┌', style);
    scr.put(x1, b.y, '┐', style);
    scr.put(b.x, y1, '└', style);
    scr.put(x1, y1, '┘', style);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items() -> Vec<Item> {
        vec![
            Item::new("&Open", "Ctrl+O", Cmd::Open),
            Item::sep(),
            Item::submenu("&Bytes", vec![Item::new("&8", "", Cmd::BytesPerRow(8)), Item::new("1&6", "", Cmd::BytesPerRow(16))]),
            Item::new("&Save", "", Cmd::Save).enabled(false),
        ]
    }

    #[test]
    fn navigation_skips_separators_and_opens_submenus() {
        let it = items();
        let mut m = MenuState::new(Root::Bar(0), &it);
        m.up_down(&it, true);
        assert_eq!(m.sel, vec![2]);
        assert!(matches!(m.right(&it, 4), Action::None));
        assert_eq!(m.sel, vec![2, 0]);
        assert!(matches!(m.access(&it, '6'), Action::Run(Cmd::BytesPerRow(16))));
        assert!(matches!(m.left(4), Action::None));
        assert!(matches!(m.left(4), Action::Switch(3)));
        assert!(matches!(m.access(&it, 's'), Action::None), "disabled");
    }

    #[test]
    fn shared_access_keys_cycle() {
        let it = vec![Item::new("&Latin-1", "", Cmd::Save), Item::new("UTF-16 &LE", "", Cmd::Open)];
        let mut m = MenuState::new(Root::Bar(0), &it);
        assert!(matches!(m.access(&it, 'l'), Action::None));
        assert_eq!(m.sel, vec![1]);
        assert!(matches!(m.access(&it, 'l'), Action::None));
        assert_eq!(m.sel, vec![0]);
        assert!(matches!(m.activate(&it), Action::Run(Cmd::Save)));
    }

    #[test]
    fn clicks() {
        let it = items();
        let mut m = MenuState::new(Root::Context(5, 5), &it);
        assert!(m.click(&it, &[], 80, 25, 0, 0).is_none());
        assert!(matches!(m.click(&it, &[], 80, 25, 7, 6), Some(Action::Run(Cmd::Open))));
    }
}
