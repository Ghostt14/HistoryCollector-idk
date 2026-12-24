//! Drag ghost: the card picked up by an internal drag. The shelf is a window
//! region, so it cannot draw a lifted card with a soft shadow outside its own
//! shape or above other windows. The ghost lives in its own click-through,
//! topmost layered window and is pushed with `UpdateLayeredWindow`, which also
//! gives the rebound its scale and opacity.

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, POINT, SIZE};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassExW, SetWindowPos, ShowWindow,
    UpdateLayeredWindow, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOOWNERZORDER, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

const GHOST_CLASS: &str = "EdgeDropDragGhost";

pub struct Ghost {
    hwnd: HWND,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
    w: i32,
    h: i32,
    shown: bool,
    inited: bool,
}

impl Ghost {
    pub fn new() -> Ghost {
        Ghost {
            hwnd: null_mut(),
            dc: null_mut(),
            bmp: null_mut(),
            old: null_mut(),
            bits: null_mut(),
            w: 0,
            h: 0,
            shown: false,
            inited: false,
        }
    }

    /// Creates the click-through, never-focused, topmost layered window.
    pub fn init(&mut self) {
        if self.inited {
            return;
        }
        unsafe {
            let hinst = GetModuleHandleW(null());
            let cls = crate::util::wide(GHOST_CLASS);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(DefWindowProcW),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: null_mut(),
                hbrBackground: null_mut(),
                lpszMenuName: null(),
                lpszClassName: cls.as_ptr(),
                hIconSm: null_mut(),
            };
            // Returns 0 when the class already exists; CreateWindowExW still works.
            RegisterClassExW(&wc);
            let title = crate::util::wide("Edge-Drop Ghost");
            self.hwnd = CreateWindowExW(
                WS_EX_TOPMOST
                    | WS_EX_TOOLWINDOW
                    | WS_EX_NOACTIVATE
                    | WS_EX_LAYERED
                    | WS_EX_TRANSPARENT,
                cls.as_ptr(),
                title.as_ptr(),
                WS_POPUP,
                0,
                0,
                1,
                1,
                null_mut(),
                null_mut(),
                hinst,
                null(),
            );
        }
        self.inited = true;
    }

    /// Pixel buffer of the DIB that backs the layered window.
    pub fn bits(&self) -> *mut c_void {
        self.bits
    }

    /// Makes sure the 32 bpp DIB matches `w` x `h`. Returns false on failure.
    pub fn ensure(&mut self, w: i32, h: i32) -> bool {
        if w <= 0 || h <= 0 || !self.inited || self.hwnd.is_null() {
            return false;
        }
        if !self.dc.is_null() && self.w == w && self.h == h {
            return true;
        }
        self.free_dib();
        unsafe {
            let screen = GetDC(null_mut());
            if screen.is_null() {
                return false;
            }
            let dc = CreateCompatibleDC(screen);
            let bmi = crate::util::bitmap_info(w, h);
            let mut bits: *mut c_void = null_mut();
            let bmp = CreateDIBSection(screen, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
            ReleaseDC(null_mut(), screen);
            if dc.is_null() || bmp.is_null() || bits.is_null() {
                if !bmp.is_null() {
                    DeleteObject(bmp);
                }
                if !dc.is_null() {
                    DeleteDC(dc);
                }
                return false;
            }
            self.old = SelectObject(dc, bmp);
            self.dc = dc;
            self.bmp = bmp;
            self.bits = bits;
            self.w = w;
            self.h = h;
        }
        true
    }

    fn free_dib(&mut self) {
        unsafe {
            if !self.dc.is_null() {
                if !self.old.is_null() {
                    SelectObject(self.dc, self.old);
                }
                DeleteDC(self.dc);
            }
            if !self.bmp.is_null() {
                DeleteObject(self.bmp);
            }
        }
        self.dc = null_mut();
        self.bmp = null_mut();
        self.old = null_mut();
        self.bits = null_mut();
        self.w = 0;
        self.h = 0;
    }

    /// Pushes the DIB to the layered window: top-left `(x, y)` in screen px,
    /// destination size `w` x `h` and overall opacity `alpha` (0-255).
    pub fn present(&mut self, x: i32, y: i32, w: i32, h: i32, alpha: u8) {
        if !self.inited || self.hwnd.is_null() || self.dc.is_null() {
            return;
        }
        let dst = POINT { x, y };
        let size = SIZE {
            cx: w.max(1),
            cy: h.max(1),
        };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: alpha,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            let ok = UpdateLayeredWindow(
                self.hwnd,
                null_mut(),
                &dst,
                &size,
                self.dc,
                &src,
                0,
                &blend,
                ULW_ALPHA,
            );
            if ok != 0 && !self.shown {
                ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.shown = true;
                self.raise();
            }
        }
    }

    /// Moves the ghost to the top of the topmost band so the shelf (also
    /// topmost) never covers it.
    pub fn raise(&mut self) {
        if self.inited && !self.hwnd.is_null() && self.shown {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
            }
        }
    }

    pub fn is_shown(&self) -> bool {
        self.shown
    }

    pub fn hide(&mut self) {
        if self.inited && !self.hwnd.is_null() && self.shown {
            unsafe {
                ShowWindow(self.hwnd, SW_HIDE);
            }
            self.shown = false;
        }
    }

    pub fn destroy(&mut self) {
        self.hide();
        self.free_dib();
        if !self.hwnd.is_null() {
            unsafe {
                DestroyWindow(self.hwnd);
            }
            self.hwnd = null_mut();
        }
        self.inited = false;
    }
}
