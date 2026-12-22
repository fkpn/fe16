//! Clipboard: exact bytes in a private format, plus Unicode text for other apps.

use windows::core::w;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::System::Ole::CF_UNICODETEXT;

pub enum Clip {
    Bytes(Vec<u8>),
    Text(String),
}

fn binary_format() -> u32 {
    unsafe { RegisterClipboardFormatW(w!("Fe16.Binary")) }
}

pub fn has_data() -> bool {
    unsafe {
        IsClipboardFormatAvailable(binary_format()).is_ok() || IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok()
    }
}

pub fn set(owner: HWND, bytes: &[u8], text: &str) -> bool {
    unsafe {
        if OpenClipboard(Some(owner)).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let mut bin = Vec::with_capacity(8 + bytes.len());
        bin.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        bin.extend_from_slice(bytes);
        let mut ok = put(binary_format(), &bin);
        let units: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let raw = std::slice::from_raw_parts(units.as_ptr().cast::<u8>(), units.len() * 2);
        ok &= put(CF_UNICODETEXT.0 as u32, raw);
        let _ = CloseClipboard();
        ok
    }
}

unsafe fn put(format: u32, data: &[u8]) -> bool {
    unsafe {
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1)) else { return false };
        let p = GlobalLock(h).cast::<u8>();
        if p.is_null() {
            let _ = GlobalFree(Some(h));
            return false;
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        let _ = GlobalUnlock(h);
        if SetClipboardData(format, Some(HANDLE(h.0))).is_err() {
            let _ = GlobalFree(Some(h));
            return false;
        }
        true
    }
}

pub fn get(owner: HWND) -> Option<Clip> {
    unsafe {
        OpenClipboard(Some(owner)).ok()?;
        let fmt = binary_format();
        let result = if IsClipboardFormatAvailable(fmt).is_ok() {
            read(fmt).and_then(|v| {
                let n = u64::from_le_bytes(v.get(..8)?.try_into().ok()?) as usize;
                Some(Clip::Bytes(v.get(8..8 + n)?.to_vec()))
            })
        } else if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
            read(CF_UNICODETEXT.0 as u32).map(|v| Clip::Text(utf16_text(&v)))
        } else {
            None
        };
        let _ = CloseClipboard();
        result
    }
}

/// Only the Unicode text on the clipboard.
pub fn get_text(owner: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(Some(owner)).ok()?;
        let text = if IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32).is_ok() {
            read(CF_UNICODETEXT.0 as u32).map(|v| utf16_text(&v))
        } else {
            None
        };
        let _ = CloseClipboard();
        text
    }
}

fn utf16_text(v: &[u8]) -> String {
    let units: Vec<u16> = v.as_chunks::<2>().0.iter().map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    String::from_utf16_lossy(&units[..end])
}

unsafe fn read(format: u32) -> Option<Vec<u8>> {
    unsafe {
        let h = GetClipboardData(format).ok()?;
        let g = HGLOBAL(h.0);
        let size = GlobalSize(g);
        let p = GlobalLock(g).cast::<u8>();
        if p.is_null() {
            return None;
        }
        let v = std::slice::from_raw_parts(p, size).to_vec();
        let _ = GlobalUnlock(g);
        Some(v)
    }
}
