//! An open document: original bytes + piece table + undo history + saving.

pub mod piece_table;
pub mod source;

use piece_table::{total_len, Piece, PieceTable};
use source::Source;
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GroupMode {
    /// Start a new undo step.
    New,
    /// Join the previous step if it was typing and nothing interrupted it.
    Typing,
}

struct Edit {
    pos: u64,
    removed: Vec<Piece>,
    inserted: Vec<Piece>,
}

struct Group {
    edits: Vec<Edit>,
    typing: bool,
}

pub struct Document {
    path: Option<PathBuf>,
    source: Arc<Source>,
    table: PieceTable,
    undo: Vec<Group>,
    redo: Vec<Group>,
    /// Undo depth at which the document matches the file on disk (None: unreachable).
    saved_depth: Option<usize>,
    coalesce_ok: bool,
}

/// An immutable view of the document for background work such as searching.
pub struct Snapshot {
    source: Arc<Source>,
    table: PieceTable,
}

impl Snapshot {
    pub fn len(&self) -> u64 {
        self.table.len()
    }
    pub fn read(&self, pos: u64, out: &mut [u8]) -> usize {
        self.table.read(&self.source, pos, out)
    }
}

impl Document {
    pub fn new_empty() -> Self {
        Self::with_source(None, Source::Empty)
    }

    pub fn open(path: &Path) -> io::Result<Self> {
        let src = Source::open(path)?;
        Ok(Self::with_source(Some(path.to_path_buf()), src))
    }

    #[cfg(test)]
    pub fn from_bytes(v: Vec<u8>) -> Self {
        Self::with_source(None, Source::Owned(v))
    }

    fn with_source(path: Option<PathBuf>, src: Source) -> Self {
        let table = PieceTable::new(src.len() as u64);
        Document {
            path,
            source: Arc::new(src),
            table,
            undo: Vec::new(),
            redo: Vec::new(),
            saved_depth: Some(0),
            coalesce_ok: false,
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    pub fn display_name(&self) -> String {
        match &self.path {
            Some(p) => p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
            None => "Untitled".into(),
        }
    }

    pub fn len(&self) -> u64 {
        self.table.len()
    }

    pub fn is_dirty(&self) -> bool {
        self.saved_depth != Some(self.undo.len())
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn read(&self, pos: u64, out: &mut [u8]) -> usize {
        self.table.read(&self.source, pos, out)
    }

    /// Reads bytes and marks which of them were changed since the file was opened or saved.
    pub fn read_marked(&self, pos: u64, out: &mut [u8], modified: &mut [bool]) -> usize {
        self.table.for_each_run(&self.source, pos, out.len() as u64, |off, data, m| {
            out[off..off + data.len()].copy_from_slice(data);
            modified[off..off + data.len()].fill(m);
        }) as usize
    }

    pub fn read_vec(&self, pos: u64, len: u64) -> Vec<u8> {
        let n = len.min(self.len().saturating_sub(pos)) as usize;
        let mut v = vec![0; n];
        self.read(pos, &mut v);
        v
    }

    pub fn byte_at(&self, pos: u64) -> Option<u8> {
        let mut b = [0u8];
        (self.read(pos, &mut b) == 1).then_some(b[0])
    }

    /// Ends the current typing run, so the next keystroke starts a new undo step.
    pub fn break_coalescing(&mut self) {
        self.coalesce_ok = false;
    }

    /// Replaces `del` bytes at `pos` with `data`.
    pub fn edit(&mut self, pos: u64, del: u64, data: &[u8], mode: GroupMode) {
        let len = self.table.len();
        let pos = pos.min(len);
        let del = del.min(len - pos);
        if del == 0 && data.is_empty() {
            return;
        }
        let inserted = if data.is_empty() { Vec::new() } else { vec![self.table.push_add(data)] };
        let removed = self.table.splice(pos, del, &inserted);
        let edit = Edit { pos, removed, inserted };

        self.redo.clear();
        if self.saved_depth.is_some_and(|d| d > self.undo.len()) {
            self.saved_depth = None;
        }
        let at_save_point = self.saved_depth == Some(self.undo.len());
        let join = !at_save_point
            && match mode {
                GroupMode::New => false,
                GroupMode::Typing => self.coalesce_ok && self.undo.last().is_some_and(|g| g.typing),
            };
        if join {
            self.undo.last_mut().unwrap().edits.push(edit);
        } else {
            self.undo.push(Group { edits: vec![edit], typing: mode == GroupMode::Typing });
        }
        self.coalesce_ok = true;
    }

    /// Undoes the last step and returns where it happened.
    pub fn undo(&mut self) -> Option<u64> {
        let g = self.undo.pop()?;
        for e in g.edits.iter().rev() {
            self.table.splice(e.pos, total_len(&e.inserted), &e.removed);
        }
        let pos = g.edits.first().map(|e| e.pos);
        self.redo.push(g);
        self.coalesce_ok = false;
        pos
    }

    /// Redoes the last undone step and returns the position after it.
    pub fn redo(&mut self) -> Option<u64> {
        let g = self.redo.pop()?;
        for e in &g.edits {
            self.table.splice(e.pos, total_len(&e.removed), &e.inserted);
        }
        let pos = g.edits.last().map(|e| e.pos + total_len(&e.inserted));
        self.undo.push(g);
        self.coalesce_ok = false;
        pos
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot { source: self.source.clone(), table: self.table.clone() }
    }

    /// Writes the document to `path` safely: first to a temporary file next to it, then
    /// swaps it in. Afterwards the document is backed by the new file and the undo
    /// history starts over. Any search snapshot must be dropped before calling this.
    pub fn save_as(&mut self, path: &Path) -> io::Result<()> {
        let dir = match path.parent() {
            Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
            _ => PathBuf::from("."),
        };
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let tmp = dir.join(format!("{name}.{}.fe16-tmp", std::process::id()));

        if let Err(e) = self.write_to(&tmp) {
            let _ = fs::remove_file(&tmp);
            return Err(e);
        }

        let same = self.path.as_deref().is_some_and(|p| same_file(p, path));
        if same {
            // Release the mapping and our lock on the file so it can be replaced.
            self.source = Arc::new(Source::Empty);
        }
        let result = if path.exists() {
            replace_file(path, &tmp).or_else(|_| fs::rename(&tmp, path))
        } else {
            fs::rename(&tmp, path)
        };
        if let Err(e) = result {
            let _ = fs::remove_file(&tmp);
            if same {
                if let Some(p) = self.path.clone() {
                    self.source = Arc::new(Source::open(&p)?);
                }
            }
            return Err(e);
        }

        let src = Source::open(path)?;
        self.table = PieceTable::new(src.len() as u64);
        self.source = Arc::new(src);
        self.path = Some(path.to_path_buf());
        self.undo.clear();
        self.redo.clear();
        self.saved_depth = Some(0);
        self.coalesce_ok = false;
        Ok(())
    }

    fn write_to(&self, path: &Path) -> io::Result<()> {
        let file = File::create(path)?;
        let mut w = BufWriter::with_capacity(4 << 20, file);
        for p in self.table.pieces() {
            let src: &[u8] = match p.buf {
                piece_table::Buf::Orig => &self.source,
                piece_table::Buf::Add => self.table.add_buffer(),
            };
            w.write_all(&src[p.start as usize..(p.start + p.len) as usize])?;
        }
        let file = w.into_inner().map_err(|e| e.into_error())?;
        file.sync_all()
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::canonicalize(a), fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a.to_string_lossy().eq_ignore_ascii_case(&b.to_string_lossy()),
    }
}

/// Atomically replaces `target` with `replacement`, keeping the target's attributes.
fn replace_file(target: &Path, replacement: &Path) -> io::Result<()> {
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{ReplaceFileW, REPLACEFILE_IGNORE_MERGE_ERRORS};
    unsafe {
        ReplaceFileW(
            &HSTRING::from(target.as_os_str()),
            &HSTRING::from(replacement.as_os_str()),
            None,
            REPLACEFILE_IGNORE_MERGE_ERRORS,
            None,
            None,
        )
        .map_err(|e| io::Error::from_raw_os_error(e.code().0 & 0xFFFF))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn all(d: &Document) -> Vec<u8> {
        d.read_vec(0, d.len())
    }

    #[derive(Debug, Clone)]
    enum Op {
        Insert(u64, Vec<u8>),
        Delete(u64, u64),
        Overwrite(u64, Vec<u8>),
        Undo,
        Redo,
    }

    fn op() -> impl Strategy<Value = Op> {
        prop_oneof![
            (any::<u64>(), prop::collection::vec(any::<u8>(), 1..8)).prop_map(|(p, d)| Op::Insert(p, d)),
            (any::<u64>(), 1u64..10).prop_map(|(p, n)| Op::Delete(p, n)),
            (any::<u64>(), prop::collection::vec(any::<u8>(), 1..8)).prop_map(|(p, d)| Op::Overwrite(p, d)),
            Just(Op::Undo),
            Just(Op::Redo),
        ]
    }

    proptest! {
        /// The piece table with undo/redo must always agree with a plain Vec<u8> model.
        #[test]
        fn matches_vec_model(init in prop::collection::vec(any::<u8>(), 0..64),
                             ops in prop::collection::vec(op(), 1..60)) {
            let mut doc = Document::from_bytes(init.clone());
            let mut model = init.clone();
            let mut undo: Vec<Vec<u8>> = Vec::new();
            let mut redo: Vec<Vec<u8>> = Vec::new();
            for op in ops {
                let len = model.len() as u64;
                match op {
                    Op::Insert(p, d) => {
                        let p = p % (len + 1);
                        undo.push(model.clone()); redo.clear();
                        doc.edit(p, 0, &d, GroupMode::New);
                        model.splice(p as usize..p as usize, d);
                    }
                    Op::Delete(p, n) => {
                        if len == 0 { continue; }
                        let p = p % len;
                        let n = n.min(len - p);
                        undo.push(model.clone()); redo.clear();
                        doc.edit(p, n, &[], GroupMode::New);
                        model.drain(p as usize..(p + n) as usize);
                    }
                    Op::Overwrite(p, d) => {
                        let p = p % (len + 1);
                        let n = (d.len() as u64).min(len - p);
                        undo.push(model.clone()); redo.clear();
                        doc.edit(p, n, &d, GroupMode::New);
                        model.splice(p as usize..(p + n) as usize, d);
                    }
                    Op::Undo => {
                        if let Some(prev) = undo.pop() {
                            prop_assert!(doc.undo().is_some());
                            redo.push(std::mem::replace(&mut model, prev));
                        } else {
                            prop_assert!(doc.undo().is_none());
                        }
                    }
                    Op::Redo => {
                        if let Some(next) = redo.pop() {
                            prop_assert!(doc.redo().is_some());
                            undo.push(std::mem::replace(&mut model, next));
                        } else {
                            prop_assert!(doc.redo().is_none());
                        }
                    }
                }
                prop_assert_eq!(all(&doc), model.clone());
                prop_assert_eq!(doc.is_dirty(), !undo.is_empty());
            }
        }
    }

    #[test]
    fn typing_coalesces_into_one_undo_step() {
        let mut d = Document::from_bytes(b"abcd".to_vec());
        d.edit(0, 1, b"x", GroupMode::Typing);
        d.edit(1, 1, b"y", GroupMode::Typing);
        assert_eq!(all(&d), b"xycd");
        d.break_coalescing();
        d.edit(2, 1, b"z", GroupMode::Typing);
        d.undo();
        assert_eq!(all(&d), b"xycd");
        d.undo();
        assert_eq!(all(&d), b"abcd");
        assert!(!d.is_dirty());
    }

    #[test]
    fn save_round_trip() {
        let dir = std::env::temp_dir().join(format!("fe16-test-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("data.bin");
        fs::write(&path, b"0123456789").unwrap();

        let mut d = Document::open(&path).unwrap();
        d.edit(2, 3, b"ABC", GroupMode::New);
        d.edit(10, 0, b"!!", GroupMode::New);
        assert!(d.is_dirty());
        d.save_as(&path).unwrap();
        assert!(!d.is_dirty());
        assert_eq!(all(&d), b"01ABC56789!!");
        drop(d);
        assert_eq!(fs::read(&path).unwrap(), b"01ABC56789!!");

        let copy = dir.join("copy.bin");
        let mut d = Document::open(&path).unwrap();
        d.edit(0, 2, &[], GroupMode::New);
        d.save_as(&copy).unwrap();
        drop(d);
        assert_eq!(fs::read(&copy).unwrap(), b"ABC56789!!");
        assert_eq!(fs::read(&path).unwrap(), b"01ABC56789!!");
        fs::remove_dir_all(&dir).unwrap();
    }
}
