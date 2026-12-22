//! Direct2D / DirectWrite resources for the hex view.

use crate::theme::Palette;
use windows::core::{w, Interface, Result, BOOL, HSTRING};
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;

pub fn color(rgb: u32) -> D2D1_COLOR_F {
    D2D1_COLOR_F {
        r: ((rgb >> 16) & 0xFF) as f32 / 255.0,
        g: ((rgb >> 8) & 0xFF) as f32 / 255.0,
        b: (rgb & 0xFF) as f32 / 255.0,
        a: 1.0,
    }
}

pub fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right, bottom }
}

#[derive(Clone)]
pub struct Brushes {
    pub text: ID2D1SolidColorBrush,
    pub offset: ID2D1SolidColorBrush,
    pub header: ID2D1SolidColorBrush,
    pub modified: ID2D1SolidColorBrush,
    pub sel: ID2D1SolidColorBrush,
    pub sel_inactive: ID2D1SolidColorBrush,
    pub caret: ID2D1SolidColorBrush,
    pub grid: ID2D1SolidColorBrush,
}

pub struct Gfx {
    d2d: ID2D1Factory,
    pub dw: IDWriteFactory,
    pub target: Option<ID2D1HwndRenderTarget>,
    pub brushes: Option<Brushes>,
    pub format: Option<IDWriteTextFormat>,
    pub char_w: f32,
    pub line_h: f32,
}

impl Gfx {
    pub fn new() -> Result<Self> {
        unsafe {
            let d2d: ID2D1Factory = D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)?;
            let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
            Ok(Gfx { d2d, dw, target: None, brushes: None, format: None, char_w: 8.0, line_h: 16.0 })
        }
    }

    /// Creates the text format and measures one character cell. `px` is the font size in pixels.
    pub fn set_font(&mut self, family: &str, px: f32) -> Result<()> {
        unsafe {
            let fmt = self.dw.CreateTextFormat(
                &HSTRING::from(family),
                None,
                DWRITE_FONT_WEIGHT_NORMAL,
                DWRITE_FONT_STYLE_NORMAL,
                DWRITE_FONT_STRETCH_NORMAL,
                px,
                w!("en-us"),
            )?;
            fmt.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
            let sample: Vec<u16> = "0".repeat(32).encode_utf16().collect();
            let layout = self.dw.CreateTextLayout(&sample, &fmt, 100_000.0, 10_000.0)?;
            let mut m = DWRITE_TEXT_METRICS::default();
            layout.GetMetrics(&mut m)?;
            self.char_w = (m.width / 32.0).max(1.0);
            self.line_h = m.height.ceil().max(1.0);
            self.format = Some(fmt);
            Ok(())
        }
    }

    pub fn font_exists(&self, family: &str) -> bool {
        unsafe {
            let mut coll = None;
            if self.dw.GetSystemFontCollection(&mut coll, false).is_err() {
                return false;
            }
            let Some(coll) = coll else { return false };
            let mut index = 0;
            let mut exists = BOOL(0);
            coll.FindFamilyName(&HSTRING::from(family), &mut index, &mut exists).is_ok() && exists.as_bool()
        }
    }

    /// Installed fixed-width font families, sorted.
    pub fn monospace_families(&self) -> Vec<String> {
        let mut out = Vec::new();
        unsafe {
            let mut coll = None;
            if self.dw.GetSystemFontCollection(&mut coll, false).is_err() {
                return out;
            }
            let Some(coll) = coll else { return out };
            for i in 0..coll.GetFontFamilyCount() {
                let Ok(family) = coll.GetFontFamily(i) else { continue };
                let Ok(font) = family.GetFirstMatchingFont(DWRITE_FONT_WEIGHT_NORMAL, DWRITE_FONT_STRETCH_NORMAL, DWRITE_FONT_STYLE_NORMAL) else {
                    continue;
                };
                let Ok(font1) = font.cast::<IDWriteFont1>() else { continue };
                if !font1.IsMonospacedFont().as_bool() || font.IsSymbolFont().as_bool() {
                    continue;
                }
                let Ok(names) = family.GetFamilyNames() else { continue };
                let mut index = 0;
                let mut exists = BOOL(0);
                let _ = names.FindLocaleName(w!("en-us"), &mut index, &mut exists);
                if !exists.as_bool() {
                    index = 0;
                }
                let Ok(n) = names.GetStringLength(index) else { continue };
                let mut buf = vec![0u16; n as usize + 1];
                if names.GetString(index, &mut buf).is_ok() {
                    out.push(String::from_utf16_lossy(&buf[..n as usize]));
                }
            }
        }
        out.sort_by_key(|s| s.to_lowercase());
        out.dedup();
        out
    }

    pub fn ensure_target(&mut self, hwnd: HWND, width: u32, height: u32, pal: &Palette) -> Result<()> {
        unsafe {
            if self.target.is_none() {
                let props = D2D1_RENDER_TARGET_PROPERTIES { dpiX: 96.0, dpiY: 96.0, ..Default::default() };
                let hprops = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd,
                    pixelSize: D2D_SIZE_U { width, height },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                self.target = Some(self.d2d.CreateHwndRenderTarget(&props, &hprops)?);
                self.brushes = None;
            }
            if self.brushes.is_none() {
                let t = self.target.as_ref().unwrap();
                let b = |rgb: u32| t.CreateSolidColorBrush(&color(rgb), None);
                self.brushes = Some(Brushes {
                    text: b(pal.text)?,
                    offset: b(pal.offset)?,
                    header: b(pal.header)?,
                    modified: b(pal.modified)?,
                    sel: b(pal.sel)?,
                    sel_inactive: b(pal.sel_inactive)?,
                    caret: b(pal.caret)?,
                    grid: b(pal.grid)?,
                });
            }
            Ok(())
        }
    }

    pub fn resize(&self, width: u32, height: u32) {
        if let Some(t) = &self.target {
            unsafe {
                let _ = t.Resize(&D2D_SIZE_U { width, height });
            }
        }
    }

    /// Drops the device-dependent resources (after D2DERR_RECREATE_TARGET).
    pub fn discard(&mut self) {
        self.target = None;
        self.brushes = None;
    }

    pub fn reset_brushes(&mut self) {
        self.brushes = None;
    }
}
