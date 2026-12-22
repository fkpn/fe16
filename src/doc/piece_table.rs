//! Piece table: the document is a sequence of pieces, each pointing into either the
//! original (memory-mapped, read-only) buffer or an append-only "add" buffer.
//! Edits only split and rearrange pieces, so they never copy file data.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buf {
    Orig,
    Add,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Piece {
    pub buf: Buf,
    pub start: u64,
    pub len: u64,
}

pub fn total_len(pieces: &[Piece]) -> u64 {
    pieces.iter().map(|p| p.len).sum()
}

#[derive(Clone, Default)]
pub struct PieceTable {
    pieces: Vec<Piece>,
    /// starts[i] is the logical offset of pieces[i].
    starts: Vec<u64>,
    add: Vec<u8>,
    len: u64,
}

impl PieceTable {
    pub fn new(orig_len: u64) -> Self {
        let mut t = PieceTable::default();
        if orig_len > 0 {
            t.pieces.push(Piece { buf: Buf::Orig, start: 0, len: orig_len });
        }
        t.rebuild();
        t
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn pieces(&self) -> &[Piece] {
        &self.pieces
    }

    pub fn add_buffer(&self) -> &[u8] {
        &self.add
    }

    /// Appends bytes to the add buffer and returns a piece referring to them.
    pub fn push_add(&mut self, data: &[u8]) -> Piece {
        let start = self.add.len() as u64;
        self.add.extend_from_slice(data);
        Piece { buf: Buf::Add, start, len: data.len() as u64 }
    }

    /// Replaces `del` bytes at `pos` with `new` pieces and returns the removed pieces.
    pub fn splice(&mut self, pos: u64, del: u64, new: &[Piece]) -> Vec<Piece> {
        assert!(pos <= self.len && del <= self.len - pos, "splice out of range");
        let a = self.split_at(pos);
        let b = self.split_at(pos + del);
        let removed: Vec<Piece> = self
            .pieces
            .splice(a..b, new.iter().copied().filter(|p| p.len > 0))
            .collect();
        self.normalize();
        removed
    }

    /// Calls `f(offset_in_request, bytes, modified)` for each contiguous run in
    /// `pos..pos+len`. Returns the number of bytes visited.
    pub fn for_each_run<F: FnMut(usize, &[u8], bool)>(&self, orig: &[u8], pos: u64, len: u64, mut f: F) -> u64 {
        if pos >= self.len || len == 0 {
            return 0;
        }
        let end = pos.saturating_add(len).min(self.len);
        let mut i = self.find(pos);
        let mut cur = pos;
        while cur < end {
            let p = self.pieces[i];
            let into = cur - self.starts[i];
            let take = (p.len - into).min(end - cur);
            let src: &[u8] = match p.buf {
                Buf::Orig => orig,
                Buf::Add => &self.add,
            };
            let s = (p.start + into) as usize;
            f((cur - pos) as usize, &src[s..s + take as usize], p.buf == Buf::Add);
            cur += take;
            i += 1;
        }
        end - pos
    }

    pub fn read(&self, orig: &[u8], pos: u64, out: &mut [u8]) -> usize {
        self.for_each_run(orig, pos, out.len() as u64, |off, data, _| {
            out[off..off + data.len()].copy_from_slice(data);
        }) as usize
    }

    /// Index of the piece containing `pos` (requires pos < len).
    fn find(&self, pos: u64) -> usize {
        match self.starts.binary_search(&pos) {
            Ok(i) => i,
            Err(i) => i - 1,
        }
    }

    /// Makes sure a piece boundary exists at `pos` and returns the index of the
    /// piece starting there (or pieces.len() at the end).
    fn split_at(&mut self, pos: u64) -> usize {
        if pos >= self.len {
            return self.pieces.len();
        }
        let i = self.find(pos);
        let off = pos - self.starts[i];
        if off == 0 {
            return i;
        }
        let p = self.pieces[i];
        self.pieces[i].len = off;
        self.pieces.insert(i + 1, Piece { buf: p.buf, start: p.start + off, len: p.len - off });
        self.starts.insert(i + 1, pos);
        i + 1
    }

    /// Merges adjacent pieces that are contiguous in the same buffer and
    /// recomputes the offsets.
    fn normalize(&mut self) {
        let mut out: Vec<Piece> = Vec::with_capacity(self.pieces.len());
        for p in self.pieces.drain(..) {
            if p.len == 0 {
                continue;
            }
            if let Some(last) = out.last_mut() {
                if last.buf == p.buf && last.start + last.len == p.start {
                    last.len += p.len;
                    continue;
                }
            }
            out.push(p);
        }
        self.pieces = out;
        self.rebuild();
    }

    fn rebuild(&mut self) {
        self.starts.clear();
        let mut acc = 0;
        for p in &self.pieces {
            self.starts.push(acc);
            acc += p.len;
        }
        self.len = acc;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contents(t: &PieceTable, orig: &[u8]) -> Vec<u8> {
        let mut v = vec![0; t.len() as usize];
        t.read(orig, 0, &mut v);
        v
    }

    #[test]
    fn insert_delete_overwrite() {
        let orig = b"hello world".to_vec();
        let mut t = PieceTable::new(orig.len() as u64);
        let p = t.push_add(b", big");
        t.splice(5, 0, &[p]);
        assert_eq!(contents(&t, &orig), b"hello, big world");
        t.splice(0, 1, &[]);
        assert_eq!(contents(&t, &orig), b"ello, big world");
        let p = t.push_add(b"W");
        t.splice(10, 1, &[p]);
        assert_eq!(contents(&t, &orig), b"ello, big World");
    }

    #[test]
    fn adjacent_typing_merges_pieces() {
        let orig = b"abc".to_vec();
        let mut t = PieceTable::new(3);
        for (i, b) in b"xyz".iter().enumerate() {
            let p = t.push_add(&[*b]);
            t.splice(3 + i as u64, 0, &[p]);
        }
        assert_eq!(contents(&t, &orig), b"abcxyz");
        assert_eq!(t.pieces().len(), 2);
    }

    #[test]
    fn runs_report_modified_bytes() {
        let orig = b"0123456789".to_vec();
        let mut t = PieceTable::new(10);
        let p = t.push_add(b"AB");
        t.splice(4, 2, &[p]);
        let mut flags = vec![false; 10];
        t.for_each_run(&orig, 0, 10, |off, d, m| {
            for f in &mut flags[off..off + d.len()] {
                *f = m;
            }
        });
        assert_eq!(flags, [false, false, false, false, true, true, false, false, false, false]);
    }
}
