//! Byte-pattern search over a document snapshot, chunked so it works on huge files.

use crate::doc::Snapshot;
use crate::encoding::Codec;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

const CHUNK: usize = 4 << 20;

/// What the user asked to find.
#[derive(Clone, Debug, Default)]
pub struct SearchSpec {
    pub text: String,
    pub hex: bool,
    pub match_case: bool,
}

impl SearchSpec {
    pub fn pattern(&self, codec: &Codec) -> Result<Pattern, String> {
        if self.hex {
            parse_hex(&self.text)
        } else {
            text_pattern(codec, &self.text, self.match_case)
        }
    }
}

/// A search running on a background thread.
pub struct Running {
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Running {
    /// Stops the search and waits for its thread. `done` may already have been called.
    pub fn cancel(self) {
        self.cancel.store(true, Ordering::Relaxed);
        let _ = self.thread.join();
    }

    /// Waits for the thread of a search that has reported it is done.
    pub fn join(self) {
        let _ = self.thread.join();
    }
}

/// Runs a search on a background thread. `progress` gets each new percentage; `done`
/// gets the outcome after the snapshot has been dropped, so the file is no longer held.
pub fn spawn(
    snap: Snapshot,
    pat: Pattern,
    start: u64,
    forward: bool,
    mut progress: impl FnMut(u32) + Send + 'static,
    done: impl FnOnce(Outcome) + Send + 'static,
) -> Running {
    let cancel = Arc::new(AtomicBool::new(false));
    let stop = cancel.clone();
    let thread = std::thread::spawn(move || {
        let mut last = u32::MAX;
        let outcome = run(&snap, &pat, start, forward, &stop, |p| {
            let p = p.min(100);
            if p != last {
                last = p;
                progress(p);
            }
        });
        drop(snap);
        done(outcome);
    });
    Running { cancel, thread }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PatByte {
    Any,
    One(u8),
    Two(u8, u8),
}

impl PatByte {
    fn matches(self, b: u8) -> bool {
        match self {
            PatByte::Any => true,
            PatByte::One(x) => b == x,
            PatByte::Two(x, y) => b == x || b == y,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Pattern {
    elems: Vec<PatByte>,
    /// Set when every element is a single byte, so the fast memmem path applies.
    exact: Option<Vec<u8>>,
}

impl Pattern {
    fn from_elems(elems: Vec<PatByte>) -> Self {
        let exact = elems
            .iter()
            .map(|e| match e {
                PatByte::One(b) => Some(*b),
                _ => None,
            })
            .collect();
        Pattern { elems, exact }
    }

    pub fn len(&self) -> usize {
        self.elems.len()
    }

    fn matches_at(&self, hay: &[u8]) -> bool {
        self.elems.iter().zip(hay).all(|(e, &b)| e.matches(b))
    }

    pub fn find_first(&self, hay: &[u8]) -> Option<usize> {
        if let Some(needle) = &self.exact {
            return memchr::memmem::find(hay, needle);
        }
        let n = self.len();
        if hay.len() < n {
            return None;
        }
        let last = hay.len() - n;
        let check = |i: usize| self.matches_at(&hay[i..i + n]);
        match self.elems[0] {
            PatByte::One(a) => memchr::memchr_iter(a, &hay[..=last]).find(|&i| check(i)),
            PatByte::Two(a, b) => memchr::memchr2_iter(a, b, &hay[..=last]).find(|&i| check(i)),
            PatByte::Any => (0..=last).find(|&i| check(i)),
        }
    }

    pub fn find_last(&self, hay: &[u8]) -> Option<usize> {
        if let Some(needle) = &self.exact {
            return memchr::memmem::rfind(hay, needle);
        }
        let n = self.len();
        if hay.len() < n {
            return None;
        }
        let last = hay.len() - n;
        let check = |i: usize| self.matches_at(&hay[i..i + n]);
        match self.elems[0] {
            PatByte::One(a) => memchr::memchr_iter(a, &hay[..=last]).rev().find(|&i| check(i)),
            PatByte::Two(a, b) => memchr::memchr2_iter(a, b, &hay[..=last]).rev().find(|&i| check(i)),
            PatByte::Any => (0..=last).rev().find(|&i| check(i)),
        }
    }
}

/// Parses hex like "DE AD ?? EF", "dead??ef" or "0xDE 0xAD". "??" matches any byte.
pub fn parse_hex(s: &str) -> Result<Pattern, String> {
    let mut elems = Vec::new();
    for tok in s.split(|c: char| c.is_whitespace() || c == ',') {
        let tok = tok.strip_prefix("0x").or_else(|| tok.strip_prefix("0X")).unwrap_or(tok);
        if tok.is_empty() {
            continue;
        }
        let chars: Vec<char> = tok.chars().collect();
        if chars.len() == 1 {
            elems.push(hex_elem('0', chars[0]).or_else(|| (chars[0] == '?').then_some(PatByte::Any)).ok_or_else(|| bad(tok))?);
            continue;
        }
        if !chars.len().is_multiple_of(2) {
            return Err(format!("\"{tok}\" has an odd number of hex digits."));
        }
        for pair in chars.chunks(2) {
            elems.push(hex_elem(pair[0], pair[1]).ok_or_else(|| bad(tok))?);
        }
    }
    if elems.is_empty() {
        return Err("Enter the hex bytes to search for.".into());
    }
    if elems.iter().all(|e| *e == PatByte::Any) {
        return Err("The pattern needs at least one byte that isn't a wildcard.".into());
    }
    Ok(Pattern::from_elems(elems))
}

fn bad(tok: &str) -> String {
    format!("\"{tok}\" isn't valid hex. Use pairs of 0-9 and A-F, or ?? for any byte.")
}

fn hex_elem(a: char, b: char) -> Option<PatByte> {
    if a == '?' && b == '?' {
        return Some(PatByte::Any);
    }
    let v = (a.to_digit(16)? << 4) | b.to_digit(16)?;
    Some(PatByte::One(v as u8))
}

/// Builds a pattern for text in the given encoding, optionally ignoring case.
pub fn text_pattern(codec: &Codec, s: &str, match_case: bool) -> Result<Pattern, String> {
    if s.is_empty() {
        return Err("Enter the text to search for.".into());
    }
    let exact = codec.encode(s).ok_or_else(|| {
        format!("The text has characters that {} can't represent.", codec.enc.name())
    })?;
    if match_case {
        return Ok(Pattern::from_elems(exact.into_iter().map(PatByte::One).collect()));
    }
    let mut elems = Vec::new();
    for ch in s.chars() {
        let base = codec.encode(ch.encode_utf8(&mut [0; 4])).unwrap_or_default();
        let variant = |c: Option<char>| -> Vec<u8> {
            c.and_then(|c| codec.encode(c.encode_utf8(&mut [0; 4])))
                .filter(|v| v.len() == base.len())
                .unwrap_or_else(|| base.clone())
        };
        // Only use case variants that are a single character.
        let one = |it: &mut dyn Iterator<Item = char>| -> Option<char> {
            let c = it.next()?;
            it.next().is_none().then_some(c)
        };
        let lo = variant(one(&mut ch.to_lowercase()));
        let up = variant(one(&mut ch.to_uppercase()));
        for i in 0..base.len() {
            elems.push(if lo[i] == up[i] { PatByte::One(lo[i]) } else { PatByte::Two(lo[i], up[i]) });
        }
    }
    Ok(Pattern::from_elems(elems))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// (offset, length) of the match.
    pub found: Option<(u64, u64)>,
    pub wrapped: bool,
    pub cancelled: bool,
}

enum Scan {
    Found(u64),
    NotFound,
    Cancelled,
}

/// Searches forward from `start` (or backward for matches starting before `start`),
/// wrapping around the end of the document.
pub fn run(snap: &Snapshot, pat: &Pattern, start: u64, forward: bool, cancel: &AtomicBool, progress: impl FnMut(u32)) -> Outcome {
    run_chunked(snap, pat, start, forward, cancel, progress, CHUNK)
}

fn run_chunked(
    snap: &Snapshot,
    pat: &Pattern,
    start: u64,
    forward: bool,
    cancel: &AtomicBool,
    mut progress: impl FnMut(u32),
    chunk: usize,
) -> Outcome {
    let len = snap.len();
    let n = pat.len() as u64;
    let mut out = Outcome { found: None, wrapped: false, cancelled: false };
    if n == 0 || n > len {
        return out;
    }
    let start = start.min(len);
    let segments = if forward { [(start, len, false), (0, start, true)] } else { [(0, start, false), (start, len, true)] };
    let mut buf = vec![0u8; chunk + pat.len()];
    let mut done = 0u64;
    for (lo, hi, wrapped) in segments {
        let r = if forward {
            scan_forward(snap, pat, lo, hi, chunk, &mut buf, cancel, &mut done, &mut progress)
        } else {
            scan_backward(snap, pat, lo, hi, chunk, &mut buf, cancel, &mut done, &mut progress)
        };
        match r {
            Scan::Found(p) => {
                out.found = Some((p, n));
                out.wrapped = wrapped;
                return out;
            }
            Scan::Cancelled => {
                out.cancelled = true;
                return out;
            }
            Scan::NotFound => {}
        }
    }
    out
}

fn percent(done: u64, total: u64) -> u32 {
    if total == 0 { 100 } else { ((done as u128 * 100) / total as u128) as u32 }
}

/// Finds the first match starting in lo..hi.
#[allow(clippy::too_many_arguments)]
fn scan_forward(
    snap: &Snapshot,
    pat: &Pattern,
    lo: u64,
    hi: u64,
    chunk: usize,
    buf: &mut [u8],
    cancel: &AtomicBool,
    done: &mut u64,
    progress: &mut impl FnMut(u32),
) -> Scan {
    let len = snap.len();
    let n = pat.len() as u64;
    let mut pos = lo;
    while pos < hi {
        if cancel.load(Ordering::Relaxed) {
            return Scan::Cancelled;
        }
        let span = (chunk as u64).min(hi - pos);
        let want = (span + n - 1).min(len - pos) as usize;
        let got = snap.read(pos, &mut buf[..want]);
        if let Some(i) = pat.find_first(&buf[..got]) {
            return Scan::Found(pos + i as u64);
        }
        pos += span;
        *done += span;
        progress(percent(*done, len));
    }
    Scan::NotFound
}

/// Finds the last match starting in lo..hi.
#[allow(clippy::too_many_arguments)]
fn scan_backward(
    snap: &Snapshot,
    pat: &Pattern,
    lo: u64,
    hi: u64,
    chunk: usize,
    buf: &mut [u8],
    cancel: &AtomicBool,
    done: &mut u64,
    progress: &mut impl FnMut(u32),
) -> Scan {
    let len = snap.len();
    let n = pat.len() as u64;
    let mut end = hi;
    while end > lo {
        if cancel.load(Ordering::Relaxed) {
            return Scan::Cancelled;
        }
        let span = (chunk as u64).min(end - lo);
        let s = end - span;
        let want = (span + n - 1).min(len - s) as usize;
        let got = snap.read(s, &mut buf[..want]);
        if let Some(i) = pat.find_last(&buf[..got]) {
            return Scan::Found(s + i as u64);
        }
        end = s;
        *done += span;
        progress(percent(*done, len));
    }
    Scan::NotFound
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc::{Document, GroupMode};
    use crate::encoding::TextEncoding;
    use proptest::prelude::*;

    fn naive(hay: &[u8], pat: &Pattern) -> Vec<u64> {
        (0..hay.len().saturating_sub(pat.len() - 1))
            .filter(|&i| i + pat.len() <= hay.len() && pat.matches_at(&hay[i..]))
            .map(|i| i as u64)
            .collect()
    }

    fn search(doc: &Document, pat: &Pattern, start: u64, fwd: bool, chunk: usize) -> Option<u64> {
        let stop = AtomicBool::new(false);
        run_chunked(&doc.snapshot(), pat, start, fwd, &stop, |_| {}, chunk).found.map(|f| f.0)
    }

    #[test]
    fn hex_parsing() {
        let p = parse_hex("DE ad ?? 0xEF").unwrap();
        assert_eq!(p.elems, vec![PatByte::One(0xDE), PatByte::One(0xAD), PatByte::Any, PatByte::One(0xEF)]);
        assert!(parse_hex("ABC").is_err());
        assert!(parse_hex("zz").is_err());
        assert!(parse_hex("??").is_err());
        assert_eq!(parse_hex("a").unwrap().exact, Some(vec![0x0A]));
    }

    #[test]
    fn case_insensitive_text() {
        let c = Codec::new(TextEncoding::Utf16Le);
        let p = text_pattern(&c, "Ab", false).unwrap();
        assert!(p.matches_at(&[b'a', 0, b'B', 0]));
        assert!(!p.matches_at(&[b'a', 0, b'C', 0]));
        let e = Codec::new(TextEncoding::Ebcdic);
        let p = text_pattern(&e, "h", false).unwrap();
        assert!(p.matches_at(&[0xC8]) && p.matches_at(&[0x88]));
    }

    #[test]
    fn matches_straddle_chunk_boundaries_and_edits() {
        let mut data = vec![0u8; 100];
        data[7..10].copy_from_slice(b"abc");
        let mut doc = Document::from_bytes(data);
        doc.edit(50, 0, b"xabcx", GroupMode::New);
        let pat = parse_hex("61 62 63").unwrap();
        for chunk in [1, 2, 3, 8, 64, 1000] {
            assert_eq!(search(&doc, &pat, 0, true, chunk), Some(7), "chunk {chunk}");
            assert_eq!(search(&doc, &pat, 8, true, chunk), Some(51));
            assert_eq!(search(&doc, &pat, 52, true, chunk), Some(7), "wraps");
            assert_eq!(search(&doc, &pat, 51, false, chunk), Some(7));
            assert_eq!(search(&doc, &pat, 7, false, chunk), Some(51), "wraps backward");
        }
    }

    /// Throughput check on a real file: FE16_BIG=<path> FE16_NEEDLE=<text>
    /// cargo test --release search_big_file -- --ignored --nocapture
    #[test]
    #[ignore]
    fn search_big_file() {
        let path = std::env::var("FE16_BIG").expect("set FE16_BIG");
        let needle = std::env::var("FE16_NEEDLE").unwrap_or_else(|_| "MIDDLE".into());
        let doc = Document::open(std::path::Path::new(&path)).unwrap();
        let pat = text_pattern(&Codec::new(TextEncoding::Ascii), &needle, true).unwrap();
        let t = std::time::Instant::now();
        let stop = AtomicBool::new(false);
        let out = run(&doc.snapshot(), &pat, 0, true, &stop, |_| {});
        let secs = t.elapsed().as_secs_f64();
        let at = out.found.map(|f| f.0).unwrap_or(doc.len());
        eprintln!("found {:?} in {secs:.2} s = {:.2} GB/s", out.found, at as f64 / secs / 1e9);
    }

    proptest! {
        #[test]
        fn agrees_with_naive_search(hay in prop::collection::vec(0u8..4, 0..200),
                                    needle in prop::collection::vec(prop_oneof![
                                        3 => (0u8..4).prop_map(PatByte::One),
                                        1 => Just(PatByte::Any),
                                        1 => (0u8..4, 0u8..4).prop_map(|(a, b)| PatByte::Two(a, b))], 1..5),
                                    start in 0u64..210, chunk in 1usize..40, fwd: bool) {
            prop_assume!(needle.iter().any(|e| *e != PatByte::Any));
            let pat = Pattern::from_elems(needle);
            let all = naive(&hay, &pat);
            let start = start.min(hay.len() as u64);
            let expect = if fwd {
                all.iter().copied().find(|&p| p >= start).or(all.first().copied())
            } else {
                all.iter().copied().rev().find(|&p| p < start).or(all.last().copied())
            };
            let doc = Document::from_bytes(hay.clone());
            prop_assert_eq!(search(&doc, &pat, start, fwd, chunk), expect);
        }
    }
}
