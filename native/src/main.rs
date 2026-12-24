//! Edge-Drop native — a clipboard shelf that lives on the edge of the screen.
//!
//! Pure Rust + Win32. No browser engine: one small exe, low RAM and low CPU.
#![windows_subsystem = "windows"]

mod anim;
mod app;
mod clipboard;
mod closedbar;
mod gfx;
mod ghost;
mod i18n;
mod mediainfo;
mod model;
mod onboarding;
mod sound;
mod ui;
mod util;

use app::{wnd_proc, App, APP_CLASS};
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS, HWND};
use windows_sys::Win32::Graphics::Gdi::CreateSolidBrush;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DispatchMessageW, FindWindowW, GetMessageW, GetWindowLongPtrW,
    PostMessageW, RegisterClassExW, SetForegroundWindow, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, MSG, SW_SHOWNOACTIVATE, WNDCLASSEXW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // 1 ms timer resolution: smooth 100 fps scroll and spring animation.
        let _ = windows_sys::Win32::Media::timeBeginPeriod(1);
        // Build the UI sounds off the UI thread so the first edge hover does
        // not hitch while the audio buffers are synthesised.
        std::thread::spawn(sound::prewarm);
        // One copy only: hand over to the running app and exit.
        let mutex_name = util::wide("Local\\EdgeDropNativeSingleton");
        let mutex = CreateMutexW(std::ptr::null(), 0, mutex_name.as_ptr());
        if !mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            let class = util::wide(APP_CLASS);
            let existing: HWND = FindWindowW(class.as_ptr(), std::ptr::null());
            if !existing.is_null() {
                PostMessageW(existing, app::WM_APP_SHOW, 0, 0);
            }
            return;
        }
        run();
    }
}

unsafe fn run() {
    let hinst = GetModuleHandleW(std::ptr::null());
    let class_w = util::wide(APP_CLASS);
    let wc = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        style: 0,
        lpfnWndProc: Some(wnd_proc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: CreateSolidBrush(0),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_w.as_ptr(),
        hIconSm: std::ptr::null_mut(),
    };
    RegisterClassExW(&wc);

    let app = App::new();
    let app_ptr = Box::into_raw(app);
    let title = util::wide("Edge-Drop");
    let hwnd = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class_w.as_ptr(),
        title.as_ptr(),
        WS_POPUP,
        0,
        0,
        4,
        120,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinst,
        app_ptr as *const c_void,
    );
    if hwnd.is_null() {
        drop(Box::from_raw(app_ptr));
        return;
    }
    let app = &mut *app_ptr;
    app.on_create(hwnd);
    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    let _ = SetForegroundWindow;
    let _ = SetWindowLongPtrW;
    let _ = GetWindowLongPtrW;

    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
    drop(Box::from_raw(app_ptr));
}
