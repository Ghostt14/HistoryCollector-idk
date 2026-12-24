//! Thin GDI+ drawing layer used by the UI: embedded fonts (Poppins-style
//! Plus Jakarta Sans + JetBrains Mono), vector icons rasterised from the
//! Phosphor set, antialiased rounded shapes, gradients, clipping and text.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::ffi::c_void;
use std::ptr::null_mut;
use windows_sys::Win32::Graphics::Gdi::HDC;
use windows_sys::Win32::Graphics::GdiPlus::*;

pub const ARGB32: i32 = 0x0026_200A; // PixelFormat32bppARGB
const PARGB32: i32 = 0x000E_200B; // PixelFormat32bppPARGB (premultiplied, for layered windows)
const R: u8 = 0;
const C: u8 = 1;
const F: u8 = 2;

// ---------------------------------------------------------------------------
// Assets
// ---------------------------------------------------------------------------

const FONT_SANS_400: &[u8] = include_bytes!("../assets/fonts/PJS-400.ttf");
const FONT_SANS_500: &[u8] = include_bytes!("../assets/fonts/PJS-500.ttf");
const FONT_SANS_600: &[u8] = include_bytes!("../assets/fonts/PJS-600.ttf");
const FONT_SANS_700: &[u8] = include_bytes!("../assets/fonts/PJS-700.ttf");
const FONT_MONO_400: &[u8] = include_bytes!("../assets/fonts/JBM-400.ttf");
const FONT_MONO_500: &[u8] = include_bytes!("../assets/fonts/JBM-500.ttf");
const FONT_MONO_600: &[u8] = include_bytes!("../assets/fonts/JBM-600.ttf");

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Face {
    R,
    M,
    SB,
    B,
    Mono,
    MonoB,
}

impl Face {
    fn idx(self) -> u8 {
        match self {
            Face::R => 0,
            Face::M => 1,
            Face::SB => 2,
            Face::B => 3,
            Face::Mono => 4,
            Face::MonoB => 5,
        }
    }
    fn is_mono(self) -> bool {
        matches!(self, Face::Mono | Face::MonoB)
    }
    fn is_bold(self) -> bool {
        matches!(self, Face::SB | Face::B | Face::MonoB)
    }
}

fn asset_png(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "arrowsInSimple" => include_bytes!("../assets/icons/icon_arrowsInSimple.png"),
        "arrowsOutSimple" => include_bytes!("../assets/icons/icon_arrowsOutSimple.png"),
        "caretDown" => include_bytes!("../assets/icons/icon_caretDown.png"),
        "caretLeft" => include_bytes!("../assets/icons/icon_caretLeft.png"),
        "caretRight" => include_bytes!("../assets/icons/icon_caretRight.png"),
        "caretUp" => include_bytes!("../assets/icons/icon_caretUp.png"),
        "check" => include_bytes!("../assets/icons/icon_check.png"),
        "clockCounterClockwise" => include_bytes!("../assets/icons/icon_clockCounterClockwise.png"),
        "copy" => include_bytes!("../assets/icons/icon_copy.png"),
        "files" => include_bytes!("../assets/icons/icon_files.png"),
        "gearSix" => include_bytes!("../assets/icons/icon_gearSix.png"),
        "globe" => include_bytes!("../assets/icons/icon_globe.png"),
        "image" => include_bytes!("../assets/icons/icon_image.png"),
        "link" => include_bytes!("../assets/icons/icon_link.png"),
        "magnifyingGlass" => include_bytes!("../assets/icons/icon_magnifyingGlass.png"),
        "palette" => include_bytes!("../assets/icons/icon_palette.png"),
        "pushPin" => include_bytes!("../assets/icons/icon_pushPin.png"),
        "pushPin_fill" => include_bytes!("../assets/icons/icon_pushPin_fill.png"),
        "signOut" => include_bytes!("../assets/icons/icon_signOut.png"),
        "textT" => include_bytes!("../assets/icons/icon_textT.png"),
        "trash" => include_bytes!("../assets/icons/icon_trash.png"),
        "x" => include_bytes!("../assets/icons/icon_x.png"),
        "downloadSimple" => include_bytes!("../assets/icons/icon_downloadSimple.png"),
        "file_file" => include_bytes!("../assets/icons/file_file.png"),
        "file_folder" => include_bytes!("../assets/icons/file_folder.png"),
        "file_archive" => include_bytes!("../assets/icons/file_archive.png"),
        "file_audio" => include_bytes!("../assets/icons/file_audio.png"),
        "file_code" => include_bytes!("../assets/icons/file_code.png"),
        "file_excel" => include_bytes!("../assets/icons/file_excel.png"),
        "file_executable" => include_bytes!("../assets/icons/file_executable.png"),
        "file_image" => include_bytes!("../assets/icons/file_image.png"),
        "file_pdf" => include_bytes!("../assets/icons/file_pdf.png"),
        "file_powerpoint" => include_bytes!("../assets/icons/file_powerpoint.png"),
        "file_text" => include_bytes!("../assets/icons/file_text.png"),
        "file_video" => include_bytes!("../assets/icons/file_video.png"),
        "file_word" => include_bytes!("../assets/icons/file_word.png"),
        _ => return None,
    })
}

struct ImageData {
    w: u32,
    h: u32,
    /// RGBA, straight alpha.
    rgba: Vec<u8>,
}

/// Ready-to-draw BGRA pixels (icons, art) kept so each frame does not
/// re-convert the same PNG. The buffer lives in `Globals` for as long as the
/// cached bitmap wrapper points at it.
struct CachedBitmap {
    w: u32,
    h: u32,
    bgra: Vec<u8>,
    bmp: *mut GpBitmap,
}

impl CachedBitmap {
    fn dispose(&mut self) {
        if !self.bmp.is_null() {
            unsafe {
                GdipDisposeImage(self.bmp as *mut GpImage);
            }
            self.bmp = null_mut();
        }
    }
}

impl Drop for CachedBitmap {
    fn drop(&mut self) {
        self.dispose();
    }
}

struct Globals {
    _token: usize,
    // private font collections: 0..4 sans 400/500/600/700, 5..7 mono 400/500/600
    _fonts: Vec<*mut GpFontCollection>,
    families: [*mut GpFontFamily; 7],
    sys_families: HashMap<u8, *mut GpFontFamily>,
    font_cache: HashMap<(u8, u8, i32), *mut GpFont>,
    brushes: HashMap<u32, *mut GpSolidFill>,
    pens: HashMap<(u32, i32), *mut GpPen>,
    text_fmts: HashMap<(u8, u8, bool), *mut GpStringFormat>,
    measure_cache: HashMap<(u8, i32), HashMap<String, f32>>,
    typo_cache: HashMap<(u8, i32), HashMap<String, f32>>,
    images: HashMap<String, ImageData>,
    bmp_cache: HashMap<String, CachedBitmap>,
    fmt_l: *mut GpStringFormat,
    fmt_c: *mut GpStringFormat,
    fmt_r: *mut GpStringFormat,
    fmt_typo_l: *mut GpStringFormat,
    fmt_typo_c: *mut GpStringFormat,
}

thread_local! {
    static GLOBALS: RefCell<Option<Globals>> = RefCell::new(None);
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

unsafe fn create_fmt(align: StringAlignment) -> *mut GpStringFormat {
    let mut fmt: *mut GpStringFormat = null_mut();
    if GdipCreateStringFormat(0, 0, &mut fmt) != 0 {
        return null_mut();
    }
    GdipSetStringFormatAlign(fmt, align);
    GdipSetStringFormatLineAlign(fmt, StringAlignmentNear);
    GdipSetStringFormatFlags(fmt, StringFormatFlagsNoWrap | StringFormatFlagsNoClip);
    GdipSetStringFormatTrimming(fmt, StringTrimmingNone);
    fmt
}

/// Typographic string format: no GDI+ layout padding, so measured widths
/// match the drawn glyph advances and caret positions land on the glyphs.
unsafe fn create_typo_fmt(valign: StringAlignment) -> *mut GpStringFormat {
    let mut fmt: *mut GpStringFormat = null_mut();
    if GdipStringFormatGetGenericTypographic(&mut fmt) != 0 || fmt.is_null() {
        return null_mut();
    }
    GdipSetStringFormatAlign(fmt, StringAlignmentNear);
    GdipSetStringFormatLineAlign(fmt, valign);
    GdipSetStringFormatFlags(
        fmt,
        StringFormatFlagsNoWrap | StringFormatFlagsNoClip | StringFormatFlagsMeasureTrailingSpaces,
    );
    GdipSetStringFormatTrimming(fmt, StringTrimmingNone);
    fmt
}

fn init_globals() -> Globals {
    unsafe {
        let input = GdiplusStartupInput {
            GdiplusVersion: 1,
            DebugEventCallback: 0,
            SuppressBackgroundThread: 0,
            SuppressExternalCodecs: 0,
        };
        let mut token: usize = 0;
        let mut output: GdiplusStartupOutput = std::mem::zeroed();
        if GdiplusStartup(&mut token, &input, &mut output) != 0 {
            // GDI+ missing: try anyway with a null token; drawing calls will be no-ops.
            token = 0;
        }
        let mut families: [*mut GpFontFamily; 7] = [null_mut(); 7];
        let mut fonts: Vec<*mut GpFontCollection> = Vec::new();
        let sources: [&[u8]; 7] = [
            FONT_SANS_400,
            FONT_SANS_500,
            FONT_SANS_600,
            FONT_SANS_700,
            FONT_MONO_400,
            FONT_MONO_500,
            FONT_MONO_600,
        ];
        for (i, src) in sources.iter().enumerate() {
            let mut coll: *mut GpFontCollection = null_mut();
            if GdipNewPrivateFontCollection(&mut coll) == 0 && !coll.is_null() {
                let ok = GdipPrivateAddMemoryFont(coll, src.as_ptr() as *const c_void, src.len() as i32) == 0;
                if ok {
                    let mut count: i32 = 0;
                    GdipGetFontCollectionFamilyCount(coll, &mut count);
                    if count > 0 {
                        let mut list: [*mut GpFontFamily; 1] = [null_mut(); 1];
                        let mut found: i32 = 0;
                        if GdipGetFontCollectionFamilyList(coll, 1, list.as_mut_ptr(), &mut found) == 0 && found > 0 {
                            families[i] = list[0];
                        }
                    }
                }
                fonts.push(coll);
            }
        }
        Globals {
            _token: token,
            _fonts: fonts,
            families,
            sys_families: HashMap::new(),
            font_cache: HashMap::new(),
            brushes: HashMap::new(),
            pens: HashMap::new(),
            text_fmts: HashMap::new(),
            measure_cache: HashMap::new(),
            typo_cache: HashMap::new(),
            images: HashMap::new(),
            bmp_cache: HashMap::new(),
            fmt_l: create_fmt(StringAlignmentNear),
            fmt_c: create_fmt(StringAlignmentCenter),
            fmt_r: create_fmt(StringAlignmentFar),
            fmt_typo_l: create_typo_fmt(StringAlignmentNear),
            fmt_typo_c: create_typo_fmt(StringAlignmentCenter),
        }
    }
}

fn with_globals<T>(f: impl FnOnce(&mut Globals) -> T) -> T {
    GLOBALS.with(|cell| {
        let mut b = cell.borrow_mut();
        if b.is_none() {
            *b = Some(init_globals());
        }
        f(b.as_mut().unwrap())
    })
}

/// Shared solid brush for a colour. Brushes are immutable, so one per colour
/// can be reused for every shape and text call.
fn solid_brush(color: u32) -> *mut GpSolidFill {
    with_globals(|g| {
        if let Some(b) = g.brushes.get(&color) {
            return *b;
        }
        if g.brushes.len() >= 512 {
            unsafe {
                let old: Vec<*mut GpSolidFill> = g.brushes.drain().map(|(_, b)| b).collect();
                for b in old {
                    GdipDeleteBrush(b as *mut GpBrush);
                }
            }
        }
        let mut b: *mut GpSolidFill = null_mut();
        if unsafe { GdipCreateSolidFill(color, &mut b) } != 0 {
            return null_mut();
        }
        g.brushes.insert(color, b);
        b
    })
}

/// Shared pen for a colour and width. Pens are immutable, so one per
/// (colour, width) is reused for every stroke instead of being created and
/// deleted each frame.
fn solid_pen(color: u32, width: f32) -> *mut GpPen {
    let wk = (width * 100.0).round() as i32;
    with_globals(|g| {
        if let Some(p) = g.pens.get(&(color, wk)) {
            return *p;
        }
        if g.pens.len() >= 128 {
            unsafe {
                let old: Vec<*mut GpPen> = g.pens.drain().map(|(_, p)| p).collect();
                for p in old {
                    GdipDeletePen(p);
                }
            }
        }
        let mut pen: *mut GpPen = null_mut();
        if unsafe { GdipCreatePen1(color, width.max(0.5), UnitPixel, &mut pen) } != 0 {
            return null_mut();
        }
        g.pens.insert((color, wk), pen);
        pen
    })
}

/// Drops every cached bitmap.
fn clear_bmp_cache(gl: &mut Globals) {
    gl.bmp_cache.clear();
}

/// GpBitmap wrapper for a cached BGRA buffer, created once on first use.
fn cached_bmp(key: &str) -> Option<(*mut GpBitmap, u32, u32)> {
    with_globals(|gl| {
        let b = gl.bmp_cache.get_mut(key)?;
        if b.bmp.is_null() {
            let mut bmp: *mut GpBitmap = null_mut();
            if unsafe {
                GdipCreateBitmapFromScan0(
                    b.w as i32,
                    b.h as i32,
                    (b.w * 4) as i32,
                    ARGB32,
                    b.bgra.as_ptr(),
                    &mut bmp,
                )
            } != 0
                || bmp.is_null()
            {
                return None;
            }
            b.bmp = bmp;
        }
        Some((b.bmp, b.w, b.h))
    })
}

/// Shared string format for (horizontal align, vertical align, ellipsis).
fn text_format(align: u8, valign: u8, ellipsis: bool) -> *mut GpStringFormat {
    with_globals(|g| {
        let key = (align, valign, ellipsis);
        if let Some(f) = g.text_fmts.get(&key) {
            return *f;
        }
        unsafe {
            let mut fmt: *mut GpStringFormat = null_mut();
            if GdipCreateStringFormat(0, 0, &mut fmt) != 0 || fmt.is_null() {
                return null_mut();
            }
            let a = match align {
                C => StringAlignmentCenter,
                F => StringAlignmentFar,
                _ => StringAlignmentNear,
            };
            let v = match valign {
                C => StringAlignmentCenter,
                F => StringAlignmentFar,
                _ => StringAlignmentNear,
            };
            GdipSetStringFormatAlign(fmt, a);
            GdipSetStringFormatLineAlign(fmt, v);
            if ellipsis {
                GdipSetStringFormatTrimming(fmt, StringTrimmingEllipsisCharacter);
                GdipSetStringFormatFlags(fmt, StringFormatFlagsNoWrap);
            } else {
                GdipSetStringFormatTrimming(fmt, StringTrimmingNone);
                GdipSetStringFormatFlags(fmt, StringFormatFlagsNoWrap | StringFormatFlagsNoClip);
            }
            g.text_fmts.insert(key, fmt);
            fmt
        }
    })
}

/// Script class used to choose a fallback system font when the embedded
/// Latin fonts have no glyphs for the text.
fn script_of(text: &str) -> u8 {
    let mut has_cjk = false;
    let mut has_kana = false;
    let mut has_hangul = false;
    let mut has_rtl = false;
    let mut has_indic = false;
    let mut has_thai = false;
    let mut other = false;
    for ch in text.chars() {
        let c = ch as u32;
        if c < 0x0250 || (0x2010..=0x2027).contains(&c) {
            continue;
        }
        if (0x3040..=0x30FF).contains(&c) {
            has_kana = true;
        } else if (0x4E00..=0x9FFF).contains(&c) || (0x3400..=0x4DBF).contains(&c) {
            has_cjk = true;
        } else if (0xAC00..=0xD7AF).contains(&c) || (0x1100..=0x11FF).contains(&c) {
            has_hangul = true;
        } else if (0x0590..=0x06FF).contains(&c) || (0x0750..=0x077F).contains(&c) {
            has_rtl = true;
        } else if (0x0900..=0x0DFF).contains(&c) {
            has_indic = true;
        } else if (0x0E00..=0x0E7F).contains(&c) {
            has_thai = true;
        } else if (0x2000..=0x2BFF).contains(&c) || (0x1F000..=0x1FAFF).contains(&c) {
            // punctuation, arrows, symbols, emoji: Segoe UI / Segoe UI Emoji
            other = true;
        } else if c >= 0x2E80 && c <= 0x9FFF {
            has_cjk = true;
        } else {
            other = true;
        }
    }
    if has_kana {
        return 2;
    }
    if has_cjk {
        return 1;
    }
    if has_hangul {
        return 3;
    }
    if has_rtl {
        return 4;
    }
    if has_indic {
        return 5;
    }
    if has_thai {
        return 6;
    }
    if other {
        return 7;
    }
    0
}

unsafe fn system_family(g: &mut Globals, script: u8, mono: bool) -> *mut GpFontFamily {
    if let Some(f) = g.sys_families.get(&script) {
        return *f;
    }
    let names: &[&str] = if mono {
        &["Consolas", "Cascadia Mono", "Courier New"]
    } else {
        match script {
            2 => &["Yu Gothic UI", "Meiryo UI", "MS UI Gothic", "Segoe UI"],
            1 => &["Microsoft YaHei UI", "Microsoft YaHei", "SimSun", "Segoe UI"],
            3 => &["Malgun Gothic", "Segoe UI"],
            4 => &["Tahoma", "Segoe UI", "Arial"],
            5 => &["Nirmala UI", "Segoe UI"],
            6 => &["Leelawadee UI", "Tahoma", "Segoe UI"],
            7 => &["Segoe UI Symbol", "Segoe UI", "Arial"],
            _ => &["Segoe UI", "Tahoma", "Arial"],
        }
    };
    let mut fam: *mut GpFontFamily = null_mut();
    for name in names {
        let w = wide(name);
        let mut f: *mut GpFontFamily = null_mut();
        if GdipCreateFontFamilyFromName(w.as_ptr(), null_mut(), &mut f) == 0 && !f.is_null() {
            fam = f;
            break;
        }
    }
    g.sys_families.insert(script, fam);
    fam
}

unsafe fn font_for(g: &mut Globals, face: Face, px: f32, text: &str) -> *mut GpFont {
    let px_key = (px * 100.0).round() as i32;
    let script = script_of(text);
    let key = (face.idx(), script, px_key);
    if let Some(f) = g.font_cache.get(&key) {
        return *f;
    }
    let mut font: *mut GpFont = null_mut();
    if script == 0 {
        let fam = g.families[face.idx() as usize];
        if !fam.is_null() {
            GdipCreateFont(fam, px, 0, UnitPixel, &mut font);
        }
    }
    if font.is_null() {
        let fam = system_family(g, if script == 0 { 7 } else { script }, face.is_mono());
        if !fam.is_null() {
            let style = if face.is_bold() { FontStyleBold } else { 0 };
            let size = if face.is_mono() { px * 0.94 } else { px };
            GdipCreateFont(fam, size, style, UnitPixel, &mut font);
        }
    }
    g.font_cache.insert(key, font);
    font
}

fn load_asset_image(name: &str) -> Option<ImageData> {
    let bytes = asset_png(name)?;
    let img = image::load_from_memory(bytes).ok()?;
    let rgba = img.to_rgba8();
    Some(ImageData {
        w: rgba.width(),
        h: rgba.height(),
        rgba: rgba.into_raw(),
    })
}

// ---------------------------------------------------------------------------
// Colour helpers
// ---------------------------------------------------------------------------

#[inline]
pub fn rgb(rgb: u32, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    (a << 24) | (rgb & 0x00FF_FFFF)
}

#[inline]
pub fn rgba(r: u8, g: u8, b: u8, alpha: f32) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    (a << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

#[inline]
pub fn white(alpha: f32) -> u32 {
    rgb(0xFFFFFF, alpha)
}

#[inline]
pub fn black(alpha: f32) -> u32 {
    rgb(0x000000, alpha)
}

/// Creates a GDI+ bitmap that borrows BGRA pixels. The caller must keep the
/// buffer alive for as long as the bitmap exists and free it with `free_bitmap`.
pub fn make_bgra_bitmap(w: u32, h: u32, bgra: &[u8]) -> *mut c_void {
    if w == 0 || h == 0 || bgra.len() < (w * h * 4) as usize {
        return null_mut();
    }
    let mut bmp: *mut GpBitmap = null_mut();
    unsafe {
        if GdipCreateBitmapFromScan0(
            w as i32,
            h as i32,
            (w * 4) as i32,
            ARGB32,
            bgra.as_ptr(),
            &mut bmp,
        ) != 0
        {
            return null_mut();
        }
    }
    bmp as *mut c_void
}

/// Frees a bitmap made by `make_bgra_bitmap`.
pub fn free_bitmap(bmp: *mut c_void) {
    if !bmp.is_null() {
        unsafe {
            GdipDisposeImage(bmp as *mut GpImage);
        }
    }
}

// ---------------------------------------------------------------------------
// Gfx
// ---------------------------------------------------------------------------

pub struct Gfx {
    g: *mut GpGraphics,
    /// Translation of the current base (blade-local to client) matrix.
    base: Cell<(f32, f32)>,
}

impl Drop for Gfx {
    fn drop(&mut self) {
        unsafe {
            if !self.g.is_null() {
                GdipDeleteGraphics(self.g);
            }
        }
    }
}

impl Gfx {
    /// Creates a GDI+ context on an HDC and applies the app's rendering modes.
    pub fn new(hdc: HDC) -> Gfx {
        let mut g: *mut GpGraphics = null_mut();
        with_globals(|_| {});
        unsafe {
            if GdipCreateFromHDC(hdc, &mut g) != 0 {
                g = null_mut();
            }
            if !g.is_null() {
                GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
                GdipSetTextRenderingHint(g, TextRenderingHintAntiAliasGridFit);
                GdipSetInterpolationMode(g, InterpolationModeHighQualityBilinear);
                GdipSetPixelOffsetMode(g, PixelOffsetModeHighQuality);
            }
        }
        Gfx { g, base: Cell::new((0.0, 0.0)) }
    }

    /// Creates a context that draws into caller-owned 32 bpp premultiplied
    /// BGRA pixels (for `UpdateLayeredWindow`). Pair with `free_bitmap`.
    pub fn new_layer(pixels: *mut c_void, w: i32, h: i32) -> Option<(Gfx, *mut c_void)> {
        if pixels.is_null() || w <= 0 || h <= 0 {
            return None;
        }
        with_globals(|_| {});
        unsafe {
            let mut bmp: *mut GpBitmap = null_mut();
            if GdipCreateBitmapFromScan0(w, h, w * 4, PARGB32, pixels as *const u8, &mut bmp) != 0
                || bmp.is_null()
            {
                return None;
            }
            let mut gp: *mut GpGraphics = null_mut();
            if GdipGetImageGraphicsContext(bmp as *mut GpImage, &mut gp) != 0 || gp.is_null() {
                GdipDisposeImage(bmp as *mut GpImage);
                return None;
            }
            GdipSetSmoothingMode(gp, SmoothingModeAntiAlias);
            GdipSetTextRenderingHint(gp, TextRenderingHintAntiAliasGridFit);
            GdipSetInterpolationMode(gp, InterpolationModeHighQualityBilinear);
            GdipSetPixelOffsetMode(gp, PixelOffsetModeHighQuality);
            Some((
                Gfx { g: gp, base: Cell::new((0.0, 0.0)) },
                bmp as *mut c_void,
            ))
        }
    }

    pub fn clear(&self, color: u32) {
        if !self.g.is_null() {
            unsafe {
                GdipGraphicsClear(self.g, color);
            }
        }
    }

    fn save(&self) -> u32 {
        let mut st: u32 = 0;
        unsafe {
            GdipSaveGraphics(self.g, &mut st);
        }
        st
    }
    fn restore(&self, st: u32) {
        unsafe {
            GdipRestoreGraphics(self.g, st);
        }
    }

    pub fn clip_rect(&self, x: f32, y: f32, w: f32, h: f32) {
        if !self.g.is_null() {
            unsafe {
                GdipSetClipRect(self.g, x, y, w, h, CombineModeIntersect);
            }
        }
    }

    /// Intersects the current clip with a rounded rectangle.
    pub fn clip_corners(&self, x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32) {
        if self.g.is_null() {
            return;
        }
        unsafe {
            let p = self.make_round_path(x, y, w, h, tl, tr, br, bl);
            if !p.is_null() {
                GdipSetClipPath(self.g, p, CombineModeIntersect);
                GdipDeletePath(p);
            }
        }
    }

    /// Folder-card flap: the tabbed silhouette from the original folder icon
    /// (viewBox 240x74) stretched to the given box.
    pub fn fill_flap(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        if self.g.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        let sx = w / 240.0;
        let sy = h / 74.0;
        let px = |v: f32| x + v * sx;
        let py = |v: f32| y + v * sy;
        unsafe {
            let mut p: *mut GpPath = null_mut();
            if GdipCreatePath(FillModeAlternate, &mut p) != 0 || p.is_null() {
                return;
            }
            GdipAddPathLine(p, px(0.0), py(74.0), px(0.0), py(6.0));
            GdipAddPathBezier(p, px(0.0), py(6.0), px(0.0), py(2.0), px(2.0), py(0.0), px(6.0), py(0.0));
            GdipAddPathLine(p, px(6.0), py(0.0), px(64.0), py(0.0));
            GdipAddPathBezier(p, px(64.0), py(0.0), px(74.0), py(0.0), px(80.0), py(6.0), px(85.0), py(12.0));
            GdipAddPathBezier(p, px(85.0), py(12.0), px(90.0), py(18.0), px(96.0), py(24.0), px(106.0), py(24.0));
            GdipAddPathLine(p, px(106.0), py(24.0), px(234.0), py(24.0));
            GdipAddPathBezier(p, px(234.0), py(24.0), px(238.0), py(24.0), px(240.0), py(26.0), px(240.0), py(30.0));
            GdipAddPathLine(p, px(240.0), py(30.0), px(240.0), py(74.0));
            GdipAddPathLine(p, px(240.0), py(74.0), px(0.0), py(74.0));
            let b = solid_brush(color);
            if !b.is_null() {
                GdipFillPath(self.g, b as *mut GpBrush, p);
            }
            GdipDeletePath(p);
        }
    }

    // ---- shapes -------------------------------------------------------------

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        if self.g.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        let b = solid_brush(color);
        if !b.is_null() {
            unsafe {
                GdipFillRectangle(self.g, b as *mut GpBrush, x, y, w, h);
            }
        }
    }

    /// Fills a closed polygon (device pixels) with antialiasing.
    pub fn fill_polygon(&self, pts: &[(f32, f32)], color: u32) {
        if self.g.is_null() || pts.len() < 3 {
            return;
        }
        unsafe {
            let mut p: *mut GpPath = null_mut();
            if GdipCreatePath(FillModeAlternate, &mut p) != 0 || p.is_null() {
                return;
            }
            GdipAddPathLine(p, pts[0].0, pts[0].1, pts[1].0, pts[1].1);
            for i in 1..pts.len() - 1 {
                GdipAddPathLine(p, pts[i].0, pts[i].1, pts[i + 1].0, pts[i + 1].1);
            }
            GdipClosePathFigure(p);
            let b = solid_brush(color);
            if !b.is_null() {
                GdipFillPath(self.g, b as *mut GpBrush, p);
            }
            GdipDeletePath(p);
        }
    }

    /// Fills the closed edge bar: a strip `depth` thick that sits flush on the
    /// screen edge, with the free side rounded over `taper` of its length.
    /// `map` turns (away from edge, along edge) into device pixels.
    pub fn fill_edge_bar<F: Fn(f32, f32) -> (f32, f32)>(
        &self,
        map: F,
        depth: f32,
        half: f32,
        taper: f32,
        color: u32,
    ) {
        if self.g.is_null() || depth <= 0.0 || half <= 0.0 {
            return;
        }
        // Cubic Bezier constant for a quarter circle.
        let k = 0.552_284_8f32;
        let d = depth;
        let l = half;
        let t = taper.clamp(0.0, l);
        let p0 = map(0.0, -l);
        let c1 = map(k * d, -l);
        let c2 = map(d, -l + t - k * t);
        let p3 = map(d, -l + t);
        let p4 = map(d, l - t);
        let c3 = map(d, l - t + k * t);
        let c4 = map(k * d, l);
        let p5 = map(0.0, l);
        unsafe {
            let mut p: *mut GpPath = null_mut();
            if GdipCreatePath(FillModeAlternate, &mut p) != 0 || p.is_null() {
                return;
            }
            GdipAddPathBezier(p, p0.0, p0.1, c1.0, c1.1, c2.0, c2.1, p3.0, p3.1);
            GdipAddPathLine(p, p3.0, p3.1, p4.0, p4.1);
            GdipAddPathBezier(p, p4.0, p4.1, c3.0, c3.1, c4.0, c4.1, p5.0, p5.1);
            GdipClosePathFigure(p);
            let b = solid_brush(color);
            if !b.is_null() {
                GdipFillPath(self.g, b as *mut GpBrush, p);
            }
            GdipDeletePath(p);
        }
    }

    fn make_round_path(&self, x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32) -> *mut GpPath {
        unsafe {
            let mut p: *mut GpPath = null_mut();
            if GdipCreatePath(FillModeAlternate, &mut p) != 0 || p.is_null() {
                return null_mut();
            }
            let r = |v: f32, lim: f32| v.max(0.0).min(lim);
            let tl = r(tl, w / 2.0).min(h / 2.0);
            let tr = r(tr, w / 2.0).min(h / 2.0);
            let br = r(br, w / 2.0).min(h / 2.0);
            let bl = r(bl, w / 2.0).min(h / 2.0);
            // top edge
            GdipAddPathLine(p, x + tl, y, x + w - tr, y);
            if tr > 0.0 {
                GdipAddPathArc(p, x + w - 2.0 * tr, y, 2.0 * tr, 2.0 * tr, 270.0, 90.0);
            }
            // right edge
            GdipAddPathLine(p, x + w, y + tr, x + w, y + h - br);
            if br > 0.0 {
                GdipAddPathArc(p, x + w - 2.0 * br, y + h - 2.0 * br, 2.0 * br, 2.0 * br, 0.0, 90.0);
            }
            // bottom edge
            GdipAddPathLine(p, x + w - br, y + h, x + bl, y + h);
            if bl > 0.0 {
                GdipAddPathArc(p, x, y + h - 2.0 * bl, 2.0 * bl, 2.0 * bl, 90.0, 90.0);
            }
            // left edge
            GdipAddPathLine(p, x, y + h - bl, x, y + tl);
            if tl > 0.0 {
                GdipAddPathArc(p, x, y, 2.0 * tl, 2.0 * tl, 180.0, 90.0);
            }
            p
        }
    }

    pub fn fill_round(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32) {
        self.fill_corners(x, y, w, h, r, r, r, r, color);
    }

    pub fn fill_corners(&self, x: f32, y: f32, w: f32, h: f32, tl: f32, tr: f32, br: f32, bl: f32, color: u32) {
        if self.g.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        unsafe {
            let p = self.make_round_path(x, y, w, h, tl, tr, br, bl);
            if p.is_null() {
                return;
            }
            let b = solid_brush(color);
            if !b.is_null() {
                GdipFillPath(self.g, b as *mut GpBrush, p);
            }
            GdipDeletePath(p);
        }
    }

    pub fn stroke_round(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32, width: f32) {
        if self.g.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        unsafe {
            let inset = width / 2.0;
            let p = self.make_round_path(x + inset, y + inset, w - width, h - width, r, r, r, r);
            if p.is_null() {
                return;
            }
            let pen = solid_pen(color, width);
            if !pen.is_null() {
                GdipDrawPath(self.g, pen, p);
            }
            GdipDeletePath(p);
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, color: u32) {
        if self.g.is_null() {
            return;
        }
        let b = solid_brush(color);
        if !b.is_null() {
            unsafe {
                GdipFillEllipse(self.g, b as *mut GpBrush, cx - r, cy - r, r * 2.0, r * 2.0);
            }
        }
    }

    pub fn fill_ellipse(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        if self.g.is_null() {
            return;
        }
        let b = solid_brush(color);
        if !b.is_null() {
            unsafe {
                GdipFillEllipse(self.g, b as *mut GpBrush, x, y, w, h);
            }
        }
    }

    /// Soft radial gradient glow: stacked ellipses whose alpha accumulates to
    /// a smooth `(1 - t)^2.2` falloff from the centre to the ellipse edge.
    pub fn radial_glow(&self, cx: f32, cy: f32, rx: f32, ry: f32, color_rgb: u32, peak: f32) {
        if self.g.is_null() || rx <= 0.0 || ry <= 0.0 || peak <= 0.0 {
            return;
        }
        let peak = peak.clamp(0.0, 1.0);
        let rgb = color_rgb & 0x00FF_FFFF;
        let a = (peak * 255.0).round() as u32;
        let center = (a << 24) | rgb;
        let edge = rgb; // fully transparent at the boundary
        unsafe {
            let mut p: *mut GpPath = null_mut();
            if GdipCreatePath(FillModeAlternate, &mut p) != 0 || p.is_null() {
                return;
            }
            GdipAddPathEllipse(p, cx - rx, cy - ry, rx * 2.0, ry * 2.0);
            GdipClosePathFigure(p);
            let mut brush: *mut GpPathGradient = null_mut();
            if GdipCreatePathGradientFromPath(p, &mut brush) == 0 && !brush.is_null() {
                GdipSetPathGradientCenterColor(brush, center);
                let mut count: i32 = 1;
                GdipSetPathGradientSurroundColorsWithCount(brush, &edge, &mut count);
                GdipFillPath(self.g, brush as *mut GpBrush, p);
                GdipDeleteBrush(brush as *mut GpBrush);
            }
            GdipDeletePath(p);
        }
    }

    /// Dashed rounded-rect outline drawn as one path with round caps and
    /// round joins, so the corners stay smooth. Dash and gap are in pixels.
    #[allow(clippy::too_many_arguments)]
    pub fn stroke_dashed_round(
        &self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        r: f32,
        color: u32,
        width: f32,
        dash: f32,
        gap: f32,
    ) {
        if self.g.is_null() || w <= width || h <= width || width <= 0.0 {
            return;
        }
        unsafe {
            let inset = width / 2.0;
            let p = self.make_round_path(x + inset, y + inset, w - width, h - width, r, r, r, r);
            if p.is_null() {
                return;
            }
            let mut pen: *mut GpPen = null_mut();
            if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 {
                let pattern: [f32; 2] = [(dash / width).max(0.1), (gap / width).max(0.1)];
                GdipSetPenDashArray(pen, pattern.as_ptr(), 2);
                GdipSetPenDashCap197819(pen, DashCapRound);
                GdipSetPenLineJoin(pen, LineJoinRound);
                GdipDrawPath(self.g, pen, p);
                GdipDeletePen(pen);
            }
            GdipDeletePath(p);
        }
    }

    /// Strokes the first `progress` (0..1) of a polyline with round caps.
    /// Used for the animated copy checkmark.
    pub fn stroke_polyline_round(&self, pts: &[(f32, f32)], color: u32, width: f32, progress: f32) {
        if self.g.is_null() || pts.len() < 2 || progress <= 0.0 || width <= 0.0 {
            return;
        }
        let mut total = 0.0f32;
        for w in pts.windows(2) {
            total += ((w[1].0 - w[0].0).powi(2) + (w[1].1 - w[0].1).powi(2)).sqrt();
        }
        if total <= 0.0 {
            return;
        }
        let mut remain = total * progress.clamp(0.0, 1.0);
        let mut out: Vec<(f32, f32)> = Vec::with_capacity(pts.len());
        out.push(pts[0]);
        for w in pts.windows(2) {
            let (x0, y0) = w[0];
            let (x1, y1) = w[1];
            let seg = ((x1 - x0).powi(2) + (y1 - y0).powi(2)).sqrt();
            if remain >= seg {
                out.push((x1, y1));
                remain -= seg;
            } else {
                let t = remain / seg.max(1e-5);
                out.push((x0 + (x1 - x0) * t, y0 + (y1 - y0) * t));
                break;
            }
        }
        unsafe {
            let mut pen: *mut GpPen = null_mut();
            if GdipCreatePen1(color, width, UnitPixel, &mut pen) == 0 {
                GdipSetPenStartCap(pen, LineCapRound);
                GdipSetPenEndCap(pen, LineCapRound);
                GdipSetPenLineJoin(pen, LineJoinRound);
                for w in out.windows(2) {
                    GdipDrawLine(self.g, pen, w[0].0, w[0].1, w[1].0, w[1].1);
                }
                GdipDeletePen(pen);
            }
        }
    }

    /// Vertical linear gradient.
    pub fn gradient_v(&self, x: f32, y: f32, w: f32, h: f32, top: u32, bottom: u32) {
        if self.g.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        unsafe {
            let p1 = PointF { X: x, Y: y };
            let p2 = PointF { X: x, Y: y + h };
            let mut brush: *mut GpLineGradient = null_mut();
            if GdipCreateLineBrush(&p1, &p2, top, bottom, WrapModeTile, &mut brush) == 0 {
                GdipFillRectangle(self.g, brush as *mut GpBrush, x, y, w, h);
                GdipDeleteBrush(brush as *mut GpBrush);
            }
        }
    }

    /// Horizontal linear gradient.
    pub fn gradient_h(&self, x: f32, y: f32, w: f32, h: f32, left: u32, right: u32) {
        if self.g.is_null() || w <= 0.0 || h <= 0.0 {
            return;
        }
        unsafe {
            let p1 = PointF { X: x, Y: y };
            let p2 = PointF { X: x + w, Y: y };
            let mut brush: *mut GpLineGradient = null_mut();
            if GdipCreateLineBrush(&p1, &p2, left, right, WrapModeTile, &mut brush) == 0 {
                GdipFillRectangle(self.g, brush as *mut GpBrush, x, y, w, h);
                GdipDeleteBrush(brush as *mut GpBrush);
            }
        }
    }

    /// Soft drop shadow behind a rounded rectangle (a few stacked translucent layers).
    pub fn soft_shadow(&self, x: f32, y: f32, w: f32, h: f32, r: f32, spread: f32, alpha: f32) {
        for i in (1..=4).rev() {
            let t = i as f32 / 4.0;
            let e = spread * t;
            self.fill_round(x - e, y - e + 2.0, w + 2.0 * e, h + 2.0 * e, r + e, black(alpha * 0.28 * (1.0 - t * 0.65)));
        }
    }

    // ---- transforms (for the fanned folder stacks) -----------------------

    pub fn save_state(&self) -> u32 {
        self.save()
    }
    pub fn restore_state(&self, st: u32) {
        self.restore(st);
    }
    pub fn translate(&self, dx: f32, dy: f32) {
        unsafe {
            GdipTranslateWorldTransform(self.g, dx, dy, MatrixOrderPrepend);
        }
    }
    pub fn rotate(&self, deg: f32) {
        unsafe {
            GdipRotateWorldTransform(self.g, deg, MatrixOrderPrepend);
        }
    }
    pub fn scale_world(&self, sc: f32) {
        unsafe {
            GdipScaleWorldTransform(self.g, sc, sc, MatrixOrderPrepend);
        }
    }

    /// Replaces the world transform with an explicit affine matrix
    /// `[m0 m1; m2 m3] + (dx, dy)`. Incremental transforms accumulate float
    /// and order errors, so scrolling or repainting under one drift; a fresh
    /// matrix per element is always exact and independent of earlier draws.
    fn set_world(&self, m0: f32, m1: f32, m2: f32, m3: f32, dx: f32, dy: f32) {
        if self.g.is_null() {
            return;
        }
        unsafe {
            let mut m: *mut Matrix = null_mut();
            if GdipCreateMatrix2(m0, m1, m2, m3, dx, dy, &mut m) == 0 && !m.is_null() {
                GdipSetWorldTransform(self.g, m);
                GdipDeleteMatrix(m);
            }
        }
    }

    /// Sets the base translation (blade-local to client coords) and resets
    /// any rotation or scale.
    pub fn set_base(&self, dx: f32, dy: f32) {
        self.base.set((dx, dy));
        self.set_world(1.0, 0.0, 0.0, 1.0, dx, dy);
    }

    /// Places `(cx, cy)` (blade-local) at the origin of the current drawing
    /// coordinate system, rotated by `deg` and scaled by `sc`.
    pub fn set_local(&self, cx: f32, cy: f32, deg: f32, sc: f32) {
        let (sin, cos) = deg.to_radians().sin_cos();
        let (bx, by) = self.base.get();
        self.set_world(sc * cos, sc * sin, -sc * sin, sc * cos, cx + bx, cy + by);
    }

    /// Scales by `k` around the blade-local point `(cx, cy)`.
    pub fn set_scale_about(&self, cx: f32, cy: f32, k: f32) {
        let (bx, by) = self.base.get();
        self.set_world(k, 0.0, 0.0, k, cx * (1.0 - k) + bx, cy * (1.0 - k) + by);
    }

    /// Draws an image cropped to fill a rounded rect (no distortion).
    pub fn draw_bgra_cover_round(&self, w: u32, h: u32, bgra: &[u8], x: f32, y: f32, dw: f32, dh: f32, r: f32) {
        if self.g.is_null() || w == 0 || h == 0 || dw <= 0.0 || dh <= 0.0 || bgra.len() < (w * h * 4) as usize {
            return;
        }
        unsafe {
            let st = self.save();
            let p = self.make_round_path(x, y, dw, dh, r, r, r, r);
            if !p.is_null() {
                GdipSetClipPath(self.g, p, CombineModeIntersect);
                GdipDeletePath(p);
                let mut bmp: *mut GpBitmap = null_mut();
                if GdipCreateBitmapFromScan0(w as i32, h as i32, (w * 4) as i32, ARGB32, bgra.as_ptr(), &mut bmp) == 0 && !bmp.is_null() {
                    let src_aspect = w as f32 / h as f32;
                    let dst_aspect = dw / dh;
                    let (sx, sy, sw, sh) = if src_aspect > dst_aspect {
                        let cw = h as f32 * dst_aspect;
                        ((w as f32 - cw) / 2.0, 0.0, cw, h as f32)
                    } else {
                        let ch = w as f32 / dst_aspect;
                        (0.0, (h as f32 - ch) / 2.0, w as f32, ch)
                    };
                    GdipDrawImageRectRect(
                        self.g,
                        bmp as *mut GpImage,
                        x,
                        y,
                        dw,
                        dh,
                        sx,
                        sy,
                        sw,
                        sh,
                        UnitPixel,
                        std::ptr::null(),
                        0,
                        null_mut(),
                    );
                    GdipDisposeImage(bmp as *mut GpImage);
                }
            }
            self.restore(st);
        }
    }

    // ---- bitmaps / icons -----------------------------------------------------

    /// Draws straight-alpha RGBA pixels (BGRA byte order) at a destination rect.
    pub fn draw_bgra(&self, w: u32, h: u32, bgra: &[u8], x: f32, y: f32, dw: f32, dh: f32) {
        if self.g.is_null() || w == 0 || h == 0 || bgra.len() < (w * h * 4) as usize {
            return;
        }
        unsafe {
            let mut bmp: *mut GpBitmap = null_mut();
            if GdipCreateBitmapFromScan0(w as i32, h as i32, (w * 4) as i32, ARGB32, bgra.as_ptr(), &mut bmp) != 0 || bmp.is_null() {
                return;
            }
            GdipDrawImageRectRect(
                self.g,
                bmp as *mut GpImage,
                x,
                y,
                dw,
                dh,
                0.0,
                0.0,
                w as f32,
                h as f32,
                UnitPixel,
                std::ptr::null(),
                0,
                null_mut(),
            );
            GdipDisposeImage(bmp as *mut GpImage);
        }
    }

    /// Switches between fast bilinear filtering (for scaled thumbnails and
    /// images) and the high-quality mode used for everything else.
    fn fast_image_mode(&self, on: bool) {
        if self.g.is_null() {
            return;
        }
        unsafe {
            GdipSetInterpolationMode(
                self.g,
                if on { InterpolationModeBilinear } else { InterpolationModeHighQualityBilinear },
            );
        }
    }

    /// Draws a bitmap that is owned by the globals cache (no copy, no dispose).
    fn draw_bitmap(&self, bmp: *mut GpBitmap, iw: u32, ih: u32, x: f32, y: f32, dw: f32, dh: f32) {
        if self.g.is_null() || bmp.is_null() || dw <= 0.0 || dh <= 0.0 {
            return;
        }
        self.fast_image_mode(true);
        unsafe {
            GdipDrawImageRectRect(
                self.g,
                bmp as *mut GpImage,
                x,
                y,
                dw,
                dh,
                0.0,
                0.0,
                iw as f32,
                ih as f32,
                UnitPixel,
                std::ptr::null(),
                0,
                null_mut(),
            );
        }
        self.fast_image_mode(false);
    }

    /// Draws a BGRA bitmap owned by a thumbnail, clipped to a rounded rect
    /// and cropped to cover the rect (no distortion).
    pub fn draw_bitmap_cover_round(&self, bmp: *mut c_void, w: u32, h: u32, x: f32, y: f32, dw: f32, dh: f32, r: f32) {
        if self.g.is_null() || bmp.is_null() || w == 0 || h == 0 || dw <= 0.0 || dh <= 0.0 {
            return;
        }
        self.fast_image_mode(true);
        unsafe {
            let st = self.save();
            let p = self.make_round_path(x, y, dw, dh, r, r, r, r);
            if !p.is_null() {
                GdipSetClipPath(self.g, p, CombineModeIntersect);
                GdipDeletePath(p);
                let src_aspect = w as f32 / h as f32;
                let dst_aspect = dw / dh;
                let (sx, sy, sw, sh) = if src_aspect > dst_aspect {
                    let cw = h as f32 * dst_aspect;
                    ((w as f32 - cw) / 2.0, 0.0, cw, h as f32)
                } else {
                    let ch = w as f32 / dst_aspect;
                    (0.0, (h as f32 - ch) / 2.0, w as f32, ch)
                };
                GdipDrawImageRectRect(
                    self.g,
                    bmp as *mut GpImage,
                    x,
                    y,
                    dw,
                    dh,
                    sx,
                    sy,
                    sw,
                    sh,
                    UnitPixel,
                    std::ptr::null(),
                    0,
                    null_mut(),
                );
            }
            self.restore(st);
        }
        self.fast_image_mode(false);
    }

    /// Draws a BGRA bitmap owned by a thumbnail, clipped to a rounded rect.
    pub fn draw_bitmap_round(&self, bmp: *mut c_void, w: u32, h: u32, x: f32, y: f32, dw: f32, dh: f32, r: f32) {
        if self.g.is_null() || bmp.is_null() || dw <= 0.0 || dh <= 0.0 {
            return;
        }
        self.fast_image_mode(true);
        unsafe {
            let st = self.save();
            let p = self.make_round_path(x, y, dw, dh, r, r, r, r);
            if !p.is_null() {
                GdipSetClipPath(self.g, p, CombineModeIntersect);
                GdipDeletePath(p);
                GdipDrawImageRectRect(
                    self.g,
                    bmp as *mut GpImage,
                    x,
                    y,
                    dw,
                    dh,
                    0.0,
                    0.0,
                    w as f32,
                    h as f32,
                    UnitPixel,
                    std::ptr::null(),
                    0,
                    null_mut(),
                );
            }
            self.restore(st);
        }
        self.fast_image_mode(false);
    }

    /// Draws an offscreen layer bitmap clipped to the blade-local rectangle
    /// `(cx, cy, cw, ch)`. The visible sub-rectangle is drawn through an
    /// explicit source rectangle instead of the Graphics clip region, so a
    /// tall cached body can never paint outside the scroll viewport.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_cached_clipped(
        &self,
        bmp: *mut c_void,
        w: i32,
        h: i32,
        x: f32,
        y: f32,
        clip: (f32, f32, f32, f32),
        scaled: bool,
    ) {
        if self.g.is_null() || bmp.is_null() || w <= 0 || h <= 0 {
            return;
        }
        let (clip_x, clip_y, clip_w, clip_h) = clip;
        let mut x0 = x.max(clip_x);
        let mut y0 = y.max(clip_y);
        let mut x1 = (x + w as f32).min(clip_x + clip_w);
        let mut y1 = (y + h as f32).min(clip_y + clip_h);
        if !scaled {
            // 1:1 pixel copy: keep the visible sub-rectangle on whole pixels.
            x0 = x0.ceil();
            y0 = y0.ceil();
            x1 = x1.floor();
            y1 = y1.floor();
        }
        if x1 <= x0 || y1 <= y0 {
            return;
        }
        let (sx, sy, sw, sh) = (x0 - x, y0 - y, x1 - x0, y1 - y0);
        unsafe {
            GdipSetInterpolationMode(
                self.g,
                if scaled { InterpolationModeBilinear } else { InterpolationModeNearestNeighbor },
            );
            GdipDrawImageRectRect(
                self.g,
                bmp as *mut GpImage,
                x0,
                y0,
                sw,
                sh,
                sx,
                sy,
                sw,
                sh,
                UnitPixel,
                std::ptr::null(),
                0,
                null_mut(),
            );
            GdipSetInterpolationMode(self.g, InterpolationModeHighQualityBilinear);
        }
    }

    /// Draws an RGBA asset (tinted icon or full-colour art) into a square box.
    /// Converted pixels are cached per name, tint and alpha step, so animating
    /// or hovering does not re-tint the PNG on every frame.
    pub fn draw_icon(&self, name: &str, x: f32, y: f32, size: f32, color_rgb: u32, alpha: f32) {
        let a8 = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        let cr = ((color_rgb >> 16) & 0xFF) as u8;
        let cg = ((color_rgb >> 8) & 0xFF) as u8;
        let cb = (color_rgb & 0xFF) as u8;
        let key = format!("i:{}:{:02x}{:02x}{:02x}:{}", name, cr, cg, cb, a8);
        let info = with_globals(|gl| {
            if !gl.bmp_cache.contains_key(&key) {
                if !gl.images.contains_key(name) {
                    if let Some(im) = load_asset_image(name) {
                        gl.images.insert(name.to_string(), im);
                    }
                }
                let built = gl.images.get(name).map(|im| {
                    let mut bgra = vec![0u8; im.rgba.len()];
                    for (i, px) in im.rgba.chunks_exact(4).enumerate() {
                        bgra[i * 4] = cb;
                        bgra[i * 4 + 1] = cg;
                        bgra[i * 4 + 2] = cr;
                        bgra[i * 4 + 3] = ((px[3] as u32 * a8 as u32 + 127) / 255) as u8;
                    }
                    (im.w, im.h, bgra)
                });
                if let Some((iw, ih, bgra)) = built {
                    if gl.bmp_cache.len() > 180 {
                        clear_bmp_cache(gl);
                    }
                    gl.bmp_cache.insert(
                        key.clone(),
                        CachedBitmap {
                            w: iw,
                            h: ih,
                            bgra,
                            bmp: null_mut(),
                        },
                    );
                }
            }
            gl.bmp_cache.contains_key(&key)
        });
        if !info {
            return;
        }
        let Some((bmp, iw, ih)) = cached_bmp(&key) else { return };
        self.draw_bitmap(bmp, iw, ih, x, y, size, size);
    }

    /// Draws an asset PNG with its original colours (used for the glass file/folder art).
    pub fn draw_asset(&self, name: &str, x: f32, y: f32, w: f32, h: f32) {
        let key = format!("a:{}", name);
        let info = with_globals(|gl| {
            if !gl.bmp_cache.contains_key(&key) {
                if !gl.images.contains_key(name) {
                    if let Some(im) = load_asset_image(name) {
                        gl.images.insert(name.to_string(), im);
                    }
                }
                let built = gl.images.get(name).map(|im| {
                    let mut bgra = vec![0u8; im.rgba.len()];
                    for (i, px) in im.rgba.chunks_exact(4).enumerate() {
                        bgra[i * 4] = px[2];
                        bgra[i * 4 + 1] = px[1];
                        bgra[i * 4 + 2] = px[0];
                        bgra[i * 4 + 3] = px[3];
                    }
                    (im.w, im.h, bgra)
                });
                if let Some((iw, ih, bgra)) = built {
                    if gl.bmp_cache.len() > 180 {
                        clear_bmp_cache(gl);
                    }
                    gl.bmp_cache.insert(
                        key.clone(),
                        CachedBitmap {
                            w: iw,
                            h: ih,
                            bgra,
                            bmp: null_mut(),
                        },
                    );
                }
            }
            gl.bmp_cache.contains_key(&key)
        });
        if !info {
            return;
        }
        let Some((bmp, iw, ih)) = cached_bmp(&key) else { return };
        self.draw_bitmap(bmp, iw, ih, x, y, w, h);
    }

    /// Draws a full-colour asset with alpha and brightness scaling (used for
    /// the dimmed back cards of a fanned file stack).
    #[allow(clippy::too_many_arguments)]
    pub fn draw_asset_dim(
        &self,
        name: &str,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        alpha: f32,
        brightness: f32,
    ) {
        let a8 = (alpha.clamp(0.0, 1.0) * 100.0).round() as u8;
        let b8 = (brightness.clamp(0.0, 1.0) * 100.0).round() as u8;
        if a8 == 100 && b8 == 100 {
            self.draw_asset(name, x, y, w, h);
            return;
        }
        let key = format!("ad:{}:{}:{}", name, a8, b8);
        let info = with_globals(|gl| {
            if !gl.bmp_cache.contains_key(&key) {
                if !gl.images.contains_key(name) {
                    if let Some(im) = load_asset_image(name) {
                        gl.images.insert(name.to_string(), im);
                    }
                }
                let built = gl.images.get(name).map(|im| {
                    let mut bgra = vec![0u8; im.rgba.len()];
                    for (i, px) in im.rgba.chunks_exact(4).enumerate() {
                        bgra[i * 4] = (px[2] as u32 * b8 as u32 / 100) as u8;
                        bgra[i * 4 + 1] = (px[1] as u32 * b8 as u32 / 100) as u8;
                        bgra[i * 4 + 2] = (px[0] as u32 * b8 as u32 / 100) as u8;
                        bgra[i * 4 + 3] = ((px[3] as u32 * a8 as u32 + 50) / 100) as u8;
                    }
                    (im.w, im.h, bgra)
                });
                if let Some((iw, ih, bgra)) = built {
                    if gl.bmp_cache.len() > 180 {
                        clear_bmp_cache(gl);
                    }
                    gl.bmp_cache.insert(
                        key.clone(),
                        CachedBitmap {
                            w: iw,
                            h: ih,
                            bgra,
                            bmp: null_mut(),
                        },
                    );
                }
            }
            gl.bmp_cache.contains_key(&key)
        });
        if !info {
            return;
        }
        let Some((bmp, iw, ih)) = cached_bmp(&key) else { return };
        self.draw_bitmap(bmp, iw, ih, x, y, w, h);
    }

    // ---- text ----------------------------------------------------------------

    fn fmt_for(&self, align: u8) -> *mut GpStringFormat {
        with_globals(|g| match align {
            C => g.fmt_c,
            F => g.fmt_r,
            _ => g.fmt_l,
        })
    }

    /// Width of a single line of text in logical pixels.
    pub fn measure(&self, text: &str, face: Face, px: f32) -> f32 {
        if self.g.is_null() || text.is_empty() {
            return 0.0;
        }
        let bucket = (face.idx(), (px * 100.0).round() as i32);
        if let Some(w) = with_globals(|g| g.measure_cache.get(&bucket).and_then(|m| m.get(text)).copied()) {
            return w;
        }
        let w16 = wide(text);
        let width = unsafe {
            let font = with_globals(|g| font_for(g, face, px, text));
            if font.is_null() {
                return 0.0;
            }
            let rect = RectF { X: 0.0, Y: 0.0, Width: 100000.0, Height: 100000.0 };
            let mut bounds: RectF = std::mem::zeroed();
            let fmt = self.fmt_for(R);
            if GdipMeasureString(self.g, w16.as_ptr(), w16.len() as i32, font, &rect, fmt, &mut bounds, null_mut(), null_mut()) == 0 {
                (bounds.Width + 0.4).ceil()
            } else {
                0.0
            }
        };
        with_globals(|g| {
            if g.measure_cache.len() > 256 {
                g.measure_cache.clear();
            }
            let m = g.measure_cache.entry(bucket).or_default();
            if m.len() > 2000 {
                m.clear();
            }
            m.insert(text.to_string(), width);
        });
        width
    }

    /// Draws one line of text inside the box. `valign`: 0 top, 1 middle, 2 bottom.
    pub fn text(
        &self,
        text: &str,
        face: Face,
        px: f32,
        color: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        align: u8,
        valign: u8,
        ellipsis: bool,
    ) {
        if self.g.is_null() || text.is_empty() || w <= 0.0 {
            return;
        }
        let w16 = wide(text);
        let fmt = text_format(align, valign, ellipsis);
        if fmt.is_null() {
            return;
        }
        let brush = solid_brush(color);
        if brush.is_null() {
            return;
        }
        unsafe {
            let font = with_globals(|g| font_for(g, face, px, text));
            if font.is_null() {
                return;
            }
            let rect = RectF { X: x, Y: y, Width: w, Height: h };
            GdipDrawString(self.g, w16.as_ptr(), w16.len() as i32, font, &rect, fmt, brush as *const GpBrush);
        }
    }

    /// Advance width of one line using the typographic string format (no
    /// layout padding). Used for search caret geometry.
    pub fn typo_width(&self, text: &str, face: Face, px: f32) -> f32 {
        if self.g.is_null() || text.is_empty() {
            return 0.0;
        }
        let bucket = (face.idx(), (px * 100.0).round() as i32);
        if let Some(w) = with_globals(|g| g.typo_cache.get(&bucket).and_then(|m| m.get(text)).copied()) {
            return w;
        }
        let w16 = wide(text);
        let width = unsafe {
            let font = with_globals(|g| font_for(g, face, px, text));
            let fmt = with_globals(|g| g.fmt_typo_l);
            if font.is_null() || fmt.is_null() {
                return 0.0;
            }
            let rect = RectF { X: 0.0, Y: 0.0, Width: 100000.0, Height: 100000.0 };
            let mut bounds: RectF = std::mem::zeroed();
            if GdipMeasureString(self.g, w16.as_ptr(), w16.len() as i32, font, &rect, fmt, &mut bounds, null_mut(), null_mut()) == 0 {
                bounds.Width.max(0.0)
            } else {
                0.0
            }
        };
        with_globals(|g| {
            if g.typo_cache.len() > 256 {
                g.typo_cache.clear();
            }
            let m = g.typo_cache.entry(bucket).or_default();
            if m.len() > 2000 {
                m.clear();
            }
            m.insert(text.to_string(), width);
        });
        width
    }

    /// Draws one line with the typographic format, left aligned at `x`. No
    /// horizontal padding is added, so glyphs start exactly at `x`.
    #[allow(clippy::too_many_arguments)]
    pub fn text_typo(
        &self,
        text: &str,
        face: Face,
        px: f32,
        color: u32,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        valign: u8,
    ) {
        if self.g.is_null() || text.is_empty() || w <= 0.0 {
            return;
        }
        let w16 = wide(text);
        let fmt = with_globals(|g| if valign == 1 { g.fmt_typo_c } else { g.fmt_typo_l });
        if fmt.is_null() {
            return;
        }
        let brush = solid_brush(color);
        if brush.is_null() {
            return;
        }
        unsafe {
            let font = with_globals(|g| font_for(g, face, px, text));
            if font.is_null() {
                return;
            }
            let rect = RectF { X: x, Y: y, Width: w, Height: h };
            GdipDrawString(self.g, w16.as_ptr(), w16.len() as i32, font, &rect, fmt, brush as *const GpBrush);
        }
    }

    /// Breaks text into lines that fit `max_w`; appends an ellipsis when the
    /// text needs more than `max_lines` lines.
    pub fn wrap(&self, text: &str, face: Face, px: f32, max_w: f32, max_lines: usize) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        if max_w <= 1.0 {
            return lines;
        }
        let max_lines = max_lines.max(1);
        let mut overflow = false;
        'outer: for para in text.split('\n') {
            let words: Vec<&str> = para.split(' ').filter(|w| !w.is_empty()).collect();
            if words.is_empty() {
                if lines.len() < max_lines {
                    lines.push(String::new());
                } else {
                    overflow = true;
                    break;
                }
                continue;
            }
            let mut cur = String::new();
            for word in words {
                let candidate = if cur.is_empty() { word.to_string() } else { format!("{} {}", cur, word) };
                if self.measure(&candidate, face, px) <= max_w {
                    cur = candidate;
                    continue;
                }
                if !cur.is_empty() {
                    lines.push(std::mem::take(&mut cur));
                    if lines.len() >= max_lines {
                        overflow = true;
                        break 'outer;
                    }
                }
                // Word alone too wide: hard-break by characters.
                if self.measure(word, face, px) > max_w {
                    let mut piece = String::new();
                    for ch in word.chars() {
                        let test = format!("{}{}", piece, ch);
                        if self.measure(&test, face, px) > max_w && !piece.is_empty() {
                            lines.push(std::mem::take(&mut piece));
                            if lines.len() >= max_lines {
                                overflow = true;
                                break 'outer;
                            }
                        }
                        piece.push(ch);
                    }
                    cur = piece;
                } else {
                    cur = word.to_string();
                }
            }
            if !cur.is_empty() {
                if lines.len() < max_lines {
                    lines.push(cur);
                } else {
                    overflow = true;
                    break;
                }
            } else if lines.len() >= max_lines {
                overflow = true;
                break;
            }
        }
        if overflow {
            lines.truncate(max_lines);
            if let Some(last) = lines.last_mut() {
                let mut base = std::mem::take(last);
                loop {
                    let test = format!("{}…", base.trim_end());
                    if self.measure(&test, face, px) <= max_w || base.is_empty() {
                        *last = test;
                        break;
                    }
                    if let Some(pos) = base.rfind(' ') {
                        base.truncate(pos);
                    } else {
                        base.pop();
                    }
                }
            }
        }
        lines
    }
}
