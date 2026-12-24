//! Native first-run welcome tour (`EdgeDropOnboarding` window).
//!
//! The original Electron app shows an 800x640 tour window: a laptop scene on
//! the sky wallpaper, glass "edgedrop" lettering that writes itself in and
//! pulls focus, then eight steps that play a miniature shelf with scripted
//! demos (copy, drop in, drag out, stacks, preview, notes and search, and the
//! edge chooser). This is the same flow drawn with GDI+ and the shared gfx
//! layer. Settings picked on the last step are saved for real; finishing sets
//! `tutorialCompleted` and `onboardingVersion = 2` and notifies the app window.

#![allow(clippy::too_many_arguments)]

use crate::anim::{self, ease_flyout, ease_in_out, ease_out, ease_spring, lerp, progress, smoothstep};
use crate::gfx::{self, Face, Gfx};
use crate::model::{data_dir, Settings};
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, EndPaint,
    GetDC, GetMonitorInfoW, InvalidateRect, MonitorFromPoint, ReleaseDC, SelectObject, HBITMAP, HDC,
    HGDIOBJ, MONITORINFO, MONITOR_DEFAULTTOPRIMARY, PAINTSTRUCT, SRCCOPY,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, FindWindowW, GetClientRect, GetWindowLongPtrW,
    KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SetForegroundWindow, SetTimer,
    SetWindowLongPtrW, ShowWindow, CREATESTRUCTW, GWLP_USERDATA, SW_SHOW, WM_CLOSE, WM_DESTROY,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE,
    WM_NCDESTROY, WM_PAINT, WM_SIZE, WM_TIMER, WNDCLASSEXW, WS_POPUP, WS_VISIBLE,
};

pub const WM_APP_ONBOARD_DONE: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 6;

const W: f32 = 800.0;
const H: f32 = 640.0;
const STEPS: usize = 8;
const CLS: &str = "EdgeDropOnboarding";
const TIMER_FRAME: usize = 1;

/// Window is 800x640 CSS px, drawn in this logical space and scaled by DPI.
const TITLES: [&str; STEPS] = [
    "Welcome to Edge-Drop",
    "Clipboard history",
    "Drag onto the shelf",
    "Drag out of the shelf",
    "Stacks",
    "Full-size preview",
    "Notes and search",
    "Choose your edge",
];
const BODIES: [&str; STEPS] = [
    "Your clipboard history, on a shelf at the edge of your screen. Move your pointer to the edge to open it.",
    "Copy with Ctrl+C as usual. Every text, link, image and file you copy is saved to the shelf.",
    "Drag files, links, images or text onto the screen edge. Files dropped together become one stack.",
    "Drag any card from the shelf into an app, a folder or a document to use it there.",
    "Drag a file out of a stack onto the edge light to make it a card. Drop a card on a stack to add it.",
    "The preview button on a card opens it full size, including every file in a stack.",
    "Right-click a card and choose Add note. Search finds any card by its text, file names or note.",
    "Put the shelf on the left, top or right edge of your screen. You can change it any time in Settings.",
];
const DEMO_MS: [f64; STEPS] = [4100.0, 8950.0, 10850.0, 3750.0, 7500.0, 6000.0, 9200.0, 4500.0];

const ACT_NEXT: u8 = 1;
const ACT_BACK: u8 = 2;
const ACT_CLOSE: u8 = 3;
const ACT_PLAY: u8 = 4;
const ACT_SKIP: u8 = 5;
const ACT_DOT0: u8 = 10; // 10..17
const ACT_EDGE_L: u8 = 30;
const ACT_EDGE_T: u8 = 31;
const ACT_EDGE_R: u8 = 32;
const ACT_SOUND: u8 = 33;
const ACT_LOGIN: u8 = 34;

static OPEN: AtomicBool = AtomicBool::new(false);
const WM_APP_FINISH: u32 = windows_sys::Win32::UI::WindowsAndMessaging::WM_APP + 1;

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

struct Pic {
    w: u32,
    h: u32,
    bgra: Vec<u8>,
}

fn load_pic(bytes: &[u8]) -> Pic {
    let img = image::load_from_memory(bytes)
        .ok()
        .map(|d| d.to_rgba8())
        .unwrap_or_else(|| image::RgbaImage::new(1, 1));
    let (w, h) = img.dimensions();
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    for (i, p) in img.pixels().enumerate() {
        bgra[i * 4] = p[2];
        bgra[i * 4 + 1] = p[1];
        bgra[i * 4 + 2] = p[0];
        bgra[i * 4 + 3] = p[3];
    }
    Pic { w, h, bgra }
}

macro_rules! pic_fn {
    ($name:ident, $file:literal) => {
        fn $name() -> &'static Pic {
            static P: OnceLock<Pic> = OnceLock::new();
            P.get_or_init(|| load_pic(include_bytes!(concat!("../assets/onboarding/", $file))))
        }
    };
}
pic_fn!(sky, "sky.png");
pic_fn!(summit, "summit.png");
pic_fn!(glass, "glass.png");
pic_fn!(glass_shadow, "glass-shadow.png");
pic_fn!(glass_blur, "glass-blur.png");
pic_fn!(fog_mid, "welcome-blur-mid.png");
pic_fn!(fog_heavy, "welcome-blur-heavy.png");

fn draw_pic(g: &Gfx, p: &Pic, x: f32, y: f32, w: f32, h: f32) {
    g.draw_bgra(p.w, p.h, &p.bgra, x, y, w, h);
}

fn draw_pic_alpha(g: &Gfx, p: &Pic, x: f32, y: f32, w: f32, h: f32, alpha: f32) {
    if alpha <= 0.004 {
        return;
    }
    if alpha >= 0.996 {
        draw_pic(g, p, x, y, w, h);
        return;
    }
    let mut b = p.bgra.clone();
    for px in b.chunks_exact_mut(4) {
        px[3] = ((px[3] as f32) * alpha) as u8;
    }
    g.draw_bgra(p.w, p.h, &b, x, y, w, h);
}

/// Classic mouse pointer, rasterised once (white fill, black edge).
fn cursor_pic() -> &'static Pic {
    static P: OnceLock<Pic> = OnceLock::new();
    P.get_or_init(|| {
        let (w, h) = (24u32, 30u32);
        let poly: [(f32, f32); 7] = [
            (2.0, 2.0),
            (2.0, 24.0),
            (7.5, 18.5),
            (11.0, 27.0),
            (14.5, 25.5),
            (11.0, 17.0),
            (18.5, 17.0),
        ];
        fn inside(px: f32, py: f32, poly: &[(f32, f32)]) -> bool {
            let mut c = false;
            let n = poly.len();
            let mut j = n - 1;
            for i in 0..n {
                let (xi, yi) = poly[i];
                let (xj, yj) = poly[j];
                if ((yi > py) != (yj > py)) && (px < (xj - xi) * (py - yi) / (yj - yi) + xi) {
                    c = !c;
                }
                j = i;
            }
            c
        }
        let mut bgra = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let mut cov = 0;
                let mut edge = 0;
                for sy in 0..3 {
                    for sx in 0..3 {
                        let px = x as f32 + (sx as f32 + 0.5) / 3.0;
                        let py = y as f32 + (sy as f32 + 0.5) / 3.0;
                        if inside(px, py, &poly) {
                            cov += 1;
                            let mut near = false;
                            for (dx, dy) in [(-1.5f32, 0.0f32), (1.5, 0.0), (0.0, -1.5), (0.0, 1.5)] {
                                if !inside(px + dx, py + dy, &poly) {
                                    near = true;
                                }
                            }
                            if near {
                                edge += 1;
                            }
                        }
                    }
                }
                if cov == 0 {
                    continue;
                }
                let o = ((y * w + x) * 4) as usize;
                let white_cov = cov - edge;
                let v: u8 = if edge * 2 > cov { 0 } else if white_cov > 0 { 255 } else { 0 };
                bgra[o] = v;
                bgra[o + 1] = v;
                bgra[o + 2] = v;
                bgra[o + 3] = 255;
            }
        }
        Pic { w, h, bgra }
    })
}

// ---------------------------------------------------------------------------
// State
// ---------------------------------------------------------------------------

struct Onb {
    hwnd: HWND,
    parent: HWND,
    scale: f64,
    step: usize,
    step_at: f64,
    /// 0 writing, 1 focus pull, 2 done (tour visible).
    intro: u8,
    intro_at: f64,
    focus_at: f64,
    playing: bool,
    paused_elapsed: f64,
    reduce: bool,
    asking: bool,
    chosen: &'static str,
    cam_from: f64,
    cam_to: f64,
    cam_at: f64,
    shelf_from: f64,
    shelf_to: f64,
    shelf_at: f64,
    pick_at: f64,
    settings: Settings,
    hover: Option<u8>,
    pressed: Option<u8>,
    hot: Vec<(RECT, u8)>,
    bb_dc: HDC,
    bb_bmp: HBITMAP,
    bb_old: HGDIOBJ,
    bb_w: i32,
    bb_h: i32,
    finished: bool,
    hcur_hand: *mut c_void,
    hcur_arrow: *mut c_void,
}

fn edge_of(pos: &str) -> &'static str {
    match pos {
        "top" => "top",
        "right" => "right",
        _ => "left",
    }
}

impl Onb {
    fn new(parent: HWND, scale: f64) -> Onb {
        let settings = Settings::load(&data_dir());
        let reduce = settings.reduce_motion;
        let now = anim::now();
        let chosen = edge_of(&settings.stick_position);
        Onb {
            hwnd: null_mut(),
            parent,
            scale,
            step: 0,
            step_at: now,
            intro: 0,
            intro_at: now,
            focus_at: now,
            playing: !reduce,
            paused_elapsed: 0.0,
            reduce,
            asking: false,
            chosen,
            cam_from: 0.0,
            cam_to: 0.0,
            cam_at: now,
            shelf_from: 0.0,
            shelf_to: 0.0,
            shelf_at: now,
            pick_at: -10.0,
            settings,
            hover: None,
            pressed: None,
            hot: Vec::new(),
            bb_dc: null_mut(),
            bb_bmp: null_mut(),
            bb_old: null_mut(),
            bb_w: 0,
            bb_h: 0,
            finished: false,
            hcur_hand: unsafe { LoadCursorW(null_mut(), 32649u16 as *const u16) },
            hcur_arrow: unsafe { LoadCursorW(null_mut(), 32512u16 as *const u16) },
        }
    }

    fn hit(&mut self, x: f32, y: f32, w: f32, h: f32, act: u8) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        self.hot.push((
            RECT {
                left: x.round() as i32,
                top: y.round() as i32,
                right: (x + w).round() as i32,
                bottom: (y + h).round() as i32,
            },
            act,
        ));
    }

    fn hit_id(&self, x: f64, y: f64) -> Option<u8> {
        for (r, a) in self.hot.iter().rev() {
            if x >= r.left as f64 && x < r.right as f64 && y >= r.top as f64 && y < r.bottom as f64 {
                return Some(*a);
            }
        }
        None
    }

    fn reading_ms(&self, i: usize) -> f64 {
        let tw = TITLES[i].chars().count() as f64;
        let bw = BODIES[i].chars().count() as f64;
        1000.0 + 25.0 * tw + 45.0 * bw
    }

    fn step_total(&self, i: usize) -> f64 {
        let demo = DEMO_MS[i];
        let rest = (self.reading_ms(i) - demo * 0.5).clamp(2400.0, 6000.0);
        (demo + rest) / 1000.0
    }

    fn step_elapsed(&self, now: f64) -> f64 {
        if !self.playing {
            return self.paused_elapsed;
        }
        if self.step == 0 && self.intro < 2 {
            return 0.0;
        }
        (now - self.step_at).max(0.0)
    }

    fn demo_elapsed(&self, now: f64) -> f64 {
        self.step_elapsed(now)
    }

    fn cam_val(&self, now: f64) -> f64 {
        if self.reduce {
            return self.cam_to;
        }
        let k = ease_in_out(progress(now, self.cam_at, 0.9));
        lerp(self.cam_from, self.cam_to, k)
    }

    fn shelf_val(&self, now: f64) -> f64 {
        if self.reduce {
            return self.shelf_to;
        }
        let k = ease_out(progress(now, self.shelf_at, 0.32));
        lerp(self.shelf_from, self.shelf_to, k)
    }

    fn go(&mut self, i: usize, now: f64) {
        let i = i.min(STEPS - 1);
        self.step = i;
        self.step_at = now;
        self.paused_elapsed = 0.0;
        self.asking = false;
        self.chosen = edge_of(&self.settings.stick_position);
        self.cam_from = self.cam_val(now);
        self.cam_to = if (1..=6).contains(&i) { 1.0 } else { 0.0 };
        self.cam_at = now;
        self.shelf_from = self.shelf_val(now);
        self.shelf_to = 0.0;
        self.shelf_at = now;
    }

    fn save_settings(&self) {
        self.settings.save(&data_dir());
    }

    fn notify_parent(&self) {
        unsafe {
            PostMessageW(self.parent, WM_APP_ONBOARD_DONE, 0, 0);
        }
    }

    fn finish(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        let mut s = Settings::load(&data_dir());
        s.tutorial_completed = true;
        s.onboarding_version = Some(2);
        // Keep the choices made in the tour.
        s.stick_position = self.settings.stick_position.clone();
        s.sound_effects = self.settings.sound_effects;
        s.launch_at_login = self.settings.launch_at_login;
        s.save(&data_dir());
        self.settings = s;
        self.notify_parent();
        unsafe {
            KillTimer(self.hwnd, TIMER_FRAME);
            PostMessageW(self.hwnd, WM_APP_FINISH, 0, 0);
        }
    }

    fn toggle_play(&mut self, now: f64) {
        if self.playing {
            self.paused_elapsed = (now - self.step_at).max(0.0);
            self.playing = false;
        } else {
            self.step_at = now - self.paused_elapsed;
            self.playing = true;
        }
    }

    fn perform(&mut self, act: u8, now: f64) {
        match act {
            ACT_NEXT => {
                if self.intro == 2 {
                    if self.step < STEPS - 1 {
                        self.go(self.step + 1, now);
                    } else {
                        self.finish();
                    }
                }
            }
            ACT_BACK => {
                if self.intro == 2 && self.step > 0 {
                    self.go(self.step - 1, now);
                }
            }
            ACT_CLOSE | ACT_SKIP => self.finish(),
            ACT_PLAY => {
                if self.intro == 2 && self.step < STEPS - 1 {
                    self.toggle_play(now);
                }
            }
            a if a >= ACT_DOT0 && a < ACT_DOT0 + STEPS as u8 => {
                if self.intro == 2 {
                    let i = (a - ACT_DOT0) as usize;
                    if i != self.step {
                        self.go(i, now);
                    }
                }
            }
            ACT_EDGE_L | ACT_EDGE_T | ACT_EDGE_R => {
                if self.intro == 2 && self.step == STEPS - 1 && self.asking {
                    let pos = if act == ACT_EDGE_L {
                        "left"
                    } else if act == ACT_EDGE_T {
                        "top"
                    } else {
                        "right"
                    };
                    self.settings.stick_position = pos.to_string();
                    self.save_settings();
                    self.chosen = pos;
                    self.pick_at = now;
                    self.notify_parent();
                }
            }
            ACT_SOUND => {
                if self.intro == 2 && self.step == STEPS - 1 && self.asking {
                    self.settings.sound_effects = !self.settings.sound_effects;
                    self.save_settings();
                    self.notify_parent();
                }
            }
            ACT_LOGIN => {
                if self.intro == 2 && self.step == STEPS - 1 && self.asking {
                    self.settings.launch_at_login = !self.settings.launch_at_login;
                    self.save_settings();
                    self.notify_parent();
                }
            }
            _ => {}
        }
    }

    fn tick(&mut self, now: f64) {
        if self.finished {
            return;
        }
        if self.intro == 0 {
            let focus_at = if self.reduce { 0.55 } else { 4.1 };
            if now - self.intro_at >= focus_at {
                if self.reduce {
                    self.intro = 2;
                    self.step_at = now;
                } else {
                    self.intro = 1;
                    self.focus_at = now;
                }
            }
        } else if self.intro == 1 && now - self.focus_at >= 0.9 {
            self.intro = 2;
            self.step_at = now;
        }
        let e = self.demo_elapsed(now);
        let target: f64 = match self.step {
            1 => {
                if e > 4.15 {
                    1.0
                } else {
                    0.0
                }
            }
            2 => {
                if e > 5.75 {
                    1.0
                } else if e > 1.4 {
                    0.72
                } else {
                    0.0
                }
            }
            3 | 4 | 5 | 6 => 1.0,
            _ => 0.0,
        };
        if (target - self.shelf_to).abs() > 1e-6 {
            self.shelf_from = self.shelf_val(now);
            self.shelf_to = target;
            self.shelf_at = now;
        }
        if self.step == STEPS - 1 && !self.asking && e >= 4.4 {
            self.asking = true;
        }
        if self.intro == 2 && self.playing && self.step < STEPS - 1 {
            if e >= self.step_total(self.step) {
                self.go(self.step + 1, now);
            }
        }
    }

    fn on_mouse_move(&mut self, lparam: LPARAM) {
        let lx = (lparam & 0xffff) as i16 as f64 / self.scale;
        let ly = ((lparam >> 16) & 0xffff) as i16 as f64 / self.scale;
        let hit = self.hit_id(lx, ly);
        if hit != self.hover {
            self.hover = hit;
            let cur = if hit.is_some() { self.hcur_hand } else { self.hcur_arrow };
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::SetCursor(cur);
            }
        }
    }

    fn on_lbutton_down(&mut self, lparam: LPARAM) {
        let lx = (lparam & 0xffff) as i16 as f64 / self.scale;
        let ly = ((lparam >> 16) & 0xffff) as i16 as f64 / self.scale;
        let hit = self.hit_id(lx, ly);
        if self.intro < 2 && !matches!(hit, Some(ACT_CLOSE)) {
            self.pressed = None;
            return;
        }
        self.pressed = hit;
    }

    fn on_lbutton_up(&mut self, lparam: LPARAM) {
        let lx = (lparam & 0xffff) as i16 as f64 / self.scale;
        let ly = ((lparam >> 16) & 0xffff) as i16 as f64 / self.scale;
        let hit = self.hit_id(lx, ly);
        if let Some(p) = self.pressed.take() {
            if Some(p) == hit {
                self.perform(p, anim::now());
            }
        }
    }

    fn on_keydown(&mut self, vk: u32) {
        let now = anim::now();
        match vk {
            0x1B => self.finish(),
            0x0D | 0x20 => {
                if self.intro == 2 {
                    self.perform(ACT_NEXT, now);
                }
            }
            0x25 => {
                if self.intro == 2 {
                    self.perform(ACT_BACK, now);
                }
            }
            0x27 => {
                if self.intro == 2 {
                    self.perform(ACT_NEXT, now);
                }
            }
            _ => {}
        }
    }

    fn resize(&mut self) {
        let mut rc: RECT = unsafe { std::mem::zeroed() };
        if unsafe { GetClientRect(self.hwnd, &mut rc) } == 0 {
            return;
        }
        let w = rc.right - rc.left;
        let h = rc.bottom - rc.top;
        if w <= 0 || h <= 0 {
            return;
        }
        if w == self.bb_w && h == self.bb_h && !self.bb_dc.is_null() {
            return;
        }
        unsafe {
            if !self.bb_dc.is_null() {
                if !self.bb_old.is_null() {
                    SelectObject(self.bb_dc, self.bb_old);
                }
                if !self.bb_bmp.is_null() {
                    DeleteObject(self.bb_bmp);
                }
                DeleteDC(self.bb_dc);
            }
            let dc = GetDC(self.hwnd);
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, w, h);
            ReleaseDC(self.hwnd, dc);
            self.bb_w = w;
            self.bb_h = h;
            if mem.is_null() || bmp.is_null() {
                self.bb_dc = null_mut();
                self.bb_bmp = null_mut();
                self.bb_old = null_mut();
                return;
            }
            self.bb_old = SelectObject(mem, bmp);
            self.bb_bmp = bmp;
            self.bb_dc = mem;
        }
    }

    fn paint(&mut self, hdc: HDC) {
        self.resize();
        if self.bb_dc.is_null() {
            return;
        }
        let now = anim::now();
        {
            let g = Gfx::new(self.bb_dc);
            self.draw(&g, now);
        }
        unsafe {
            BitBlt(hdc, 0, 0, self.bb_w, self.bb_h, self.bb_dc, 0, 0, SRCCOPY);
        }
    }
}

impl Onb {
    fn draw(&mut self, g: &Gfx, now: f64) {
        self.hot.clear();
        let cam = self.cam_val(now);
        let e = self.demo_elapsed(now);
        let s = self.scale as f32;
        // Cloud wallpaper (stays still while the camera moves).
        {
            let st = g.save_state();
            g.scale_world(s);
            draw_pic(g, sky(), 0.0, 0.0, W, H);
            g.restore_state(st);
        }
        // Scene under the camera.
        {
            let st = g.save_state();
            if cam > 0.0005 {
                let k = 1.0 + 0.125 * cam;
                g.translate(400.0, 10.0);
                g.scale_world(k as f32);
                g.translate(-400.0, -10.0);
            }
            g.scale_world(s);
            self.draw_stage(g, now, cam, e);
            g.restore_state(st);
        }
        // Intro fog / glass lettering and the tour UI sit in fixed window space.
        {
            let st = g.save_state();
            g.scale_world(s);
            self.draw_intro(g, now);
            if self.intro == 2 {
                self.draw_ui(g, e);
            }
            g.restore_state(st);
        }
    }

    fn draw_intro(&self, g: &Gfx, now: f64) {
        if self.intro >= 2 {
            return;
        }
        let tin = now - self.intro_at;
        if self.intro == 0 {
            draw_pic(g, fog_heavy(), 0.0, 0.0, W, H);
            draw_pic(g, fog_mid(), 0.0, 0.0, W, H);
        } else {
            let fk = progress(now - self.focus_at, 0.0, 0.9);
            let ah = (1.0 - progress(fk, 0.0, 0.55)) as f32;
            let am = (1.0 - progress(fk, 0.2, 0.8)) as f32;
            draw_pic_alpha(g, fog_heavy(), 0.0, 0.0, W, H, ah);
            draw_pic_alpha(g, fog_mid(), 0.0, 0.0, W, H, am);
        }
        let write_total = if self.reduce { 0.12 } else { 3.2 };
        let (wk, shadow_a, letters_a) = if self.intro == 0 {
            let start = if self.reduce { 0.05 } else { 0.3 };
            let wk = progress(tin, start, write_total);
            let shadow = progress(tin, start + write_total, 0.6) as f32;
            let la = progress(tin, start, 0.18) as f32;
            (wk, shadow, la)
        } else {
            let fk = progress(now - self.focus_at, 0.0, 0.9);
            (1.0, 1.0, (1.0 - progress(fk, 0.0, 0.32)) as f32)
        };
        if shadow_a > 0.01 {
            draw_pic_alpha(g, glass_shadow(), 56.5, 217.5, 687.0, 177.0, shadow_a);
        }
        let (gx, gy, gw, gh) = (65.5f32, 220.5f32, 669.0f32, 159.0f32);
        if self.intro == 0 {
            let reveal = ease_in_out(wk) as f32;
            if reveal > 0.001 {
                let st = g.save_state();
                g.clip_rect(gx, gy, (gw * reveal).max(1.0), gh);
                draw_pic(g, glass(), gx, gy, gw, gh);
                g.restore_state(st);
            }
        } else {
            if letters_a > 0.01 {
                draw_pic_alpha(g, glass(), gx, gy, gw, gh, letters_a);
            }
            let fk = progress(now - self.focus_at, 0.0, 0.9);
            let blur_a = if fk < 0.25 {
                (fk / 0.25 * 0.85) as f32
            } else {
                (0.85 * (1.0 - (fk - 0.25) / 0.75)) as f32
            };
            if blur_a > 0.01 {
                let dy = -6.0 * fk as f32;
                draw_pic_alpha(g, glass_blur(), 48.5, 204.5 + dy, 703.0, 197.0, blur_a);
            }
        }
    }

    fn draw_ui(&mut self, g: &Gfx, e: f64) {
        let step = self.step.min(STEPS - 1);
        let title = TITLES[step];
        let body = BODIES[step];
        let asking = step == STEPS - 1 && self.asking;
        let lines = g.wrap(body, Face::R, 13.0, 470.0, 4);
        let body_h = lines.len().max(1) as f32 * 18.0;
        let mut block_h = 14.0 + 10.0 + 30.0 + 8.0 + body_h;
        if asking {
            block_h += 16.0 + 86.0 + 14.0 + 34.0;
        } else {
            block_h += 16.0 + 34.0;
            if step == 0 {
                block_h += 6.0 + 24.0;
            }
        }
        let top = if asking { H - 16.0 - block_h } else { 444.0 };
        // Progress dashes.
        let mut total_w = 0.0f32;
        for i in 0..STEPS {
            total_w += if i == step { 18.0 } else { 4.0 };
        }
        total_w += 5.0 * (STEPS as f32 - 1.0);
        let mut x = 400.0 - total_w / 2.0;
        let dy = top;
        for i in 0..STEPS {
            let w = if i == step { 18.0 } else { 4.0 };
            let act = ACT_DOT0 + i as u8;
            if i == step {
                g.fill_round(x, dy, 18.0, 4.0, 2.0, gfx::white(0.36));
                let fill = if i < step || step == STEPS - 1 {
                    1.0
                } else {
                    (e / self.step_total(step)).clamp(0.0, 1.0) as f32
                };
                g.fill_round(x, dy, (18.0 * fill).max(2.0), 4.0, 2.0, gfx::white(1.0));
                self.hit(x - 3.0, dy - 5.0, w + 6.0, 14.0, act);
            } else {
                g.fill_round(x, dy, 4.0, 4.0, 2.0, gfx::white(0.45));
                self.hit(x - 4.0, dy - 5.0, 12.0, 14.0, act);
            }
            x += w + 5.0;
        }
        // Play / pause button hangs off the right end of the dashes.
        if step < STEPS - 1 {
            let px = 400.0 + total_w / 2.0 + 10.0;
            let py = dy - 8.0;
            let hov = self.hover == Some(ACT_PLAY);
            g.fill_circle(px + 10.0, py + 10.0, 10.0, gfx::white(if hov { 0.26 } else { 0.14 }));
            if self.playing {
                g.fill_round(px + 6.5, py + 6.0, 2.2, 8.0, 1.0, gfx::white(1.0));
                g.fill_round(px + 11.3, py + 6.0, 2.2, 8.0, 1.0, gfx::white(1.0));
            } else {
                g.draw_icon("caretRight", px + 6.0, py + 6.0, 8.0, 0xFFFFFF, 1.0);
            }
            self.hit(px, py, 20.0, 20.0, ACT_PLAY);
        }
        // Title and body.
        let ty = dy + 14.0 + 10.0;
        g.text(title, Face::B, 23.0, gfx::white(1.0), 60.0, ty, 680.0, 30.0, 1, 1, true);
        let mut by = ty + 30.0 + 8.0;
        for line in &lines {
            g.text(line, Face::R, 13.0, gfx::rgb(0xd6dcf0, 1.0), 165.0, by, 470.0, 18.0, 1, 1, false);
            by += 18.0;
        }
        if asking {
            let ey = by + 16.0;
            self.draw_edge_choices(g, ey);
            self.draw_controls(g, ey + 86.0 + 14.0);
        } else {
            let b_y = by + 16.0;
            let hov = self.hover == Some(ACT_NEXT);
            g.fill_round(322.0, b_y, 156.0, 34.0, 17.0, gfx::rgb(if hov { 0x2f97ff } else { 0x0a84ff }, 1.0));
            g.text(
                if step == STEPS - 1 { "Get Started" } else { "Next" },
                Face::SB,
                13.0,
                gfx::white(1.0),
                322.0,
                b_y,
                156.0,
                34.0,
                1,
                1,
                false,
            );
            self.hit(322.0, b_y, 156.0, 34.0, ACT_NEXT);
            if step == 0 {
                let sy = b_y + 34.0 + 6.0;
                let hov = self.hover == Some(ACT_SKIP);
                g.text(
                    "Skip",
                    Face::R,
                    13.0,
                    if hov { gfx::white(1.0) } else { gfx::rgb(0xbec4d2, 1.0) },
                    360.0,
                    sy,
                    80.0,
                    24.0,
                    1,
                    1,
                    false,
                );
                self.hit(360.0, sy, 80.0, 24.0, ACT_SKIP);
            }
        }
        // Corner buttons: back (bottom-left) and close (bottom-right).
        if step > 0 {
            let hov = self.hover == Some(ACT_BACK);
            self.corner_btn(g, 16.0, 596.0, hov, ACT_BACK, "caretLeft", 12.0);
        }
        let hov = self.hover == Some(ACT_CLOSE);
        self.corner_btn(g, W - 16.0 - 28.0, 596.0, hov, ACT_CLOSE, "x", 10.0);
    }

    fn corner_btn(&mut self, g: &Gfx, x: f32, y: f32, hov: bool, act: u8, icon: &str, size: f32) {
        g.fill_circle(x + 14.0, y + 14.0, 14.0, gfx::black(if hov { 0.55 } else { 0.35 }));
        g.draw_icon(icon, x + 14.0 - size / 2.0, y + 14.0 - size / 2.0, size, 0xFFFFFF, 1.0);
        self.hit(x, y, 28.0, 28.0, act);
    }

    fn draw_edge_choices(&mut self, g: &Gfx, y: f32) {
        let edges = [("left", "Left", ACT_EDGE_L), ("top", "Top", ACT_EDGE_T), ("right", "Right", ACT_EDGE_R)];
        let x0 = 400.0 - (3.0 * 104.0 + 2.0 * 12.0) / 2.0;
        for (i, (pos, label, act)) in edges.iter().enumerate() {
            let x = x0 + i as f32 * 116.0;
            let chosen = self.chosen == *pos;
            let hov = self.hover == Some(*act);
            g.fill_round(
                x,
                y,
                104.0,
                86.0,
                14.0,
                gfx::white(if chosen { 0.20 } else if hov { 0.14 } else { 0.08 }),
            );
            g.stroke_round(
                x,
                y,
                104.0,
                86.0,
                14.0,
                gfx::white(if chosen { 1.0 } else { 0.14 }),
                if chosen { 2.0 } else { 1.0 },
            );
            // Little screen with the bar on that edge.
            let (sx, sy) = (x + 20.0, y + 11.0);
            g.fill_round(sx - 2.0, sy - 2.0, 68.0, 44.0, 6.0, gfx::rgb(0x07080b, 1.0));
            let st = g.save_state();
            g.clip_corners(sx, sy, 64.0, 40.0, 4.0, 4.0, 4.0, 4.0);
            g.gradient_v(sx, sy, 64.0, 40.0, gfx::rgb(0x4a6cff, 1.0), gfx::rgb(0x1f3bd6, 1.0));
            g.restore_state(st);
            match *pos {
                "left" => g.fill_corners(sx, sy + 10.0, if chosen { 4.5 } else { 3.0 }, 20.0, 0.0, 2.0, 2.0, 0.0, gfx::rgb(0, 1.0)),
                "right" => g.fill_corners(sx + 64.0 - if chosen { 4.5 } else { 3.0 }, sy + 10.0, if chosen { 4.5 } else { 3.0 }, 20.0, 2.0, 0.0, 0.0, 2.0, gfx::rgb(0, 1.0)),
                _ => g.fill_corners(sx + 20.0, sy, 24.0, if chosen { 4.5 } else { 3.0 }, 0.0, 0.0, 2.0, 2.0, gfx::rgb(0, 1.0)),
            }
            g.text(
                label,
                Face::SB,
                12.0,
                if chosen { gfx::white(1.0) } else { gfx::rgb(0xd6dcf0, 1.0) },
                x,
                y + 58.0,
                104.0,
                20.0,
                1,
                1,
                false,
            );
            self.hit(x, y, 104.0, 86.0, *act);
        }
    }

    fn draw_toggle(&mut self, g: &Gfx, x: f32, y: f32, on: bool, act: u8, label: &str) -> f32 {
        let cy = y + 17.0;
        g.fill_round(x, cy - 9.0, 30.0, 18.0, 9.0, if on { gfx::rgb(0x0a84ff, 1.0) } else { gfx::white(0.2) });
        let kx = if on { x + 14.0 } else { x + 2.0 };
        g.fill_circle(kx + 7.0, cy, 7.0, gfx::white(1.0));
        let lw = g.measure(label, Face::R, 12.0);
        g.text(label, Face::R, 12.0, gfx::rgb(0xd6dcf0, 1.0), x + 38.0, y, lw + 4.0, 34.0, 0, 1, false);
        self.hit(x, y, 38.0 + lw, 34.0, act);
        38.0 + lw
    }

    fn draw_controls(&mut self, g: &Gfx, y: f32) {
        let lbl_s = "Sound Effects";
        let lbl_l = "Launch at login";
        let ts = g.measure(lbl_s, Face::R, 12.0);
        let tl = g.measure(lbl_l, Face::R, 12.0);
        let w_s = 38.0 + ts;
        let w_l = 38.0 + tl;
        let bw = g.measure("Get Started", Face::SB, 13.0) + 48.0;
        let total = w_s + 14.0 + w_l + 18.0 + bw;
        let mut x = 400.0 - total / 2.0;
        let sound = self.settings.sound_effects;
        self.draw_toggle(g, x, y, sound, ACT_SOUND, lbl_s);
        x += w_s + 14.0;
        let login = self.settings.launch_at_login;
        self.draw_toggle(g, x, y, login, ACT_LOGIN, lbl_l);
        x += w_l + 18.0;
        let hov = self.hover == Some(ACT_NEXT);
        g.fill_round(x, y, bw, 34.0, 17.0, gfx::rgb(if hov { 0x2f97ff } else { 0x0a84ff }, 1.0));
        g.text("Get Started", Face::SB, 13.0, gfx::white(1.0), x, y, bw, 34.0, 1, 1, false);
        self.hit(x, y, bw, 34.0, ACT_NEXT);
    }
}

fn path(e: f64, pts: &[(f64, f64, f64)]) -> Option<(f64, f64)> {
    if pts.is_empty() || e < pts[0].0 {
        return None;
    }
    let last = pts[pts.len() - 1];
    if e >= last.0 {
        return Some((last.1, last.2));
    }
    for w in pts.windows(2) {
        let (t0, x0, y0) = w[0];
        let (t1, x1, y1) = w[1];
        if e >= t0 && e <= t1 {
            let k = if (t1 - t0).abs() < 1e-6 { 1.0 } else { smoothstep((e - t0) / (t1 - t0)) };
            return Some((lerp(x0, x1, k), lerp(y0, y1, k)));
        }
    }
    Some((last.1, last.2))
}

fn file_kind(name: &str) -> (u32, &'static str) {
    let lower = name.to_ascii_lowercase();
    if lower.ends_with(".pdf") {
        (0xef4444, "PDF")
    } else if lower.ends_with(".pptx") || lower.ends_with(".ppt") {
        (0xf97316, "PPT")
    } else if lower.ends_with(".xlsx") || lower.ends_with(".xls") {
        (0x22c55e, "XLS")
    } else if lower.ends_with(".docx") || lower.ends_with(".doc") {
        (0x3b82f6, "DOC")
    } else if lower.ends_with(".txt") {
        (0x94a3b8, "TXT")
    } else if lower.ends_with(".zip") {
        (0xeab308, "ZIP")
    } else if lower.ends_with(".png") || lower.ends_with(".jpg") {
        (0x06b6d4, "IMG")
    } else {
        (0x64748b, "FILE")
    }
}

fn file_tile(g: &Gfx, name: &str, cx: f32, cy: f32, size: f32, rot: f32) {
    let (col, lab) = file_kind(name);
    let st = g.save_state();
    if rot.abs() > 0.01 {
        g.translate(cx, cy);
        g.rotate(rot);
        g.translate(-cx, -cy);
    }
    g.fill_round(cx - size / 2.0, cy - size / 2.0, size, size, size * 0.22, gfx::rgb(0x222222, 1.0));
    g.fill_round(
        cx - size / 2.0 + size * 0.14,
        cy - size / 2.0 + size * 0.14,
        size * 0.72,
        size * 0.72,
        size * 0.16,
        gfx::rgb(col, 1.0),
    );
    g.text(
        lab,
        Face::B,
        (size * 0.28).max(5.5),
        gfx::white(1.0),
        cx - size / 2.0,
        cy - size / 2.0 + size * 0.14,
        size,
        size * 0.72,
        1,
        1,
        false,
    );
    g.restore_state(st);
}

impl Onb {
    fn draw_stage(&mut self, g: &Gfx, now: f64, _cam: f64, e: f64) {
        self.draw_laptop(g, _cam);
        match self.step {
            0 => {
                self.draw_edge_light(g, e, 0.4);
                self.draw_laptop_edge_bar(g, self.chosen, 1.0);
            }
            1 => {
                self.draw_browser(g, e);
                self.draw_keys(g, e);
            }
            2 => {
                self.draw_explorer(g, e);
                self.draw_edge_light(g, e, 2.2);
            }
            3 => self.draw_notes(g, e),
            4 => self.draw_edge_light(g, e, 1.5),
            7 => self.draw_settings_demo(g, now, e),
            _ => {}
        }
        if (1..=6).contains(&self.step) {
            let open = self.shelf_val(now) as f32;
            if open > 0.001 {
                self.draw_mini_shelf(g, now, open, e);
            } else {
                self.draw_tour_closed_bar(g, e);
            }
        }
        if self.step == 5 {
            self.draw_preview_flyout(g, e);
        }
        if self.step == 6 {
            self.draw_find_overlays(g, e);
        }
        self.draw_drag_ghost(g, e);
        self.draw_cursor(g, e);
    }

    fn draw_laptop(&self, g: &Gfx, cam: f64) {
        g.fill_corners(40.0, 10.0, 720.0, 412.0, 14.0, 14.0, 6.0, 6.0, gfx::rgb(0x07080b, 1.0));
        let st = g.save_state();
        g.clip_rect(48.0, 18.0, 704.0, 390.0);
        let p = sky();
        g.draw_bgra(p.w, p.h, &p.bgra, 48.0, 18.0, 704.0, 390.0);
        // Taskbar.
        let tb = if cam > 0.6 { 0.55 } else { 1.0 };
        g.fill_rect(48.0, 386.0, 704.0, 22.0, gfx::rgba(14, 16, 34, 0.72 * tb));
        g.fill_rect(48.0, 386.0, 704.0, 1.0, gfx::white(0.08 * tb));
        for i in 0..4 {
            let bx = 346.0 + (i % 2) as f32 * 4.6;
            let by = 392.5 + (i / 2) as f32 * 4.6;
            g.fill_round(bx, by, 3.8, 3.8, 0.8, gfx::rgb(0x4cc2ff, tb));
        }
        g.fill_round(360.0, 393.0, 46.0, 8.0, 4.0, gfx::white(0.14 * tb));
        for i in 0..5 {
            g.fill_round(414.0 + i as f32 * 13.0, 392.5, 9.0, 9.0, 2.0, gfx::white(0.22 * tb));
        }
        g.text("12:01", Face::R, 7.5, gfx::white(0.95 * tb), 688.0, 386.0, 46.0, 11.0, 2, 1, false);
        g.text("27-10-2026", Face::R, 7.0, gfx::white(0.95 * tb), 680.0, 396.0, 54.0, 10.0, 2, 1, false);
        g.restore_state(st);
        g.fill_circle(400.0, 15.5, 1.6, gfx::rgb(0x1a1d26, 1.0));
        let base_a = (1.0 - cam as f32).clamp(0.0, 1.0);
        if base_a > 0.01 {
            g.fill_corners(30.0, 422.0, 740.0, 7.0, 0.0, 0.0, 7.0, 7.0, gfx::rgba(22, 24, 31, base_a));
            g.fill_rect(30.0, 422.0, 740.0, 3.0, gfx::rgba(43, 47, 58, base_a));
        }
    }

    fn draw_browser(&self, g: &Gfx, e: f64) {
        let dy = (1.0 - ease_out(progress(e, 0.0, 0.42))) as f32 * 14.0;
        let (x, y) = (168.0f32, 104.0f32 + dy);
        g.soft_shadow(x, y, 430.0, 208.0, 10.0, 8.0, 0.45);
        g.fill_round(x, y, 430.0, 208.0, 10.0, gfx::rgb(0x1d1e22, 1.0));
        let st = g.save_state();
        g.clip_corners(x, y, 430.0, 208.0, 10.0, 10.0, 10.0, 10.0);
        g.fill_rect(x, y, 430.0, 30.0, gfx::rgb(0x17181b, 1.0));
        g.fill_corners(x + 8.0, y + 8.0, 212.0, 22.0, 7.0, 7.0, 0.0, 0.0, gfx::rgb(0x1d1e22, 1.0));
        g.fill_circle(x + 20.0, y + 19.0, 6.5, gfx::rgb(0xeceef2, 1.0));
        g.text("W", Face::B, 8.0, gfx::rgb(0x222222, 1.0), x + 13.5, y + 12.0, 13.0, 14.0, 1, 1, false);
        g.text("Sea of clouds - Wikipedia", Face::M, 10.5, gfx::rgb(0xdfe0e5, 1.0), x + 34.0, y + 8.0, 172.0, 22.0, 0, 1, true);
        g.fill_rect(x + 374.0, y + 15.0, 9.0, 1.0, gfx::rgb(0xb8bac2, 1.0));
        g.stroke_round(x + 396.0, y + 11.0, 8.0, 8.0, 1.5, gfx::rgb(0xb8bac2, 1.0), 1.0);
        g.draw_icon("x", x + 409.0, y + 11.0, 8.0, 0xb8bac2, 1.0);
        // Address bar.
        g.fill_round(x + 10.0, y + 36.0, 410.0, 24.0, 12.0, gfx::rgb(0x2a2c31, 1.0));
        g.draw_icon("globe", x + 22.0, y + 42.5, 11.0, 0xc9cbd2, 1.0);
        g.text("en.wikipedia.org/wiki/Sea_of_clouds", Face::R, 10.5, gfx::rgb(0xc9cbd2, 1.0), x + 40.0, y + 36.0, 360.0, 24.0, 0, 1, true);
        // Article.
        g.text("Sea of clouds", Face::SB, 17.0, gfx::rgb(0xf1f2f5, 1.0), x + 18.0, y + 72.0, 260.0, 24.0, 0, 0, false);
        g.fill_rect(x + 18.0, y + 100.0, 252.0, 1.0, gfx::white(0.10));
        let lines = [
            "A sea of clouds forms when cloud fills the",
            "valleys below a summit, and the peaks stand",
            "above it like islands.",
        ];
        let hl = progress(e, 0.9, 1.3) as f32;
        for (i, line) in lines.iter().enumerate() {
            let ly = y + 109.0 + i as f32 * 17.0;
            let lw = g.measure(line, Face::R, 10.5);
            let frac = (hl * 3.0 - i as f32).clamp(0.0, 1.0);
            if frac > 0.0 {
                g.fill_round(x + 17.0, ly - 1.0, lw * frac, 15.0, 2.0, gfx::rgba(51, 144, 255, 0.55));
            }
            g.text(line, Face::R, 10.5, gfx::rgb(0xc9cbd2, 1.0), x + 18.0, ly, 262.0, 17.0, 0, 0, false);
        }
        g.text("It is most often seen on cold, clear mornings.", Face::R, 10.5, gfx::rgb(0x8e919b, 1.0), x + 18.0, y + 160.0, 270.0, 16.0, 0, 0, false);
        // Photo.
        let p = summit();
        g.draw_bgra_cover_round(p.w, p.h, &p.bgra, x + 288.0, y + 104.0, 124.0, 84.0, 6.0);
        // Context menu on the photo.
        if e > 4.9 && e < 6.5 {
            let (mx, my, mw, mh) = (x + 246.0, y + 108.0 + dy, 142.0, 92.0);
            g.soft_shadow(mx, my, mw, mh, 8.0, 6.0, 0.4);
            g.fill_round(mx, my, mw, mh, 8.0, gfx::rgb(0x2b2d33, 1.0));
            g.stroke_round(mx, my, mw, mh, 8.0, gfx::white(0.08), 1.0);
            let items = ["Open image in new tab", "Save image as…", "Copy image", "Copy image address"];
            let hov = if e > 5.5 && e < 6.3 { 2usize } else { 9 };
            for (i, it) in items.iter().enumerate() {
                let iy = my + 4.0 + i as f32 * 21.0;
                if i == hov {
                    g.fill_round(mx + 4.0, iy, mw - 8.0, 20.0, 5.0, gfx::white(0.10));
                }
                g.text(it, Face::R, 10.0, gfx::rgb(0xdfe0e5, 1.0), mx + 14.0, iy, mw - 20.0, 20.0, 0, 1, true);
            }
        }
        g.restore_state(st);
    }
}

impl Onb {
    fn draw_explorer(&self, g: &Gfx, e: f64) {
        let dy = (1.0 - ease_out(progress(e, 0.0, 0.42))) as f32 * 14.0;
        let (x, y, w, h) = (196.0f32, 166.0f32 + dy, 330.0f32, 260.0f32);
        g.soft_shadow(x, y, w, h, 10.0, 8.0, 0.45);
        g.fill_round(x, y, w, h, 10.0, gfx::rgb(0x1d1e22, 1.0));
        let st = g.save_state();
        g.clip_corners(x, y, w, h, 10.0, 10.0, 10.0, 10.0);
        g.fill_rect(x, y, w, 30.0, gfx::rgb(0x17181b, 1.0));
        g.fill_round(x + 12.0, y + 10.0, 13.0, 10.0, 2.0, gfx::rgb(0xf0b429, 1.0));
        g.text("Documents", Face::M, 10.5, gfx::rgb(0xb8bac2, 1.0), x + 32.0, y + 4.0, 130.0, 22.0, 0, 1, false);
        g.fill_rect(x + w - 56.0, y + 15.0, 9.0, 1.0, gfx::rgb(0xb8bac2, 1.0));
        g.stroke_round(x + w - 34.0, y + 11.0, 8.0, 8.0, 1.5, gfx::rgb(0xb8bac2, 1.0), 1.0);
        g.draw_icon("x", x + w - 21.0, y + 11.0, 8.0, 0xb8bac2, 1.0);
        g.text("Name", Face::R, 10.0, gfx::rgb(0x8e919b, 1.0), x + 28.0, y + 38.0, 150.0, 20.0, 0, 1, false);
        g.text("Size", Face::R, 10.0, gfx::rgb(0x8e919b, 1.0), x + w - 80.0, y + 38.0, 60.0, 20.0, 2, 1, false);
        g.fill_rect(x + 18.0, y + 60.0, w - 36.0, 1.0, gfx::white(0.07));
        let files: [(&str, &str); 6] = [
            ("Checklist.txt", "2 KB"),
            ("Packing list.docx", "94 KB"),
            ("Summit photos.zip", "18,432 KB"),
            ("Itinerary.pdf", "402 KB"),
            ("Trip slides.pptx", "2,264 KB"),
            ("Budget.xlsx", "141 KB"),
        ];
        let sel = progress(e, 0.75, 1.15) as f32;
        let picked = e > 1.9;
        for (i, (name, size)) in files.iter().enumerate() {
            let ry = y + 66.0 + i as f32 * 27.0;
            if i >= 3 && picked {
                g.fill_round(x + 10.0, ry, w - 20.0, 27.0, 5.0, gfx::rgba(51, 144, 255, 0.28));
            }
            if i >= 3 && !picked && sel > 0.05 {
                let top = y + 66.0 + 3.0 * 27.0;
                let bh = (3.0 * 27.0 + 2.0) * sel;
                g.fill_round(x + 8.0, top, w - 16.0, bh, 3.0, gfx::rgba(51, 144, 255, 0.20));
                g.stroke_round(x + 8.0, top, w - 16.0, bh, 3.0, gfx::rgba(76, 160, 255, 0.9), 1.0);
            }
            file_tile(g, name, x + 32.0, ry + 13.5, 16.0, 0.0);
            g.text(name, Face::R, 10.5, gfx::rgb(0xececef, 1.0), x + 48.0, ry, 190.0, 27.0, 0, 1, true);
            g.text(size, Face::R, 10.0, gfx::rgb(0x8e919b, 1.0), x + w - 80.0, ry, 60.0, 27.0, 2, 1, false);
        }
        g.restore_state(st);
    }

    fn draw_notes(&self, g: &Gfx, e: f64) {
        let dy = (1.0 - ease_out(progress(e, 0.0, 0.42))) as f32 * 14.0;
        let (x, y, w, h) = (230.0f32, 222.0f32 + dy, 340.0f32, 188.0f32);
        g.soft_shadow(x, y, w, h, 10.0, 8.0, 0.45);
        g.fill_round(x, y, w, h, 10.0, gfx::rgb(0x1d1e22, 1.0));
        let st = g.save_state();
        g.clip_corners(x, y, w, h, 10.0, 10.0, 10.0, 10.0);
        g.fill_rect(x, y, w, 30.0, gfx::rgb(0x17181b, 1.0));
        g.fill_round(x + 12.0, y + 9.0, 11.0, 12.0, 2.5, gfx::rgb(0x6f97ff, 1.0));
        g.text("Trip plan", Face::M, 10.5, gfx::rgb(0xb8bac2, 1.0), x + 30.0, y + 4.0, 130.0, 22.0, 0, 1, false);
        g.fill_rect(x + w - 56.0, y + 15.0, 9.0, 1.0, gfx::rgb(0xb8bac2, 1.0));
        g.stroke_round(x + w - 34.0, y + 11.0, 8.0, 8.0, 1.5, gfx::rgb(0xb8bac2, 1.0), 1.0);
        g.draw_icon("x", x + w - 21.0, y + 11.0, 8.0, 0xb8bac2, 1.0);
        g.text("Weekend at the summit", Face::SB, 12.5, gfx::rgb(0xececef, 1.0), x + 16.0, y + 40.0, w - 32.0, 18.0, 0, 1, false);
        g.text("Sat · Trailhead 6:30, top by noon", Face::R, 10.5, gfx::rgb(0xa4a7b1, 1.0), x + 16.0, y + 58.0, w - 32.0, 16.0, 0, 1, false);
        g.text("Sun · Ridge walk above the clouds", Face::R, 10.5, gfx::rgb(0xa4a7b1, 1.0), x + 16.0, y + 74.0, w - 32.0, 16.0, 0, 1, false);
        let img = progress(e, 3.0, 0.3) as f32;
        if img > 0.02 {
            let iw = 112.0 * img;
            let ih = 70.0 * img;
            let p = summit();
            g.draw_bgra_cover_round(p.w, p.h, &p.bgra, x + 16.0 + (112.0 - iw) / 2.0, y + 98.0 + (70.0 - ih) / 2.0, iw, ih, 6.0);
        }
        g.restore_state(st);
    }

    fn draw_edge_light(&self, g: &Gfx, e: f64, start: f64) {
        let t = progress(e, start, 2.6);
        if t <= 0.0 || t >= 1.0 {
            return;
        }
        let a = ((t * 3.0).min(1.0) * ((1.0 - t) * 3.0).min(1.0)) as f32;
        g.fill_ellipse(230.0, 18.0, 340.0, 14.0, gfx::rgba(10, 132, 255, 0.32 * a));
        g.gradient_h(250.0, 22.0, 140.0, 1.6, gfx::rgba(222, 240, 255, 0.0), gfx::rgba(222, 240, 255, 0.9 * a));
        g.gradient_h(390.0, 22.0, 140.0, 1.6, gfx::rgba(222, 240, 255, 0.9 * a), gfx::rgba(222, 240, 255, 0.0));
    }

    fn draw_laptop_edge_bar(&self, g: &Gfx, edge: &str, k: f32) {
        let (sx, sy, sw, sh) = (48.0f32, 18.0f32, 704.0f32, 390.0f32);
        match edge {
            "top" => {
                let w = 98.0 * k;
                let h = 3.2;
                let cx = sx + sw / 2.0;
                g.fill_ellipse(cx - w * 0.6, sy, w * 1.2, 10.0, gfx::rgba(10, 132, 255, 0.28));
                g.fill_corners(cx - w / 2.0, sy, w, h, 0.0, 0.0, 1.6, 1.6, gfx::rgb(0, 1.0));
            }
            "right" => {
                let h = 98.0 * k;
                let w = 3.2;
                let cy = sy + sh / 2.0;
                g.fill_ellipse(sx + sw - 12.0, cy - h / 2.0, 12.0, h, gfx::rgba(10, 132, 255, 0.28));
                g.fill_corners(sx + sw - w, cy - h / 2.0, w, h, 1.6, 0.0, 0.0, 1.6, gfx::rgb(0, 1.0));
            }
            _ => {
                let h = 98.0 * k;
                let w = 3.2;
                let cy = sy + sh / 2.0;
                g.fill_ellipse(sx, cy - h / 2.0, 12.0, h, gfx::rgba(10, 132, 255, 0.28));
                g.fill_corners(sx, cy - h / 2.0, w, h, 0.0, 1.6, 1.6, 0.0, gfx::rgb(0, 1.0));
            }
        }
    }

    fn draw_laptop_edge_shelf(&self, g: &Gfx, edge: &str, open: f32, e: f64) {
        if open <= 0.01 {
            return;
        }
        let (sx, sy, sw, sh) = (48.0f32, 18.0f32, 704.0f32, 390.0f32);
        let o = ease_out(open.clamp(0.0, 1.0) as f64) as f32;
        match edge {
            "top" => {
                let w = 540.0;
                let h = 132.0 * o;
                let x = 400.0 - w / 2.0;
                g.soft_shadow(x, sy, w, h, 10.0, 8.0, 0.35);
                g.fill_corners(x, sy, w, h, 0.0, 0.0, 12.0, 12.0, gfx::rgb(0, 1.0));
                if o > 0.6 {
                    let st = g.save_state();
                    g.clip_corners(x, sy, w, h, 0.0, 0.0, 12.0, 12.0);
                    for i in 0..3 {
                        let cx = x + 16.0 + i as f32 * 174.0;
                        g.fill_round(cx, sy + 34.0, 164.0, 86.0, 10.0, gfx::rgb(0x1a1a1a, 1.0));
                        g.fill_round(cx + 10.0, sy + 44.0, 144.0, 40.0, 6.0, gfx::rgb(0x242424, 1.0));
                        g.fill_round(cx + 10.0, sy + 94.0, 70.0, 7.0, 3.5, gfx::white(0.4));
                    }
                    g.restore_state(st);
                }
            }
            "right" | _ => {
                let w = 168.0 * o;
                let h = 220.0;
                let y = sy + (sh - h) / 2.0;
                let x = if edge == "right" { sx + sw - w } else { sx };
                g.soft_shadow(x, y, w, h, 10.0, 8.0, 0.35);
                if edge == "right" {
                    g.fill_corners(x, y, w, h, 12.0, 0.0, 0.0, 12.0, gfx::rgb(0, 1.0));
                } else {
                    g.fill_corners(x, y, w, h, 0.0, 12.0, 12.0, 0.0, gfx::rgb(0, 1.0));
                }
                if o > 0.6 {
                    let st = g.save_state();
                    if edge == "right" {
                        g.clip_corners(x, y, w, h, 12.0, 0.0, 0.0, 12.0);
                    } else {
                        g.clip_corners(x, y, w, h, 0.0, 12.0, 12.0, 0.0);
                    }
                    for i in 0..2 {
                        let cy = y + 44.0 + i as f32 * 88.0;
                        g.fill_round(x + 16.0, cy, 132.0, 78.0, 10.0, gfx::rgb(0x1a1a1a, 1.0));
                        g.fill_round(x + 26.0, cy + 10.0, 112.0, 34.0, 6.0, gfx::rgb(0x242424, 1.0));
                        g.fill_round(x + 26.0, cy + 54.0, 60.0, 7.0, 3.5, gfx::white(0.4));
                    }
                    g.restore_state(st);
                }
            }
        }
        let _ = e;
    }

    fn draw_settings_demo(&self, g: &Gfx, now: f64, e: f64) {
        if !self.asking {
            let edges = ["left", "top", "right"];
            let idx = ((e / 1.4).floor() as usize).min(2);
            let k = 1.0 + 0.35 * ((e % 1.4) / 1.4 * std::f64::consts::PI).sin().abs() as f32;
            self.draw_laptop_edge_bar(g, edges[idx], k);
            return;
        }
        self.draw_laptop_edge_bar(g, self.chosen, 1.0);
        let t = now - self.pick_at;
        if (0.0..1.3).contains(&t) {
            let open = if t < 0.45 {
                ease_out(t / 0.45)
            } else {
                1.0 - ease_out(((t - 0.45) / 0.45).min(1.0))
            };
            self.draw_laptop_edge_shelf(g, self.chosen, open as f32, e);
        }
    }

    fn draw_tour_closed_bar(&self, g: &Gfx, e: f64) {
        let bar_w = 198.0f32;
        let cx = 400.0f32;
        g.fill_ellipse(cx - 120.0, 19.0, 240.0, 12.0, gfx::rgba(10, 132, 255, 0.30));
        g.fill_corners(cx - bar_w / 2.0, 19.0, bar_w, 3.2, 0.0, 0.0, 1.6, 1.6, gfx::rgb(0, 1.0));
        if self.step == 1 {
            for start in [3.9f64, 5.9, 7.4] {
                let t = e - start;
                if (0.0..0.87).contains(&t) {
                    self.draw_copy_flare(g, cx, 19.0, t);
                }
            }
        }
    }

    fn draw_copy_flare(&self, g: &Gfx, cx: f32, bar_y: f32, t: f64) {
        let pin = progress(t, 0.0, 0.40);
        let s = lerp(0.26, 1.0, ease_spring(pin)) as f32;
        let a = (1.0 - progress(t, 0.66, 0.18)) as f32;
        if a <= 0.01 {
            return;
        }
        let st = g.save_state();
        g.translate(cx, bar_y);
        g.scale_world(s);
        g.translate(-cx, -bar_y);
        g.fill_corners(cx - 26.0, bar_y, 52.0, 32.0, 12.0, 12.0, 18.0, 18.0, gfx::rgba(0, 0, 0, a));
        g.fill_circle(cx + 12.0, bar_y + 15.0, 11.0, gfx::rgba(20, 20, 20, a));
        g.draw_icon("copy", cx - 9.0, bar_y + 6.0, 18.0, 0xFFFFFF, a);
        g.restore_state(st);
    }

    fn draw_keys(&self, g: &Gfx, e: f64) {
        let kin = progress(e, 3.15, 0.18) as f32;
        let kout = 1.0 - progress(e, 4.5, 0.22) as f32;
        let a = (kin * kout).clamp(0.0, 1.0);
        if a <= 0.01 {
            return;
        }
        let (kx, ky, kh) = (400.0f32, 292.0f32 + (1.0 - kin) * 8.0, 34.0f32);
        let w1 = g.measure("Ctrl", Face::SB, 13.0) + 20.0;
        let w2 = 34.0f32;
        let gap = 16.0f32;
        let total = w1 + gap + w2;
        let mut x = kx - total / 2.0;
        for (i, label) in ["Ctrl", "C"].iter().enumerate() {
            let w = if i == 0 { w1 } else { w2 };
            g.fill_round(x, ky + 3.0, w, kh, 9.0, gfx::rgba(0, 0, 40, 0.35 * a));
            g.fill_round(x, ky, w, kh, 9.0, gfx::rgba(255, 255, 255, a));
            g.text(label, Face::SB, 13.0, gfx::rgba(17, 17, 17, a), x, ky, w, kh, 1, 1, false);
            if i == 0 {
                g.text("+", Face::SB, 13.0, gfx::rgba(255, 255, 255, 0.8 * a), x + w, ky, gap, kh, 1, 1, false);
            }
            x += w + gap;
        }
    }

    fn cursor_at(&self, e: f64) -> Option<(f64, f64)> {
        match self.step {
            0 => path(e, &[(0.2, 560.0, 380.0), (1.4, 650.0, 360.0), (2.6, 140.0, 250.0), (3.6, 58.0, 200.0)]),
            1 => path(e, &[(0.2, 430.0, 230.0), (0.9, 200.0, 200.0), (1.9, 305.0, 222.0), (3.2, 320.0, 225.0), (3.9, 470.0, 250.0), (4.7, 470.0, 250.0), (5.4, 380.0, 230.0), (6.4, 468.0, 250.0), (7.2, 400.0, 200.0)]),
            2 => path(e, &[(0.2, 280.0, 250.0), (1.2, 470.0, 350.0), (2.0, 470.0, 350.0), (2.8, 480.0, 330.0), (3.4, 468.0, 300.0), (4.6, 430.0, 120.0), (5.6, 400.0, 52.0), (6.4, 400.0, 52.0), (7.4, 540.0, 220.0)]),
            3 => path(e, &[(0.3, 380.0, 300.0), (0.9, 230.0, 120.0), (1.4, 230.0, 120.0), (2.2, 380.0, 220.0), (3.0, 420.0, 310.0), (3.6, 420.0, 310.0), (4.2, 540.0, 360.0)]),
            4 => path(e, &[(0.3, 520.0, 320.0), (0.9, 270.0, 125.0), (1.5, 270.0, 125.0), (2.6, 360.0, 70.0), (3.4, 400.0, 30.0), (3.9, 400.0, 30.0), (4.8, 580.0, 140.0)]),
            5 => path(e, &[(0.3, 520.0, 300.0), (1.0, 300.0, 100.0), (1.5, 300.0, 100.0), (2.2, 560.0, 240.0), (3.4, 660.0, 300.0), (4.6, 700.0, 360.0)]),
            6 => path(e, &[(0.2, 480.0, 260.0), (0.7, 240.0, 110.0), (1.3, 240.0, 110.0), (1.8, 260.0, 150.0), (2.1, 260.0, 150.0), (2.6, 330.0, 170.0), (3.9, 350.0, 158.0), (4.6, 380.0, 40.0), (5.2, 380.0, 40.0), (6.4, 500.0, 170.0)]),
            7 => path(e, &[(0.2, 560.0, 350.0), (1.0, 560.0, 350.0), (1.4, 520.0, 420.0)]),
            _ => None,
        }
    }

    fn draw_cursor(&self, g: &Gfx, e: f64) {
        if let Some((cx, cy)) = self.cursor_at(e) {
            let p = cursor_pic();
            g.draw_bgra(p.w, p.h, &p.bgra, cx as f32 - 2.0, cy as f32 - 2.0, 18.0, 22.5);
        }
    }

    fn draw_ghost_card(&self, g: &Gfx, x: f32, y: f32, w: f32, h: f32, kind: u8, name: Option<&str>) {
        g.soft_shadow(x, y, w, h, 9.0, 6.0, 0.45);
        g.fill_round(x, y, w, h, 9.0, gfx::rgb(0x1a1a1a, 0.97));
        g.stroke_round(x, y, w, h, 9.0, gfx::white(0.14), 1.0);
        if kind == 0 {
            let p = summit();
            g.draw_bgra_cover_round(p.w, p.h, &p.bgra, x + 5.0, y + 5.0, w - 10.0, h - 10.0, 6.0);
        } else {
            g.fill_round(x + 5.0, y + 5.0, w - 10.0, h - 10.0, 6.0, gfx::rgb(0x242424, 1.0));
            file_tile(g, name.unwrap_or("file"), x + w / 2.0 - 8.0, y + h / 2.0, 26.0, 0.0);
        }
    }

    fn draw_drag_ghost(&self, g: &Gfx, e: f64) {
        let Some((cx, cy)) = self.cursor_at(e) else { return };
        let (cx, cy) = (cx as f32, cy as f32);
        match self.step {
            2 if (2.8..5.8).contains(&e) => {
                for i in (0..3).rev() {
                    let ox = i as f32 * 5.0;
                    let oy = -(i as f32) * 5.0;
                    let p = summit();
                    g.fill_round(cx - 16.0 + ox, cy - 18.0 + oy, 34.0, 34.0, 7.0, gfx::rgba(29, 30, 34, 0.92));
                    g.draw_bgra_cover_round(p.w, p.h, &p.bgra, cx - 13.0 + ox, cy - 15.0 + oy, 28.0, 28.0, 5.0);
                }
                g.fill_circle(cx + 20.0, cy - 20.0, 9.0, gfx::rgba(0, 103, 192, 1.0));
                g.fill_circle(cx + 20.0, cy - 20.0, 9.0, gfx::white(0.9));
                g.fill_circle(cx + 20.0, cy - 20.0, 7.8, gfx::rgba(0, 103, 192, 1.0));
                g.text("3", Face::SB, 9.0, gfx::white(1.0), cx + 13.0, cy - 28.0, 14.0, 16.0, 1, 1, false);
                if e > 4.7 {
                    g.fill_round(cx + 16.0, cy + 10.0, 46.0, 17.0, 4.0, gfx::rgb(0x2b2d33, 1.0));
                    g.text("+ Copy", Face::R, 9.0, gfx::rgb(0xececef, 1.0), cx + 16.0, cy + 10.0, 46.0, 17.0, 1, 1, false);
                }
            }
            3 if (1.3..3.05).contains(&e) => {
                self.draw_ghost_card(g, cx - 42.0, cy - 30.0, 92.0, 64.0, 0, None);
            }
            4 if (1.5..3.8).contains(&e) => {
                self.draw_ghost_card(g, cx - 38.0, cy - 26.0, 84.0, 58.0, 1, Some("Itinerary.pdf"));
            }
            _ => {}
        }
    }
}

enum MiniCard<'a> {
    Text { text: &'a str, note: Option<&'a str> },
    Link { top: &'a str, title: &'a str, url: &'a str },
    Image { name: &'a str },
    Files { names: &'a [&'a str], note: Option<&'a str> },
    FilesExpanded { names: &'a [&'a str], dragging: bool },
    FileSingle { name: &'a str, note: Option<&'a str> },
}

impl Onb {
    fn demo_item_count(&self, e: f64) -> usize {
        match self.step {
            1 => {
                let mut n = 0;
                if e > 4.25 { n += 1; }
                if e > 6.0 { n += 1; }
                if e > 7.55 { n += 1; }
                n
            }
            2 => {
                if e > 5.8 { 1 } else { 0 }
            }
            3 => {
                if e > 1.3 { 2 } else { 3 }
            }
            4 => {
                if e > 3.8 { 2 } else { 1 }
            }
            5 => 3,
            6 => {
                if e > 6.1 { 1 } else { 3 }
            }
            _ => 0,
        }
    }

    fn draw_mini_shelf(&mut self, g: &Gfx, now: f64, open: f32, e: f64) {
        let _ = now;
        let k = 0.72f32;
        let (lx, ly) = (133.6f32, 19.0f32);
        let (full_w, full_h) = (740.0 * k, 210.0 * k);
        let o = open.clamp(0.0, 1.0);
        let so = smoothstep(o as f64) as f32;
        let bw = lerp(198.0, full_w as f64, so as f64) as f32;
        let bh = lerp(3.0, full_h as f64, so as f64) as f32;
        let bx = lx + (full_w - bw) / 2.0;
        g.soft_shadow(bx, ly, bw, bh, 17.0, 10.0 * o, 0.42);
        g.fill_corners(bx, ly, bw, bh, 0.0, 0.0, 17.0, 17.0, gfx::rgb(0, 1.0));
        let st = g.save_state();
        g.clip_corners(bx, ly, bw, bh, 0.0, 0.0, 17.0, 17.0);
        let px = |v: f32| lx + v * k;
        let py = |v: f32| ly + v * k;
        let ps = |v: f32| v * k;
        // Header: filter pills, centered search, count / clear / gear.
        g.fill_round(px(14.0), py(5.0), ps(134.0), ps(30.0), ps(15.0), gfx::rgb(0x141414, 1.0));
        let icons = ["clockCounterClockwise", "textT", "link", "image", "files"];
        for (i, ic) in icons.iter().enumerate() {
            let cx0 = px(16.0 + i as f32 * 26.0);
            let cy0 = py(7.0);
            let sz = ps(26.0);
            if i == 0 {
                g.fill_circle(cx0 + sz / 2.0, cy0 + sz / 2.0, sz / 2.0, gfx::white(1.0));
            }
            let isz = ps(14.0);
            g.draw_icon(ic, cx0 + (sz - isz) / 2.0, cy0 + (sz - isz) / 2.0, isz, if i == 0 { 0x000000 } else { 0xFFFFFF }, if i == 0 { 1.0 } else { 0.72 });
        }
        let searching = self.step == 6;
        let typed = if searching && e > 5.0 { (((e - 5.0) / 0.22).floor() as usize).min(5) } else { 0 };
        let query = if searching && typed > 0 { &"train"[..typed] } else { "" };
        let (sx, sy, sw, sh) = (px(220.0), py(5.0), ps(300.0), ps(30.0));
        g.fill_round(sx, sy, sw, sh, sh / 2.0, gfx::rgb(0x141414, 1.0));
        let msz = ps(13.0);
        g.draw_icon("magnifyingGlass", sx + ps(10.0), sy + (sh - msz) / 2.0, msz, 0xFFFFFF, 0.62);
        if query.is_empty() {
            g.text("Search history...", Face::R, ps(11.5), gfx::white(0.45), sx + ps(28.0), sy, sw - ps(38.0), sh, 0, 1, true);
        } else {
            g.text(query, Face::M, ps(11.5), gfx::white(1.0), sx + ps(28.0), sy, sw - ps(38.0), sh, 0, 1, true);
            if typed < 5 && ((e - 5.0) / 0.22).fract() > 0.45 {
                let qw = g.measure(query, Face::M, ps(11.5));
                g.fill_rect(sx + ps(29.0) + qw, sy + ps(8.0), 1.2, ps(14.0), gfx::white(0.9));
            }
        }
        let gear_x = px(740.0 - 40.0);
        g.fill_circle(gear_x + ps(13.0), py(20.0), ps(14.0), gfx::rgb(0x141414, 1.0));
        g.draw_icon("gearSix", gear_x + ps(6.0), py(13.0), ps(14.0), 0xFFFFFF, 0.9);
        let clw = ps(50.0);
        let clx = gear_x - ps(8.0) - clw;
        g.fill_round(clx, py(7.0), clw, ps(26.0), ps(13.0), gfx::rgb(0x141414, 1.0));
        g.draw_icon("trash", clx + ps(8.0), py(13.0), ps(13.0), 0xFFFFFF, 0.75);
        g.text("Clear", Face::M, ps(10.5), gfx::white(0.75), clx + ps(24.0), py(7.0), ps(26.0), ps(26.0), 0, 1, false);
        let n_items = self.demo_item_count(e);
        let cw2 = ps(34.0);
        let c2x = clx - ps(6.0) - cw2;
        g.fill_round(c2x, py(7.0), cw2, ps(26.0), ps(13.0), gfx::rgb(0x141414, 1.0));
        g.text(&n_items.to_string(), Face::SB, ps(10.5), gfx::white(0.75), c2x, py(7.0), cw2, ps(26.0), 1, 1, false);
        // Cards row.
        let mut cx = px(14.0);
        let cy = py(48.0);
        let ch = ps(146.0);
        let cw = ps(210.0);
        let gap = ps(10.0);
        match self.step {
            1 => {
                let t1 = anim::progress(e, 4.25, 0.3) as f32;
                if t1 > 0.02 {
                    self.mini_card(g, cx, cy + (1.0 - t1) * 8.0, cw, ch, &MiniCard::Text { text: "A sea of clouds forms when cloud fills the valleys below a summit, and the peaks stand above it like islands.", note: None }, false);
                }
                cx += cw + gap;
                let t2 = anim::progress(e, 6.0, 0.3) as f32;
                if t2 > 0.02 {
                    self.mini_card(g, cx, cy + (1.0 - t2) * 8.0, cw, ch, &MiniCard::Link { top: "Web Link · en.wikipedia.org", title: "Sea of clouds", url: "en.wikipedia.org/wiki/Sea_of_clouds" }, false);
                }
                cx += cw + gap;
                let t3 = anim::progress(e, 7.55, 0.3) as f32;
                if t3 > 0.02 {
                    self.mini_card(g, cx, cy + (1.0 - t3) * 8.0, cw, ch, &MiniCard::Image { name: "Summit photo" }, false);
                }
            }
            2 => {
                let t = anim::progress(e, 5.8, 0.32) as f32;
                if t > 0.02 {
                    self.mini_card(g, cx, cy + (1.0 - t) * 8.0, cw, ch, &MiniCard::Files { names: &["Itinerary.pdf", "Trip slides.pptx", "Budget.xlsx"], note: None }, false);
                }
                let ov = anim::progress(e, 2.4, 0.2) as f32;
                let over = e > 3.4 && e < 5.8;
                if ov > 0.02 && e < 5.8 {
                    let a = ov;
                    g.fill_round(px(208.0), cy, ps(332.0), ch, ps(16.0), gfx::rgba(0, 0, 0, 0.86 * a));
                    g.fill_ellipse(px(220.0), cy + ch - ps(54.0), ps(308.0), ps(52.0), gfx::rgba(10, 132, 255, if over { 0.32 } else { 0.20 } * a));
                    for i in 0..12 {
                        let dx = px(226.0) + i as f32 * ps(25.0);
                        if dx + ps(14.0) < px(528.0) {
                            g.fill_round(dx, cy + ps(10.0), ps(14.0), ps(2.0), 1.0, gfx::white((if over { 0.75 } else { 0.5 }) * a));
                        }
                        let dx2 = dx;
                        g.fill_round(dx2, cy + ch - ps(12.0), ps(14.0), ps(2.0), 1.0, gfx::white((if over { 0.75 } else { 0.5 }) * a));
                    }
                    g.draw_icon("downloadSimple", px(360.0), cy + ps(30.0), ps(30.0), 0xFFFFFF, 0.9 * a);
                    g.text("Drop to save", Face::SB, ps(13.0), gfx::white(0.95 * a), px(240.0), cy + ps(66.0), ps(268.0), ps(18.0), 1, 1, false);
                    g.text("Files dropped together become one stack", Face::R, ps(9.5), gfx::white(0.55 * a), px(240.0), cy + ps(84.0), ps(268.0), ps(14.0), 1, 1, true);
                }
            }
            3 => {
                let gone = anim::progress(e, 1.3, 0.25);
                if gone < 0.98 {
                    self.mini_card(g, cx, cy, cw, ch, &MiniCard::Image { name: "Summit photo" }, false);
                }
                cx += cw + gap;
                self.mini_card(g, cx, cy, cw, ch, &MiniCard::Text { text: "A sea of clouds forms when cloud fills the valleys below a summit, and the peaks stand above it like islands.", note: None }, false);
                cx += cw + gap;
                self.mini_card(g, cx, cy, cw, ch, &MiniCard::Link { top: "Web Link · en.wikipedia.org", title: "Sea of clouds", url: "en.wikipedia.org/wiki/Sea_of_clouds" }, false);
            }
            4 => {
                if e <= 3.8 {
                    self.mini_card(g, cx, cy, cw * 2.0 + gap, ch, &MiniCard::FilesExpanded { names: &["Itinerary.pdf", "Trip slides.pptx", "Budget.xlsx"], dragging: e > 1.5 }, false);
                } else {
                    let t = anim::progress(e, 3.8, 0.3) as f32;
                    self.mini_card(g, cx, cy + (1.0 - t) * 8.0, cw, ch, &MiniCard::Files { names: &["Trip slides.pptx", "Budget.xlsx"], note: None }, false);
                    cx += cw + gap;
                    self.mini_card(g, cx, cy + (1.0 - t) * 8.0, cw, ch, &MiniCard::FileSingle { name: "Itinerary.pdf", note: None }, false);
                }
            }
            5 => {
                let dim = anim::progress(e, 1.6, 0.2) > 0.4;
                self.mini_card(g, cx, cy, cw, ch, &MiniCard::Image { name: "Summit photo" }, dim);
                cx += cw + gap;
                self.mini_card(g, cx, cy, cw, ch, &MiniCard::Files { names: &["Itinerary.pdf", "Trip slides.pptx", "Budget.xlsx"], note: None }, false);
                cx += cw + gap;
                self.mini_card(g, cx, cy, cw, ch, &MiniCard::Text { text: "A sea of clouds forms when cloud fills the valleys below a summit, and the peaks stand above it like islands.", note: None }, false);
            }
            6 => {
                let filtered = e > 6.1;
                let note = if e > 3.95 { Some("Train tickets") } else { None };
                self.mini_card(g, cx, cy, cw, ch, &MiniCard::FileSingle { name: "Itinerary.pdf", note }, false);
                if !filtered {
                    cx += cw + gap;
                    self.mini_card(g, cx, cy, cw, ch, &MiniCard::Text { text: "A sea of clouds forms when cloud fills the valleys below a summit, and the peaks stand above it like islands.", note: None }, false);
                    cx += cw + gap;
                    self.mini_card(g, cx, cy, cw, ch, &MiniCard::Link { top: "Web Link · en.wikipedia.org", title: "Sea of clouds", url: "en.wikipedia.org/wiki/Sea_of_clouds" }, false);
                }
            }
            _ => {}
        }
        if o < 0.999 {
            g.fill_rect(lx, ly, full_w, full_h, gfx::black((1.0 - so).clamp(0.0, 1.0)));
        }
        g.restore_state(st);
    }

    fn mini_footer(&self, g: &Gfx, x: f32, y: f32, w: f32, h: f32, badge: &str, badge_col: u32, right: &str) {
        g.text(badge, Face::SB, 8.0, badge_col, x + 9.0, y + h - 21.0, w - 60.0, 14.0, 0, 1, false);
        g.text(right, Face::R, 8.0, gfx::white(0.4), x + w - 50.0, y + h - 21.0, 41.0, 14.0, 2, 1, false);
    }

    fn mini_card(&self, g: &Gfx, x: f32, y: f32, w: f32, h: f32, card: &MiniCard, dim: bool) {
        g.soft_shadow(x, y + 2.0, w, h, 13.0, 5.0, 0.28);
        g.fill_round(x, y, w, h, 13.0, gfx::rgb(0x1a1a1a, 1.0));
        if !matches!(card, MiniCard::FilesExpanded { .. }) {
            g.fill_round(x + 5.0, y + 5.0, w - 10.0, h - 31.0, 9.0, gfx::rgb(0x242424, 1.0));
        }
        let pad = 10.0f32;
        let tw = w - pad * 2.0;
        match card {
            MiniCard::Text { text, note } => {
                let mut ty = y + pad;
                if let Some(n) = note {
                    g.text(n, Face::SB, 9.0, gfx::white(0.95), x + pad, ty, tw, 13.0, 0, 1, true);
                    ty += 14.0;
                }
                let lines = g.wrap(text, Face::R, 9.5, tw, 5);
                for (i, line) in lines.iter().enumerate() {
                    g.text(line, Face::R, 9.5, gfx::white(0.9), x + pad, ty + i as f32 * 13.0, tw, 13.0, 0, 1, false);
                }
                self.mini_footer(g, x, y, w, h, "text", gfx::white(0.5), "now");
            }
            MiniCard::Link { top, title, url } => {
                g.draw_icon("link", x + pad, y + pad, 9.0, 0xFFFFFF, 0.5);
                g.text(top, Face::M, 8.0, gfx::white(0.45), x + pad + 12.0, y + pad - 2.0, tw - 12.0, 13.0, 0, 1, true);
                g.text(title, Face::SB, 9.5, gfx::white(1.0), x + pad, y + pad + 14.0, tw, 14.0, 0, 1, true);
                let bl = g.wrap("A sea of clouds forms when cloud fills the valleys below a summit, and the peaks stand above it like islands.", Face::M, 9.0, tw, 2);
                for (i, line) in bl.iter().enumerate() {
                    g.text(line, Face::M, 9.0, gfx::white(0.9), x + pad, y + pad + 30.0 + i as f32 * 12.0, tw, 12.0, 0, 1, false);
                }
                g.text(url, Face::R, 8.0, gfx::white(0.42), x + pad, y + pad + 58.0, tw, 12.0, 0, 1, true);
                self.mini_footer(g, x, y, w, h, "links", gfx::white(0.9), "now");
            }
            MiniCard::Image { name } => {
                let p = summit();
                g.draw_bgra_cover_round(p.w, p.h, &p.bgra, x + 5.0, y + 5.0, w - 10.0, h - 31.0, 9.0);
                g.text(name, Face::M, 8.5, gfx::white(0.88), x + pad, y + h - 24.0, tw - 36.0, 15.0, 0, 1, true);
                g.text("image", Face::SB, 8.0, gfx::rgb(0x06b6d4, 1.0), x + w - 46.0, y + h - 24.0, 38.0, 15.0, 2, 1, false);
            }
            MiniCard::Files { names, note } => {
                let ccx = x + w / 2.0;
                let ccy = y + 5.0 + (h - 31.0) / 2.0 - 3.0;
                let n = names.len().min(3);
                let pos: [(f32, f32, f32); 3] = [(-14.0, 5.0, -10.0), (15.0, 0.0, 9.0), (0.0, -9.0, -1.0)];
                for i in (0..n).rev() {
                    let (ox, oy, rot) = pos[i.min(2)];
                    file_tile(g, names[i], ccx + ox, ccy + oy, 36.0, rot);
                }
                let badge = format!("{} files", names.len());
                let name = if let Some(nt) = note { (*nt).to_string() } else { names.join(", ") };
                g.text(&badge, Face::SB, 8.0, gfx::white(0.65), x + pad, y + h - 23.0, 40.0, 14.0, 0, 1, false);
                g.text(&name, Face::M, 8.0, gfx::white(0.8), x + pad + 36.0, y + h - 23.0, tw - 74.0, 14.0, 0, 1, true);
                g.text("now", Face::R, 8.0, gfx::white(0.4), x + w - 34.0, y + h - 23.0, 25.0, 14.0, 2, 1, false);
            }
            MiniCard::FilesExpanded { names, dragging } => {
                g.text(&format!("{} files", names.len()), Face::SB, 9.5, gfx::white(0.95), x + pad, y + 6.0, 80.0, 14.0, 0, 1, false);
                g.text("2.9 MB", Face::R, 8.0, gfx::white(0.45), x + pad + 44.0, y + 6.0, 60.0, 14.0, 0, 1, false);
                g.fill_circle(x + pad + 6.0, y + 27.0, 6.0, gfx::rgb(0x262626, 1.0));
                g.draw_icon("caretUp", x + pad + 2.0, y + 23.0, 8.0, 0xFFFFFF, 0.8);
                let mut ry = y + 38.0;
                for (i, name) in names.iter().enumerate() {
                    let drag_i = *dragging && i == 0;
                    if drag_i {
                        g.fill_round(x + 6.0, ry, w - 12.0, 21.0, 6.0, gfx::white(0.07));
                    }
                    file_tile(g, name, x + pad + 9.0, ry + 10.5, 15.0, 0.0);
                    g.text(name, Face::M, 9.0, gfx::white(0.9), x + pad + 21.0, ry, w - 90.0, 21.0, 0, 1, true);
                    g.text(if i == 0 { "402 KB" } else if i == 1 { "2,264 KB" } else { "141 KB" }, Face::R, 8.0, gfx::white(0.45), x + w - 62.0, ry, 52.0, 21.0, 2, 1, false);
                    ry += 22.0;
                }
            }
            MiniCard::FileSingle { name, note } => {
                let (col, lab) = file_kind(name);
                g.text(lab, Face::SB, 8.0, gfx::rgb(col, 1.0), x + 11.0, y + 9.0, 40.0, 12.0, 0, 1, false);
                file_tile(g, name, x + w / 2.0, y + 5.0 + (h - 31.0) / 2.0 + 2.0, 38.0, 0.0);
                let label = if let Some(nt) = note { (*nt).to_string() } else { (*name).to_string() };
                g.text(&label, Face::M, 8.5, gfx::white(0.88), x + pad, y + h - 24.0, tw - 34.0, 15.0, 0, 1, true);
                g.text("now", Face::R, 8.0, gfx::white(0.4), x + w - 34.0, y + h - 24.0, 25.0, 15.0, 2, 1, false);
            }
        }
        if dim {
            g.fill_round(x, y, w, h, 13.0, gfx::rgba(0, 0, 0, 0.45));
        }
    }
}

impl Onb {
    fn draw_preview_flyout(&self, g: &Gfx, e: f64) {
        let t = progress(e, 1.6, 0.34);
        if t <= 0.02 {
            return;
        }
        let a = t as f32;
        let (fx, fw, fh) = (225.0f32, 410.0f32, 252.0f32);
        let fy = 178.0 + (1.0 - ease_flyout(t)) as f32 * 10.0;
        g.soft_shadow(fx, fy, fw, fh, 14.0, 8.0, 0.5 * a);
        g.fill_round(fx, fy, fw, fh, 14.0, gfx::rgb(0x141414, 0.97 * a));
        g.stroke_round(fx, fy, fw, fh, 14.0, gfx::white(0.07 * a), 1.0);
        let st = g.save_state();
        g.clip_corners(fx, fy, fw, fh, 14.0, 14.0, 14.0, 14.0);
        g.draw_icon("image", fx + 12.0, fy + 11.0, 11.0, 0xFFFFFF, 0.7);
        g.text("Summit photos", Face::SB, 10.5, gfx::white(0.92), fx + 28.0, fy + 6.0, 140.0, 20.0, 0, 1, true);
        g.text("· 4 items", Face::M, 9.0, gfx::white(0.48), fx + 118.0, fy + 6.0, 80.0, 20.0, 0, 1, false);
        g.fill_circle(fx + fw - 48.0, fy + 16.0, 11.0, gfx::white(0.10));
        g.draw_icon("copy", fx + fw - 54.0, fy + 10.0, 12.0, 0xFFFFFF, 0.9);
        g.fill_circle(fx + fw - 20.0, fy + 16.0, 11.0, gfx::white(0.08));
        g.draw_icon("x", fx + fw - 25.0, fy + 11.0, 10.0, 0xFFFFFF, 0.8);
        let p = summit();
        for row in 0..2 {
            for col in 0..3 {
                let tx = fx + 12.0 + col as f32 * 131.0;
                let ty = fy + 34.0 + row as f32 * 64.0;
                g.draw_bgra_cover_round(p.w, p.h, &p.bgra, tx, ty, 123.0, 58.0, 7.0);
            }
        }
        let files = ["Itinerary.pdf", "Trip slides.pptx", "Budget.xlsx"];
        for (i, f) in files.iter().enumerate() {
            let ry = fy + 168.0 + i as f32 * 23.0;
            g.fill_round(fx + 12.0, ry, fw - 24.0, 20.0, 6.0, gfx::white(0.035));
            file_tile(g, f, fx + 26.0, ry + 10.0, 14.0, 0.0);
            g.text(f, Face::M, 9.0, gfx::white(0.9), fx + 38.0, ry, 200.0, 20.0, 0, 1, true);
        }
        g.restore_state(st);
    }

    fn draw_find_overlays(&self, g: &Gfx, e: f64) {
        if e > 0.8 && e < 2.25 {
            let (mx, my, mw, rh) = (208.0f32, 92.0f32, 124.0f32, 20.0f32);
            let items = ["Paste", "Copy", "Add note…", "Pin", "Preview", "Delete"];
            let mh = 8.0 + items.len() as f32 * rh;
            g.soft_shadow(mx, my, mw, mh, 10.0, 7.0, 0.45);
            g.fill_round(mx, my, mw, mh, 10.0, gfx::rgb(0x141414, 1.0));
            g.stroke_round(mx, my, mw, mh, 10.0, gfx::white(0.08), 1.0);
            for (i, it) in items.iter().enumerate() {
                let iy = my + 4.0 + i as f32 * rh;
                let hov = i == 2 && e > 1.45;
                if hov {
                    g.fill_round(mx + 4.0, iy, mw - 8.0, rh, 6.0, gfx::white(0.08));
                }
                let col = if *it == "Delete" {
                    if hov { gfx::rgb(0xff6b6b, 1.0) } else { gfx::white(0.85) }
                } else if hov {
                    gfx::white(1.0)
                } else {
                    gfx::white(0.85)
                };
                g.text(it, Face::M, 9.0, col, mx + 12.0, iy, mw - 20.0, rh, 0, 1, true);
            }
        }
        if e >= 2.25 && e < 4.35 {
            let (mx, my, mw, mh) = (208.0f32, 92.0f32, 172.0f32, 98.0f32);
            g.soft_shadow(mx, my, mw, mh, 10.0, 7.0, 0.45);
            g.fill_round(mx, my, mw, mh, 10.0, gfx::rgb(0x141414, 1.0));
            g.stroke_round(mx, my, mw, mh, 10.0, gfx::white(0.08), 1.0);
            g.text("Add note…", Face::SB, 9.5, gfx::white(0.95), mx + 10.0, my + 7.0, mw - 20.0, 14.0, 0, 1, false);
            let iy = my + 25.0;
            g.fill_round(mx + 10.0, iy, mw - 20.0, 24.0, 6.0, gfx::white(0.06));
            g.stroke_round(mx + 10.0, iy, mw - 20.0, 24.0, 6.0, gfx::white(0.22), 1.0);
            let n = (((e - 2.55) / 0.24).floor() as i64).clamp(0, 13) as usize;
            let typed = &"Train tickets"[..n];
            g.text(typed, Face::M, 9.0, gfx::white(1.0), mx + 16.0, iy, mw - 34.0, 24.0, 0, 1, false);
            if n < 13 && ((e - 2.55) / 0.24).fract() > 0.45 {
                let tw = g.measure(typed, Face::M, 9.0);
                g.fill_rect(mx + 17.0 + tw, iy + 6.0, 1.2, 12.0, gfx::white(0.9));
            }
            g.text("Search finds it by these words.", Face::R, 7.5, gfx::white(0.45), mx + 10.0, my + 52.0, mw - 20.0, 12.0, 0, 1, true);
            g.text("Cancel", Face::M, 8.5, gfx::white(0.7), mx + 66.0, my + 70.0, 44.0, 20.0, 1, 1, false);
            let save_h = e > 3.9;
            g.fill_round(mx + mw - 54.0, my + 70.0, 44.0, 20.0, 10.0, gfx::white(if save_h { 1.0 } else { 0.9 }));
            g.text("Save", Face::SB, 8.5, gfx::rgb(0, 1.0), mx + mw - 54.0, my + 70.0, 44.0, 20.0, 1, 1, false);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn open(parent: HWND) {
    unsafe {
        if OPEN.swap(true, Ordering::SeqCst) {
            let cls = wide(CLS);
            let h = FindWindowW(cls.as_ptr(), null_mut());
            if !h.is_null() {
                ShowWindow(h, SW_SHOW);
                SetForegroundWindow(h);
            }
            return;
        }
        let hinst = GetModuleHandleW(null_mut());
        let cls = wide(CLS);
        static REGISTERED: OnceLock<()> = OnceLock::new();
        if REGISTERED.set(()).is_ok() {
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: 0,
                lpfnWndProc: Some(wnd_proc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: null_mut(),
                hCursor: LoadCursorW(null_mut(), 32512u16 as *const u16),
                hbrBackground: null_mut(),
                lpszMenuName: std::ptr::null(),
                lpszClassName: cls.as_ptr(),
                hIconSm: null_mut(),
            };
            RegisterClassExW(&wc);
        }
        let hmon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut dx = 96u32;
        let mut dy = 96u32;
        if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) != 0 || dx == 0 {
            dx = 96;
        }
        let scale = (dx as f64 / 96.0).clamp(0.75, 4.0);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        let work = if GetMonitorInfoW(hmon, &mut mi) != 0 {
            mi.rcWork
        } else {
            RECT { left: 0, top: 0, right: 1920, bottom: 1080 }
        };
        let w = (W as f64 * scale).round() as i32;
        let h = (H as f64 * scale).round() as i32;
        let x = work.left + ((work.right - work.left) - w) / 2;
        let y = work.top + ((work.bottom - work.top) - h) / 2;
        let state = Box::new(Onb::new(parent, scale));
        let state_ptr = Box::into_raw(state);
        let title = wide("Edge-Drop");
        let hwnd = CreateWindowExW(
            0,
            cls.as_ptr(),
            title.as_ptr(),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            w,
            h,
            null_mut(),
            null_mut(),
            hinst,
            state_ptr as *const c_void,
        );
        if hwnd.is_null() {
            OPEN.store(false, Ordering::SeqCst);
            drop(Box::from_raw(state_ptr));
            return;
        }
        (*state_ptr).hwnd = hwnd;
        ShowWindow(hwnd, SW_SHOW);
        SetForegroundWindow(hwnd);
        SetFocus(hwnd);
        SetTimer(hwnd, TIMER_FRAME, 16, None);
        InvalidateRect(hwnd, std::ptr::null(), 0);
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Onb;
    if msg == WM_NCDESTROY {
        if !ptr.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
        }
        OPEN.store(false, Ordering::SeqCst);
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_APP_FINISH {
        if !ptr.is_null() {
            DestroyWindow(hwnd);
        }
        return 0;
    }
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *ptr;
    match msg {
        WM_PAINT => {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            app.paint(hdc);
            EndPaint(hwnd, &ps);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            app.resize();
            InvalidateRect(hwnd, std::ptr::null(), 0);
            0
        }
        WM_TIMER => {
            if !app.finished {
                app.tick(anim::now());
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_MOUSEMOVE => {
            app.on_mouse_move(lparam);
            0
        }
        WM_LBUTTONDOWN => {
            app.on_lbutton_down(lparam);
            0
        }
        WM_LBUTTONUP => {
            app.on_lbutton_up(lparam);
            0
        }
        WM_KEYDOWN => {
            app.on_keydown(wparam as u32);
            0
        }
        WM_CLOSE => {
            app.finish();
            0
        }
        WM_DESTROY => 0,
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
