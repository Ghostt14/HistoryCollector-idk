//! Native Windows clipboard access: reading copies (text, links, colors,
//! images, files), writing an item back for paste, and the Ctrl+V keystroke.

use crate::model::{fnv1a, is_color, is_link, new_id, Kind};
use std::io::Cursor;
use std::time::Duration;
use windows_sys::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, GetClipboardSequenceNumber,
    IsClipboardFormatAvailable, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
};
use windows_sys::Win32::UI::Shell::{DragQueryFileW, HDROP};

const CF_UNICODETEXT: u32 = 13;
const CF_DIB: u32 = 8;
const CF_DIBV5: u32 = 17;
const CF_HDROP: u32 = 15;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn sequence_number() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

fn reg_format(name: &str) -> u32 {
    let w = wide(name);
    unsafe { RegisterClipboardFormatW(w.as_ptr()) }
}

unsafe fn global_bytes(handle: HANDLE) -> Option<Vec<u8>> {
    if handle.is_null() {
        return None;
    }
    let h = handle as HGLOBAL;
    let ptr = GlobalLock(h);
    if ptr.is_null() {
        return None;
    }
    let size = GlobalSize(h);
    let out = if size > 0 {
        std::slice::from_raw_parts(ptr as *const u8, size).to_vec()
    } else {
        Vec::new()
    };
    GlobalUnlock(h);
    Some(out)
}

unsafe fn global_wide(handle: HANDLE) -> Option<String> {
    if handle.is_null() {
        return None;
    }
    let h = handle as HGLOBAL;
    let ptr = GlobalLock(h);
    if ptr.is_null() {
        return None;
    }
    let size = GlobalSize(h) / 2;
    let units = std::slice::from_raw_parts(ptr as *const u16, size);
    let end = units.iter().position(|&c| c == 0).unwrap_or(units.len());
    let out = String::from_utf16_lossy(&units[..end]);
    GlobalUnlock(h);
    Some(out)
}

unsafe fn global_dword(handle: HANDLE) -> Option<u32> {
    let bytes = global_bytes(handle)?;
    if bytes.len() < 4 {
        return None;
    }
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

pub enum ClipRead {
    /// New content that should land on the shelf.
    Data(Kind, Option<Vec<u8>>),
    /// Nothing usable, or the source app asked for it to stay private.
    Skip,
}

/// Read the current clipboard. Opens it for the shortest possible time.
pub fn read_clipboard() -> ClipRead {
    for _ in 0..5 {
        let opened = unsafe { OpenClipboard(std::ptr::null_mut()) } != 0;
        if opened {
            let result = unsafe { read_open_clipboard() };
            unsafe {
                CloseClipboard();
            }
            return result;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    ClipRead::Skip
}

unsafe fn read_open_clipboard() -> ClipRead {
    // Respect apps that mark content as private (password managers).
    let excl = reg_format("ExcludeClipboardContentFromMonitorProcessing");
    if excl != 0 && IsClipboardFormatAvailable(excl) != 0 {
        return ClipRead::Skip;
    }
    let can_inc = reg_format("CanIncludeInClipboardHistory");
    if can_inc != 0 && IsClipboardFormatAvailable(can_inc) != 0 {
        if let Some(h) = get_handle(can_inc) {
            if let Some(0) = global_dword(h) {
                return ClipRead::Skip;
            }
        }
    }

    // 1. Files (CF_HDROP)
    if IsClipboardFormatAvailable(CF_HDROP) != 0 {
        if let Some(h) = get_handle(CF_HDROP) {
            if let Some(paths) = read_hdrop(h as HDROP) {
                if !paths.is_empty() {
                    return ClipRead::Data(Kind::Files { paths }, None);
                }
            }
        }
    }

    // 2. Image as PNG (browsers, Snipping Tool on newer builds)
    let png_fmt = reg_format("PNG");
    if png_fmt != 0 && IsClipboardFormatAvailable(png_fmt) != 0 {
        if let Some(h) = get_handle(png_fmt) {
            if let Some(bytes) = global_bytes(h) {
                if bytes.len() > 8 && bytes[..8] == [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A] {
                    if let Ok(img) = image::load_from_memory(&bytes) {
                        let hash = fnv1a(&bytes);
                        let (w, h) = (img.width(), img.height());
                        return ClipRead::Data(
                            Kind::Image {
                                image_id: new_id(),
                                width: w,
                                height: h,
                                bytes: bytes.len() as u64,
                                hash,
                            },
                            Some(bytes),
                        );
                    }
                }
            }
        }
    }

    // 3. Image as a device-independent bitmap (screenshots, many apps)
    for fmt in [CF_DIBV5, CF_DIB] {
        if IsClipboardFormatAvailable(fmt) != 0 {
            if let Some(h) = get_handle(fmt) {
                if let Some(bytes) = global_bytes(h) {
                    if let Some((rgba, w, hgt)) = dib_to_rgba(&bytes) {
                        if let Some(img) = image::RgbaImage::from_raw(w, hgt, rgba) {
                            let mut png = Vec::new();
                            if image::DynamicImage::ImageRgba8(img)
                                .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                                .is_ok()
                            {
                                let hash = fnv1a(&png);
                                return ClipRead::Data(
                                    Kind::Image {
                                        image_id: new_id(),
                                        width: w,
                                        height: hgt,
                                        bytes: png.len() as u64,
                                        hash,
                                    },
                                    Some(png),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // 4. Text, links and colors
    if IsClipboardFormatAvailable(CF_UNICODETEXT) != 0 {
        if let Some(h) = get_handle(CF_UNICODETEXT) {
            if let Some(text) = global_wide(h) {
                if !text.is_empty() {
                    let url = is_link(&text);
                    let color = !url && is_color(&text);
                    return ClipRead::Data(
                        Kind::Text {
                            text,
                            is_url: url,
                            is_color: color,
                        },
                        None,
                    );
                }
            }
        }
    }

    ClipRead::Skip
}

unsafe fn get_handle(format: u32) -> Option<HANDLE> {
    let h = GetClipboardData(format);
    if h.is_null() {
        None
    } else {
        Some(h)
    }
}

unsafe fn read_hdrop(hdrop: HDROP) -> Option<Vec<String>> {
    let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
    if count == 0 {
        return None;
    }
    let mut paths = Vec::new();
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, std::ptr::null_mut(), 0);
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = DragQueryFileW(hdrop, i, buf.as_mut_ptr(), len + 1);
        if got > 0 {
            buf.truncate(got as usize);
            let s = String::from_utf16_lossy(&buf);
            if !s.is_empty() {
                paths.push(s);
            }
        }
    }
    Some(paths)
}

fn chan(v: u32, mask: u32) -> Option<u8> {
    if mask == 0 {
        return None;
    }
    let shift = mask.trailing_zeros();
    let bits = (mask >> shift).count_ones();
    if bits == 0 || bits > 8 {
        return None;
    }
    let max = (1u32 << bits) - 1;
    let val = (v & mask) >> shift;
    Some(((val * 255 + max / 2) / max) as u8)
}

/// Convert CF_DIB / CF_DIBV5 bytes (24 or 32 bpp, uncompressed) to RGBA.
fn dib_to_rgba(b: &[u8]) -> Option<(Vec<u8>, u32, u32)> {
    if b.len() < 40 {
        return None;
    }
    let rd_u32 = |o: usize| -> u32 {
        u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
    };
    let bi_size = rd_u32(0) as usize;
    let width = rd_u32(4) as i32;
    let height = rd_u32(8) as i32;
    if width <= 0 || height == 0 {
        return None;
    }
    let w = width as usize;
    let top_down = height < 0;
    let h = height.unsigned_abs() as usize;
    if w > 20000 || h > 20000 {
        return None;
    }
    let bpp = u16::from_le_bytes([b[14], b[15]]) as u32;
    let compression = rd_u32(16);
    if compression != 0 && compression != 3 && compression != 6 {
        return None;
    }
    if bpp != 24 && bpp != 32 {
        return None;
    }
    let header = bi_size.max(40);
    let mut rmask = 0u32;
    let mut gmask = 0u32;
    let mut bmask = 0u32;
    let mut amask = 0u32;
    let mut extra_masks = 0usize;
    if compression == 3 || compression == 6 {
        if header >= 52 {
            rmask = rd_u32(40);
            gmask = rd_u32(44);
            bmask = rd_u32(48);
            if header >= 56 {
                amask = rd_u32(52);
            }
        } else {
            if b.len() < 52 {
                return None;
            }
            rmask = rd_u32(40);
            gmask = rd_u32(44);
            bmask = rd_u32(48);
            extra_masks = 12;
        }
    }
    let data_off = header + extra_masks;
    let stride = ((w * bpp as usize + 31) / 32) * 4;
    if data_off + stride * h > b.len() {
        return None;
    }
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let src_row = if top_down { y } else { h - 1 - y };
        let row = data_off + src_row * stride;
        for x in 0..w {
            let (r, g, bl, a) = if bpp == 32 {
                let o = row + x * 4;
                let v = u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
                if compression == 0 {
                    (b[o + 2], b[o + 1], b[o], 255u8)
                } else {
                    let r = chan(v, rmask).unwrap_or(0);
                    let g = chan(v, gmask).unwrap_or(0);
                    let bl = chan(v, bmask).unwrap_or(0);
                    let a = if amask != 0 {
                        chan(v, amask).unwrap_or(255)
                    } else {
                        255
                    };
                    (r, g, bl, a)
                }
            } else {
                let o = row + x * 3;
                (b[o + 2], b[o + 1], b[o], 255u8)
            };
            let dst = (y * w + x) * 4;
            out[dst] = r;
            out[dst + 1] = g;
            out[dst + 2] = bl;
            out[dst + 3] = a;
        }
    }
    Some((out, w as u32, h as u32))
}

unsafe fn put_bytes(format: u32, data: &[u8]) -> bool {
    let h = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1));
    if h.is_null() {
        return false;
    }
    let p = GlobalLock(h);
    if p.is_null() {
        GlobalFree(h);
        return false;
    }
    if !data.is_empty() {
        std::ptr::copy_nonoverlapping(data.as_ptr(), p as *mut u8, data.len());
    }
    GlobalUnlock(h);
    let r = SetClipboardData(format, h);
    if r.is_null() {
        GlobalFree(h);
        false
    } else {
        true
    }
}

fn utf16_bytes(s: &str) -> Vec<u8> {
    let mut v: Vec<u8> = Vec::with_capacity((s.len() + 1) * 2);
    for u in s.encode_utf16().chain(std::iter::once(0)) {
        v.extend_from_slice(&u.to_le_bytes());
    }
    v
}

fn build_dib(png: &[u8]) -> Option<Vec<u8>> {
    let img = image::load_from_memory(png).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 || w > 20000 || h > 20000 {
        return None;
    }
    let stride = ((w as usize * 3 + 3) / 4) * 4;
    let size = stride * h as usize;
    let mut out = Vec::with_capacity(40 + size);
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let mut row = vec![0u8; stride];
    for y in (0..h).rev() {
        row.iter_mut().for_each(|v| *v = 0);
        for x in 0..w {
            let p = img.get_pixel(x, y);
            let a = p[3] as u32;
            let r = (p[0] as u32 * a / 255) as u8;
            let g = (p[1] as u32 * a / 255) as u8;
            let b = (p[2] as u32 * a / 255) as u8;
            let o = x as usize * 3;
            row[o] = b;
            row[o + 1] = g;
            row[o + 2] = r;
        }
        out.extend_from_slice(&row);
    }
    Some(out)
}

fn build_hdrop(paths: &[String]) -> Vec<u8> {
    let mut out: Vec<u8> = Vec::new();
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&0i32.to_le_bytes());
    out.extend_from_slice(&1i32.to_le_bytes());
    for p in paths {
        for u in p.encode_utf16() {
            out.extend_from_slice(&u.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
    }
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

/// Put an item back on the system clipboard.
pub fn write_clipboard(kind: &Kind, plain: bool, png: Option<&[u8]>) -> bool {
    for _ in 0..5 {
        if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
            let ok = unsafe {
                EmptyClipboard();
                match kind {
                    Kind::Text { text, .. } => put_bytes(CF_UNICODETEXT, &utf16_bytes(text)),
                    Kind::Image { .. } => {
                        if let Some(bytes) = png {
                            let mut good = false;
                            let png_fmt = reg_format("PNG");
                            if png_fmt != 0 {
                                good |= put_bytes(png_fmt, bytes);
                            }
                            if let Some(dib) = build_dib(bytes) {
                                good |= put_bytes(CF_DIB, &dib);
                            }
                            good
                        } else {
                            false
                        }
                    }
                    Kind::Files { paths } => {
                        let data = build_hdrop(paths);
                        put_bytes(CF_HDROP, &data)
                    }
                }
            };
            unsafe {
                CloseClipboard();
            }
            return ok;
        }
        std::thread::sleep(Duration::from_millis(15));
    }
    let _ = plain;
    false
}

/// Synthesize Ctrl+V into whichever window is in the foreground.
pub fn send_ctrl_v() {
    const VK_CONTROL: u16 = 0x11;
    const VK_V: u16 = 0x56;
    let key = |vk: u16, up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk as VIRTUAL_KEY,
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { 0 },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let inputs = [
        key(VK_CONTROL, false),
        key(VK_V, false),
        key(VK_V, true),
        key(VK_CONTROL, true),
    ];
    unsafe {
        SendInput(
            inputs.len() as u32,
            inputs.as_ptr(),
            std::mem::size_of::<INPUT>() as i32,
        );
    }
}
