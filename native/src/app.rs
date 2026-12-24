//! App state, window procedure and all user actions for the native build.

use crate::anim::{self, Spring};
use crate::clipboard::{self, ClipRead};
use crate::closedbar::ClosedBar;
use crate::gfx;
use crate::ghost::Ghost;
use crate::i18n::{I18n, LANGS};
use crate::mediainfo;
use crate::model::{
    data_dir, now_ms, Item, Kind, Settings, Store,
};
use crate::{onboarding, sound, ui};
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::atomic::{AtomicPtr, Ordering};
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    HWND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CombineRgn, CreateCompatibleBitmap, CreateCompatibleDC, CreatePolygonRgn,
    CreateRectRgn, DeleteDC, DeleteObject, GetDC, PatBlt, UpdateWindow, BLACKNESS,
    GetMonitorInfoW, InvalidateRect, MonitorFromPoint, MonitorFromWindow, ReleaseDC, SelectObject,
    SetWindowRgn, HBITMAP, HDC, HGDIOBJ, HMONITOR, HRGN, MONITORINFO,
    MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY, RGN_OR, SRCCOPY,
};
use windows_sys::Win32::System::DataExchange::{
    AddClipboardFormatListener, RemoveClipboardFormatListener,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForMonitor, GetDpiForWindow, MDT_EFFECTIVE_DPI,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetCapture, ReleaseCapture, SetCapture, SetFocus,
};
use windows_sys::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, Shell_NotifyIconW, HDROP, NIF_ICON,
    NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CallNextHookEx, CreateIconIndirect, CreatePopupMenu, DefWindowProcW,
    DestroyCursor, DestroyIcon, DestroyMenu,
    FindWindowW, GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetWindowLongPtrW, GetWindowRect, GetWindowThreadProcessId, LoadCursorW, LoadIconW,
    WindowFromPoint, GA_ROOT,
    PostMessageW, PostQuitMessage, RegisterWindowMessageW, SetCursor, SetForegroundWindow, SetTimer, SetWindowLongPtrW, SetWindowPos,
    SetWindowsHookExW, TrackPopupMenu, UnhookWindowsHookEx, HHOOK, ICONINFO, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSLLHOOKSTRUCT, SWP_NOACTIVATE, SWP_SHOWWINDOW,
    TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTBUTTON, WH_MOUSE_LL, WM_ACTIVATE,
    WM_APP, WM_CHAR, WM_CLIPBOARDUPDATE, WM_DESTROY, WM_DISPLAYCHANGE, WM_DROPFILES,
    WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WM_MOUSEMOVE, WM_MOUSEHWHEEL, WM_MOUSEWHEEL,
    WM_NCCREATE, WM_NULL, WM_PAINT, WM_SETCURSOR, WM_SETTINGCHANGE, WM_SIZE, WM_TIMER,
    WS_EX_NOACTIVATE, CREATESTRUCTW, GWLP_USERDATA,
    GWL_EXSTYLE, HWND_TOPMOST,
};

pub const APP_CLASS: &str = "EdgeDropNativeWindow";
const TIMER_TICK: usize = 1;
const TIMER_SETTLE: usize = 2;
const TIMER_CARET: usize = 4;
const TIMER_ANIM: usize = 5;
const WM_APP_TRAY: u32 = WM_APP + 1;
pub const WM_APP_SHOW: u32 = WM_APP + 2;
/// Wheel delta posted by the low-level mouse hook (low word = signed delta, lparam = horizontal).
const WM_APP_WHEEL: u32 = WM_APP + 8;
/// Pointer to the single App instance, read by the mouse hook on the UI thread.
static HOOK_APP: AtomicPtr<App> = AtomicPtr::new(std::ptr::null_mut());
const WM_DPICHANGED_MSG: u32 = 0x02E0;
const FLARE_HOLD: f64 = 0.78;
const INTRO_MS: f64 = 1.30;
const MAX_STACK: usize = 10;

/// One toast at the bottom of the shelf.
#[derive(Clone)]
pub struct Toast {
    pub text: String,
    pub error: bool,
    pub at: f64,
}

/// Edge relocation choreography (retract, fade, move, beacon, expand).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EdgeStage {
    Retract,
    FadeOut,
    Hold,
    FadeIn,
    Expand,
}

#[derive(Clone)]
pub struct EdgeTrans {
    pub stage: EdgeStage,
    pub since: f64,
    pub to: String,
}

/// Internal drag of a card (to merge into a stack).
#[derive(Clone)]
pub struct Drag {
    pub id: String,
    pub start_x: i32,
    pub start_y: i32,
    pub x: i32,
    pub y: i32,
    pub moved: bool,
}

/// Per-slider wake animation state.
pub struct SliderAnim {
    pub head: Spring,
    pub speed: Spring,
    pub last_x: f64,
    pub detent: i32,
}

/// Length of the copy feedback animation: card press down, checkmark draws
/// on, short hold, fade. Input on the copied card is blocked for this time.
pub const COPY_ANIM_SECS: f64 = 1.0;

/// True when an item has something to show in the preview flyout:
/// text, images, or a stack of more than one file. A single plain file or a
/// folder has nothing to expand.
pub fn item_can_expand(it: &Item) -> bool {
    match &it.data {
        Kind::Image { .. } | Kind::Text { .. } => true,
        Kind::Files { paths } => match paths.len() {
            0 => false,
            1 => {
                let p = &paths[0];
                let (_, is_dir) = mediainfo::bytes_or_zero(p);
                !is_dir && mediainfo::file_kind_of(p, is_dir).kind == "image"
            }
            _ => true,
        },
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Act {
    Card(String),
    PinBtn(String),
    DeleteBtn(String),
    PreviewBtn(String),
    Filter(String),
    FocusSearch,
    ClearQuery,
    ToggleSettings,
    TogglePinned,
    ClearBtn,
    LanguageMenu,
    LangPick(u8),
    Toggle(&'static str),
    Pill(&'static str, String),
    Slider(SliderId),
    SliderPreset(SliderId, &'static str),
    Quit,
    PreviewClose,
    PreviewFormat(u8),
    PreviewFile(String, usize),
    PreviewCopy(String, usize),
    DismissToast(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SliderId {
    HoverDelay,
    VerticalOffset,
}

#[derive(Clone)]
pub struct Hot {
    pub rect: RECT,
    pub act: Act,
}

pub struct Thumb {
    pub w: u32,
    pub h: u32,
    pub _bgra: Vec<u8>,
    /// GDI+ bitmap that borrows `_bgra`; created once so frames do not
    /// recreate and copy the pixels every time.
    pub bmp: *mut c_void,
}

impl Drop for Thumb {
    fn drop(&mut self) {
        crate::gfx::free_bitmap(self.bmp);
        self.bmp = std::ptr::null_mut();
    }
}

/// Result of a background thumbnail decode. `w == 0` means decode failed.
pub struct ThumbDone {
    pub key: String,
    pub w: u32,
    pub h: u32,
    pub bgra: Vec<u8>,
}

/// Decodes and scales one image off the UI thread so no frame waits on disk.
fn spawn_thumb_decode(
    key: String,
    path: std::path::PathBuf,
    max_w: u32,
    max_h: u32,
    tx: std::sync::mpsc::Sender<ThumbDone>,
) {
    std::thread::spawn(move || {
        let built = (|| -> Option<(u32, u32, Vec<u8>)> {
            let img = image::open(&path).ok()?;
            let th = img.thumbnail(max_w, max_h).to_rgba8();
            let (tw, thh) = th.dimensions();
            let mut bgra = vec![0u8; (tw * thh * 4) as usize];
            for (i, px) in th.pixels().enumerate() {
                bgra[i * 4] = px[2];
                bgra[i * 4 + 1] = px[1];
                bgra[i * 4 + 2] = px[0];
                bgra[i * 4 + 3] = 255;
            }
            Some((tw, thh, bgra))
        })();
        let done = match built {
            Some((w, h, bgra)) => ThumbDone {
                key,
                w,
                h,
                bgra,
            },
            None => ThumbDone {
                key,
                w: 0,
                h: 0,
                bgra: Vec::new(),
            },
        };
        let _ = tx.send(done);
    });
}

/// Cached file facts used by cards, rows and the preview flyout.
#[derive(Clone, Copy)]
pub struct FileMeta {
    pub bytes: u64,
    pub is_dir: bool,
    pub kind: mediainfo::FileKind,
    pub is_image: bool,
}

pub struct App {
    pub hwnd: HWND,
    closed_bar: ClosedBar,
    pub store: Store,
    pub settings: Settings,
    pub i18n: I18n,
    pub open: bool,
    pub hover_opened: bool,
    pub settings_open: bool,
    pub filter: String,
    pub query: String,
    pub search_text_x: f32,
    pub search_text_w: f32,
    pub search_shift: f32,
    pub search_bounds: Vec<f32>,
    pub search_active: bool,
    pub caret_on: bool,
    pub caret: usize,
    pub scroll: f64,
    pub max_scroll: i32,
    pub scroll_vis: f64,
    pub settings_scroll: f64,
    pub settings_scroll_vis: f64,
    pub lang_scroll_vis: f64,
    pub in_anim: bool,
    pub render_pending: bool,
    /// A transition (open / close / edge move) frame is waiting at the end of
    /// the current animation tick.
    transition_pending: bool,
    pub list_top: i32,
    pub list_bottom: i32,
    pub hot: Vec<Hot>,
    pub hover_id: Option<String>,
    pub hover_act: Option<Act>,
    pub scale: f64,
    pub mon_hmon: HMONITOR,
    pub mon_full: RECT,
    pub mon_work: RECT,
    pub panel_rect: RECT,
    pub win_rect: RECT,
    pub hover_start: u64,
    pub leave_start: u64,
    pub prev_fg: HWND,
    pub menu_open: bool,
    pub drag_slider: Option<SliderId>,
    pub pressed: Option<Act>,
    pub last_seq: u32,
    pub last_key: String,
    pub last_captured_at: u64,
    pub thumbs: HashMap<String, Rc<Thumb>>,
    pub tray_icon: *mut c_void,
    pub tray_added: bool,
    pub taskbar_msg: u32,
    pub bb_dc: HDC,
    pub bb_bmp: HBITMAP,
    pub bb_old: HGDIOBJ,
    pub bb_w: i32,
    pub bb_h: i32,
    /// Snapshot of the blade content (without the open / close veil), reused
    /// by the transition frames so the shelf is not redrawn on every step.
    snap_dc: HDC,
    snap_bmp: HBITMAP,
    snap_old: HGDIOBJ,
    snap_w: i32,
    snap_h: i32,
    snap_valid: bool,
    /// True while the snap bitmap holds the clean shelf frame behind a
    /// running merge cloud, so puff frames can restore it with one BitBlt.
    puff_bg_valid: bool,
    pub hcur_hand: *mut c_void,
    pub hcur_grab: *mut c_void,
    pub hcur_arrow: *mut c_void,
    pub hcur_ibeam: *mut c_void,
    pub mouse_hook: HHOOK,
    pub region_sig: u64,
    pub quitting: bool,
    pub clear_confirm: bool,
    pub pinned_open: bool,
    pub lang_open: bool,
    pub lang_scroll: f64,
    pub lang_max_scroll: i32,
    pub lang_anchor: RECT,
    pub copied_id: Option<String>,
    pub copied_until: u64,
    /// Index of the copied file inside a stack (None for a whole item).
    pub copied_sub: Option<usize>,
    /// Start time of the copy press + checkmark animation (0 when idle).
    pub copied_at: f64,
    /// Color format row copied in the preview flyout (0 HEX, 1 RGB, 2 HSL).
    pub copied_fmt: Option<u8>,
    pub settings_max_scroll: i32,
    // ---- motion / liquid feel ----
    pub closing: bool,
    pub open_s: Spring,
    pub open_at: f64,
    pub close_at: f64,
    pub content_alpha: f32,
    pub anim_on: bool,
    pub last_t: f64,
    pub blade_w: f32,
    pub blade_h: f32,
    pub hit_dx: i32,
    pub hit_dy: i32,
    pub extra_regions: Vec<(RECT, i32, i32, i32, i32)>, // x,y,w,h,radii(tl,tr,br,bl) in window px
    pub preview_id: Option<String>,
    pub preview_closing: bool,
    pub preview_in_at: f64,
    pub preview_out_at: f64,
    pub preview_swap_at: f64,
    pub frame_due: bool,
    pub thumb_fail: std::collections::HashSet<String>,
    pub thumb_tx: std::sync::mpsc::Sender<ThumbDone>,
    pub thumb_rx: std::sync::mpsc::Receiver<ThumbDone>,
    pub thumb_pending: std::collections::HashSet<String>,
    /// A decoded thumbnail arrived since the last painted frame.
    pub thumbs_changed: bool,
    /// Cached card heights keyed by (item id, column width, font scale).
    pub height_cache: std::cell::RefCell<HashMap<(i32, i32), HashMap<String, f32>>>,
    /// Card layout style per item, so code/colour detection runs once.
    pub style_cache: std::cell::RefCell<HashMap<String, mediainfo::CardStyle>>,
    /// Wrapped preview body lines, keyed by width, font px, face, then item id.
    pub preview_text_cache:
        std::cell::RefCell<HashMap<(i32, i32, bool), HashMap<String, std::rc::Rc<Vec<String>>>>>,
    /// Cached (size, kind) for file paths, so scrolling never stats files.
    pub file_meta_cache: std::cell::RefCell<HashMap<String, FileMeta>>,
    /// Time of the last painted frame (used to throttle scroll repaints).
    pub last_draw: f64,
    pub preview_scroll: f64,
    pub preview_scroll_vis: f64,
    pub preview_max_scroll: i32,
    pub preview_screen_rect: RECT,
    /// Cached extended-view body render (scroll and open / close frames).
    pub pbody: PreviewBodyCache,
    /// Set by the wheel handler while the pointer is over the open flyout:
    /// the next timer tick repaints only the flyout, not the shelf.
    preview_frame_due: bool,
    /// Bumped whenever a thumbnail finishes decoding, so cached preview
    /// content knows to rebuild.
    pub thumb_gen: u64,
    pub pinned_s: Spring,
    pub seg_thumb: Spring,
    pub seg_held: Option<usize>,
    pub toggles: HashMap<String, Spring>,
    pub sliders: HashMap<u8, SliderAnim>,
    pub toasts: Vec<Toast>,
    pub drag: Option<Drag>,
    /// Card under the drag that cannot take the dragged card (red highlight).
    pub drag_invalid_id: Option<String>,
    /// Layered window that carries the picked-up card under the cursor.
    ghost: Ghost,
    ghost_off_x: f32,
    ghost_off_y: f32,
    ghost_w: i32,
    ghost_h: i32,
    ghost_card: (f32, f32, f32, f32),
    /// Cloud puff after a merge (blade-local centre, card width).
    pub puff: Option<Puff>,
    /// Ghost flying back to the source card after a drop that did not merge.
    rebound: Option<Rebound>,
    pub flare_until_on: f64,
    pub flare_at: f64,
    pub flare_on: bool,
    pub flare_s: Spring,
    pub flare_icon_s: Spring,
    pub intro_at: f64,
    pub intro_done: bool,
    pub edge_trans: Option<EdgeTrans>,
    pub enter_at: f64,
    pub enter_id: Option<String>,
    pub pin_glow_at: f64,
    pub pin_glow_kind: i8,
    pub stay_until: u64,
    pub drag_open_at: f64,
    pub ext_drag: bool,
    pub ext_drag_at: f64,
    pub drag_step: i32,
    pub drag_cue_s: Spring,
    pub drag_glow_s: Spring,
    pub drag_catch_since: Option<f64>,
    pub drag_over: bool,
    pub drag_hold_until: f64,
    pub drag_lost_at: Option<f64>,
    pub drop_accept_at: f64,
    pub drag_opened: bool,
    pub drop_target_id: Option<String>,
}

/// Duration of the cloud puff after a card merges into a stack.
pub const PUFF_SECS: f64 = 0.6;
/// Duration of a ghost flying back to its card after a drop that did not merge.
pub const REBOUND_SECS: f64 = 0.36;

/// Puff cloud thrown up where a card merged into a stack. `x` / `y` are
/// blade-local; `size` is the width of the card that took the drop.
#[derive(Clone, Copy)]
pub struct Puff {
    pub at: f64,
    pub x: f32,
    pub y: f32,
    pub size: f32,
}

/// A drag ghost springing back to the card it was picked up from.
#[derive(Clone, Copy)]
pub struct Rebound {
    pub at: f64,
    pub from_cx: f32,
    pub from_cy: f32,
    pub from_w: f32,
    pub from_h: f32,
    pub to_cx: f32,
    pub to_cy: f32,
    pub to_w: f32,
    pub to_h: f32,
}

/// Cache key for the extended view's cached body bitmap. Every property
/// that changes the painted body must be included, or a stale bitmap could
/// be shown.
#[derive(Clone, PartialEq)]
pub struct PreviewCacheKey {
    pub id: String,
    pub data: u64,
    pub scale: u32,
    pub fs: u32,
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
    pub content_h: u32,
    pub view_top: u32,
    pub view_h: u32,
    pub thumb_gen: u64,
    pub top: bool,
    pub right: bool,
    pub reduce: bool,
}

/// One tall transparent bitmap holding the extended view's body content
/// (cards, photos, text) rendered once. Scroll and open / close frames copy
/// it instead of redrawing every card, image and text line per frame.
pub struct PreviewBodyCache {
    pub pixels: Vec<u32>,
    pub bmp: *mut c_void,
    pub w: i32,
    pub h: i32,
    pub key: Option<PreviewCacheKey>,
}

impl PreviewBodyCache {
    pub fn new() -> Self {
        Self { pixels: Vec::new(), bmp: std::ptr::null_mut(), w: 0, h: 0, key: None }
    }
    pub fn clear(&mut self) {
        if !self.bmp.is_null() {
            gfx::free_bitmap(self.bmp);
            self.bmp = std::ptr::null_mut();
        }
        // Replace the buffer so its memory is released right away (clear()
        // keeps the capacity of a multi-megabyte allocation).
        self.pixels = Vec::new();
        self.w = 0;
        self.h = 0;
        self.key = None;
    }
}

impl Drop for PreviewBodyCache {
    fn drop(&mut self) {
        self.clear();
    }
}

impl App {
    pub fn new() -> Box<App> {
        let dir = data_dir();
        let settings = Settings::load(&dir);
        let mut store = Store::load(dir.clone());
        store.auto_delete_hours = settings.auto_delete_hours;
        store.history_limit = settings.history_limit;
        if settings.clear_unpinned_on_restart {
            store.clear_unpinned_on_start();
        }
        store.prune();
        store.save();
        let i18n = I18n::load(&settings.language);
        let (thumb_tx, thumb_rx) = std::sync::mpsc::channel();
        let mut app = Box::new(App {
            hwnd: std::ptr::null_mut(),
            closed_bar: ClosedBar::new(),
            store,
            settings,
            i18n,
            open: false,
            hover_opened: false,
            settings_open: false,
            filter: "all".into(),
            query: String::new(),
            search_text_x: 0.0,
            search_text_w: 0.0,
            search_shift: 0.0,
            search_bounds: Vec::new(),
            search_active: false,
            caret_on: true,
            caret: 0,
            scroll: 0.0,
            max_scroll: 0,
            scroll_vis: 0.0,
            settings_scroll: 0.0,
            settings_scroll_vis: 0.0,
            lang_scroll_vis: 0.0,
            in_anim: false,
            render_pending: false,
            transition_pending: false,
            list_top: 0,
            list_bottom: 0,
            hot: Vec::new(),
            hover_id: None,
            hover_act: None,
            scale: 1.0,
            mon_hmon: std::ptr::null_mut(),
            mon_full: RECT { left: 0, top: 0, right: 1920, bottom: 1080 },
            mon_work: RECT { left: 0, top: 0, right: 1920, bottom: 1040 },
            panel_rect: RECT { left: 0, top: 0, right: 420, bottom: 500 },
            win_rect: RECT { left: 0, top: 0, right: 4, bottom: 120 },
            hover_start: 0,
            leave_start: 0,
            prev_fg: std::ptr::null_mut(),
            menu_open: false,
            drag_slider: None,
            pressed: None,
            last_seq: clipboard::sequence_number(),
            last_key: String::new(),
            last_captured_at: 0,
            thumbs: HashMap::new(),
            tray_icon: std::ptr::null_mut(),
            tray_added: false,
            taskbar_msg: 0,
            bb_dc: std::ptr::null_mut(),
            bb_bmp: std::ptr::null_mut(),
            bb_old: std::ptr::null_mut(),
            bb_w: 0,
            bb_h: 0,
            snap_dc: std::ptr::null_mut(),
            snap_bmp: std::ptr::null_mut(),
            snap_old: std::ptr::null_mut(),
            snap_w: 0,
            snap_h: 0,
            snap_valid: false,
            puff_bg_valid: false,
            hcur_hand: std::ptr::null_mut(),
            hcur_grab: std::ptr::null_mut(),
            hcur_arrow: std::ptr::null_mut(),
            hcur_ibeam: std::ptr::null_mut(),
            mouse_hook: std::ptr::null_mut(),
            region_sig: 0,
            quitting: false,
            clear_confirm: false,
            pinned_open: false,
            lang_open: false,
            lang_scroll: 0.0,
            lang_max_scroll: 0,
            lang_anchor: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            copied_id: None,
            copied_until: 0,
            copied_sub: None,
            copied_at: 0.0,
            copied_fmt: None,
            settings_max_scroll: 0,
            closing: false,
            open_s: Spring::bounce(0.0, 0.38, 0.86),
            open_at: 0.0,
            close_at: 0.0,
            content_alpha: 0.0,
            anim_on: false,
            last_t: anim::now(),
            blade_w: 0.0,
            blade_h: 0.0,
            hit_dx: 0,
            hit_dy: 0,
            extra_regions: Vec::new(),
            preview_id: None,
            preview_closing: false,
            preview_in_at: 0.0,
            preview_out_at: 0.0,
            preview_swap_at: 0.0,
            frame_due: false,
            thumb_fail: std::collections::HashSet::new(),
            thumb_tx,
            thumb_rx,
            thumb_pending: std::collections::HashSet::new(),
            thumbs_changed: false,
            height_cache: std::cell::RefCell::new(HashMap::new()),
            style_cache: std::cell::RefCell::new(HashMap::new()),
            preview_text_cache: std::cell::RefCell::new(HashMap::new()),
            file_meta_cache: std::cell::RefCell::new(HashMap::new()),
            last_draw: 0.0,
            preview_scroll: 0.0,
            preview_scroll_vis: 0.0,
            preview_max_scroll: 0,
            preview_screen_rect: RECT { left: 0, top: 0, right: 0, bottom: 0 },
            pbody: PreviewBodyCache::new(),
            preview_frame_due: false,
            thumb_gen: 0,
            pinned_s: Spring::new(0.0),
            seg_thumb: Spring::new(0.0),
            seg_held: None,
            toggles: HashMap::new(),
            sliders: HashMap::new(),
            toasts: Vec::new(),
            drag: None,
            drag_invalid_id: None,
            ghost: Ghost::new(),
            ghost_off_x: 0.0,
            ghost_off_y: 0.0,
            ghost_w: 0,
            ghost_h: 0,
            ghost_card: (0.0, 0.0, 0.0, 0.0),
            puff: None,
            rebound: None,
            flare_until_on: 0.0,
            flare_at: 0.0,
            flare_on: false,
            flare_s: Spring::bounce(0.0, 0.40, 0.72),
            flare_icon_s: Spring::bounce(0.0, 0.34, 0.62),
            intro_at: 0.0,
            intro_done: false,
            edge_trans: None,
            enter_at: 0.0,
            enter_id: None,
            pin_glow_at: 0.0,
            pin_glow_kind: 0,
            stay_until: 0,
            drag_open_at: 0.0,
            ext_drag: false,
            ext_drag_at: 0.0,
            drag_step: 0,
            drag_cue_s: Spring::response(0.0, 0.24),
            drag_glow_s: Spring::response(0.0, 0.22),
            drag_catch_since: None,
            drag_over: false,
            drag_hold_until: 0.0,
            drag_lost_at: None,
            drop_accept_at: 0.0,
            drag_opened: false,
            drop_target_id: None,
        });
        sound::set_enabled(app.settings.sound_effects);
        app.apply_login(self_login_bool(&app.settings));
        app.set_monitor(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) });
        app.update_store_policy();
        app
    }

    pub fn px(&self, v: f64) -> i32 {
        (v * self.scale).round() as i32
    }

    pub fn update_store_policy(&mut self) {
        self.store.auto_delete_hours = self.settings.auto_delete_hours;
        self.store.history_limit = self.settings.history_limit;
    }

    pub fn on_create(&mut self, hwnd: HWND) {
        self.hwnd = hwnd;
        self.closed_bar.init();
        self.ghost.init();
        self.install_wheel_hook();
        unsafe {
            AddClipboardFormatListener(hwnd);
            DragAcceptFiles(hwnd, 1);
            self.hcur_arrow = LoadCursorW(std::ptr::null_mut(), 32512u16 as *const u16);
            self.hcur_hand = LoadCursorW(std::ptr::null_mut(), 32649u16 as *const u16);
            self.hcur_ibeam = LoadCursorW(std::ptr::null_mut(), 32513u16 as *const u16);
            let grab = Self::make_grab_cursor();
            self.hcur_grab = if grab.is_null() { self.hcur_hand } else { grab };
            self.taskbar_msg = RegisterWindowMessageW(crate::util::wide("TaskbarCreated").as_ptr());
            self.tray_icon = self.make_tray_icon();
            self.tray_add();
            SetTimer(hwnd, TIMER_TICK, 30, None);
        }
        self.last_seq = clipboard::sequence_number();
        self.position_closed();
        self.intro_at = anim::now();
        self.intro_done = false;
        self.kick_anim();
        self.render_now();
        if self.settings.onboarding_version.unwrap_or(0) < 2 && !self.settings.tutorial_completed {
            onboarding::open(self.hwnd);
        }
    }

    /// Installs a low-level mouse hook so the shelf (a never-focused tool window)
    /// still receives wheel input while the cursor is over it.
    fn install_wheel_hook(&mut self) {
        if !self.mouse_hook.is_null() {
            return;
        }
        unsafe {
            HOOK_APP.store(self as *mut App, Ordering::Relaxed);
            let hmod = GetModuleHandleW(std::ptr::null());
            self.mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(wheel_hook_proc), hmod, 0);
        }
    }

    fn remove_wheel_hook(&mut self) {
        if !self.mouse_hook.is_null() {
            unsafe {
                UnhookWindowsHookEx(self.mouse_hook);
                self.mouse_hook = std::ptr::null_mut();
            }
        }
        if HOOK_APP.load(Ordering::Relaxed) == self as *const App as *mut App {
            HOOK_APP.store(std::ptr::null_mut(), Ordering::Relaxed);
        }
    }

    /// Builds the closed-hand ("grabbing") cursor shown while a card follows
    /// the pointer. Returns null when GDI+ or CreateIconIndirect fails; the
    /// caller then keeps the system hand cursor.
    fn make_grab_cursor() -> *mut c_void {
        let mut pixels: Vec<u32> = vec![0u32; 32 * 32];
        let Some((g, bmp)) = gfx::Gfx::new_layer(pixels.as_mut_ptr() as *mut c_void, 32, 32) else {
            return std::ptr::null_mut();
        };
        g.clear(0);
        // Closed fist: palm, four folded fingers, thumb across the front.
        let shapes: [(f32, f32, f32, f32, f32); 6] = [
            (9.0, 13.0, 17.0, 14.0, 5.0),
            (9.2, 6.8, 3.7, 10.5, 1.85),
            (13.4, 5.8, 3.7, 11.5, 1.85),
            (17.6, 5.8, 3.7, 11.5, 1.85),
            (21.8, 6.8, 3.7, 10.5, 1.85),
            (3.8, 17.0, 11.0, 5.0, 2.5),
        ];
        // Dark outline first, then the white fill on top.
        for &(x, y, w, h, r) in &shapes {
            g.fill_round(x - 1.3, y - 1.3, w + 2.6, h + 2.6, r + 1.3, gfx::rgb(0, 1.0));
        }
        for &(x, y, w, h, r) in &shapes {
            g.fill_round(x, y, w, h, r, gfx::white(1.0));
        }
        drop(g);
        gfx::free_bitmap(bmp);
        // Cursors use straight alpha: undo the layer's premultiplied channels.
        for p in pixels.iter_mut() {
            let a = *p >> 24;
            if a > 0 && a < 255 {
                let r = (((*p >> 16) & 0xff) * 255 / a).min(255);
                let g2 = (((*p >> 8) & 0xff) * 255 / a).min(255);
                let b = ((*p & 0xff) * 255 / a).min(255);
                *p = (a << 24) | (r << 16) | (g2 << 8) | b;
            }
        }
        unsafe {
            // 1 bpp mask: 1 = transparent, 0 = use the colour pixel.
            let mut mask_bits = [0u8; 32 * 4];
            for y in 0..32 {
                for x in 0..32 {
                    if pixels[y * 32 + x] >> 24 < 16 {
                        mask_bits[y * 4 + x / 8] |= 0x80 >> (x % 8);
                    }
                }
            }
            let bmi = crate::util::bitmap_info(32, 32);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let dc = GetDC(std::ptr::null_mut());
            let color = windows_sys::Win32::Graphics::Gdi::CreateDIBSection(
                dc,
                &bmi,
                windows_sys::Win32::Graphics::Gdi::DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            let mut cur: *mut c_void = std::ptr::null_mut();
            if !color.is_null() && !bits.is_null() {
                std::ptr::copy_nonoverlapping(
                    pixels.as_ptr() as *const u8,
                    bits as *mut u8,
                    32 * 32 * 4,
                );
                let mask = windows_sys::Win32::Graphics::Gdi::CreateBitmap(
                    32,
                    32,
                    1,
                    1,
                    mask_bits.as_ptr() as *const c_void,
                );
                let info = ICONINFO {
                    fIcon: 0,
                    xHotspot: 11,
                    yHotspot: 8,
                    hbmMask: mask,
                    hbmColor: color,
                };
                cur = CreateIconIndirect(&info);
                if !mask.is_null() {
                    DeleteObject(mask);
                }
            }
            if !color.is_null() {
                DeleteObject(color);
            }
            ReleaseDC(std::ptr::null_mut(), dc);
            cur
        }
    }

    fn make_tray_icon(&self) -> *mut c_void {
        unsafe {
            // Draw a small 32x32 shelf icon: dark rounded square with a white bar.
            let mut bgra = vec![0u8; 32 * 32 * 4];
            for y in 0..32i32 {
                for x in 0..32i32 {
                    let dx = if x < 6 { 6 - x } else if x > 25 { x - 25 } else { 0 };
                    let dy = if y < 6 { 6 - y } else if y > 25 { y - 25 } else { 0 };
                    let inside = dx * dx + dy * dy <= 36;
                    if !inside {
                        continue;
                    }
                    let (r, g, b) = if (10..22).contains(&x) && (6..26).contains(&y) && !(14..18).contains(&x) {
                        (245u8, 245u8, 245u8)
                    } else {
                        (16u8, 16u8, 16u8)
                    };
                    let o = ((y * 32 + x) * 4) as usize;
                    bgra[o] = b;
                    bgra[o + 1] = g;
                    bgra[o + 2] = r;
                    bgra[o + 3] = 255;
                }
            }
            let bmi = crate::util::bitmap_info(32, 32);
            let mut bits: *mut c_void = std::ptr::null_mut();
            let dc = GetDC(std::ptr::null_mut());
            let color = windows_sys::Win32::Graphics::Gdi::CreateDIBSection(
                dc,
                &bmi,
                windows_sys::Win32::Graphics::Gdi::DIB_RGB_COLORS,
                &mut bits,
                std::ptr::null_mut(),
                0,
            );
            if !color.is_null() && !bits.is_null() {
                std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
            }
            let mask = windows_sys::Win32::Graphics::Gdi::CreateBitmap(32, 32, 1, 1, std::ptr::null());
            let info = ICONINFO {
                fIcon: 1,
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask,
                hbmColor: color,
            };
            let icon = CreateIconIndirect(&info);
            if !mask.is_null() {
                DeleteObject(mask);
            }
            if !color.is_null() {
                DeleteObject(color);
            }
            ReleaseDC(std::ptr::null_mut(), dc);
            if icon.is_null() {
                LoadIconW(std::ptr::null_mut(), 32512u16 as *const u16)
            } else {
                icon
            }
        }
    }

    pub fn tray_nid(&self) -> NOTIFYICONDATAW {
        let mut nid: NOTIFYICONDATAW = unsafe { std::mem::zeroed() };
        nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        nid.hWnd = self.hwnd;
        nid.uID = 1;
        nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        nid.uCallbackMessage = WM_APP_TRAY;
        nid.hIcon = self.tray_icon;
        let tip = crate::util::wide("Edge-Drop");
        for (i, u) in tip.iter().take(127).enumerate() {
            nid.szTip[i] = *u;
        }
        nid
    }

    pub fn tray_add(&mut self) {
        let nid = self.tray_nid();
        let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) } != 0;
        if !ok {
            // The shell can be busy during logon; retry shortly.
            unsafe {
                SetTimer(self.hwnd, TIMER_TICK, 30, None);
            }
        }
        self.tray_added = ok;
    }

    // ------------------------------------------------------------------
    // Monitors and window placement
    // ------------------------------------------------------------------

    pub fn set_monitor(&mut self, hmon: HMONITOR) {
        unsafe {
            let mut mi: MONITORINFO = std::mem::zeroed();
            mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
            if GetMonitorInfoW(hmon, &mut mi) == 0 {
                return;
            }
            let mut dx = 96u32;
            let mut dy = 96u32;
            if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) != 0 || dx == 0 {
                dx = 96;
            }
            self.mon_hmon = hmon;
            self.mon_full = mi.rcMonitor;
            self.mon_work = mi.rcWork;
            self.scale = (dx as f64 / 96.0).clamp(0.75, 4.0);
        }
    }

    pub fn is_top(&self) -> bool {
        self.settings.stick_position == "top"
    }

    pub fn is_right(&self) -> bool {
        self.settings.stick_position == "right"
    }

    /// Blender width of the top dock: min(workW - 60, 1080) px.
    pub fn dock_w(&self) -> i32 {
        let ww = (self.mon_work.right - self.mon_work.left).max(1);
        (ww - self.px(60.0)).min(self.px(1080.0)).max(self.px(200.0))
    }

    fn bar_len(&self) -> i32 {
        if self.is_top() {
            // The horizontal bar keeps the default 25% edge length.
            self.px(275.0).min((self.mon_work.right - self.mon_work.left).max(40))
        } else {
            // The side bar spans the default 25% of the work area height.
            let h = (self.mon_work.bottom - self.mon_work.top).max(1);
            ((h as f64 * 0.25).round() as i32).clamp(self.px(24.0), h)
        }
    }

    /// The open blade (without flyout gutters) in screen pixels.
    pub fn blade_open_rect(&self) -> RECT {
        let w = self.mon_work;
        let px = |v: f64| -> i32 { (v * self.scale).round() as i32 };
        let work_w = (w.right - w.left).max(1);
        let work_h = (w.bottom - w.top).max(1);
        if self.is_top() {
            let bw = self.dock_w();
            let free = (work_w - bw).max(0) as f64;
            let x = w.left + (free * self.settings.horizontal_offset).round() as i32;
            // The top dock keeps the same height with settings open: the
            // settings live in one horizontal row of cards inside the blade.
            let hgt = px(210.0).min(work_h);
            RECT { left: x, top: w.top, right: x + bw, bottom: w.top + hgt }
        } else {
            let pw = px(ui::PANEL_W).min(work_w);
            let ph = ((work_h as f64) * self.settings.panel_height).round() as i32;
            let ph = ph.clamp(px(260.0).min(work_h), work_h);
            let y = w.top + ((work_h - ph) as f64 * self.settings.vertical_offset).round() as i32;
            if self.is_right() {
                RECT { left: w.right - pw, top: y, right: w.right, bottom: y + ph }
            } else {
                RECT { left: w.left, top: y, right: w.left + pw, bottom: y + ph }
            }
        }
    }

    pub fn compute_bar_rect(&self) -> RECT {
        let w = self.mon_work;
        let px = |v: f64| -> i32 { (v * self.scale).round() as i32 };
        let thick = px(self.settings.hot_zone_width.max(1) as f64).max(2);
        let blade = self.blade_open_rect();
        let len = self.bar_len();
        // The trigger strip is always centred on the blade.
        match self.settings.stick_position.as_str() {
            "right" => {
                let cy = (blade.top + blade.bottom) / 2;
                let y = (cy - len / 2).clamp(w.top, (w.bottom - len).max(w.top));
                RECT { left: w.right - thick, top: y, right: w.right, bottom: y + len }
            }
            "top" => {
                let cx = (blade.left + blade.right) / 2;
                let x = (cx - len / 2).clamp(w.left, (w.right - len).max(w.left));
                RECT { left: x, top: w.top, right: x + len, bottom: w.top + thick }
            }
            _ => {
                let cy = (blade.top + blade.bottom) / 2;
                let y = (cy - len / 2).clamp(w.top, (w.bottom - len).max(w.top));
                RECT { left: w.left, top: y, right: w.left + thick, bottom: y + len }
            }
        }
    }

    /// Extra window space needed by the side preview flyout.
    pub fn flyout_extra(&self) -> (i32, i32) {
        if self.preview_id.is_none() {
            return (0, 0);
        }
        let fw = self.px(440.0);
        let gap = self.px(12.0);
        if self.is_top() {
            (0, gap + self.px(460.0))
        } else {
            (gap + fw, 0)
        }
    }

    pub fn compute_panel_rect(&self) -> RECT {
        let b = self.blade_open_rect();
        let (ew, eh) = self.flyout_extra();
        if self.is_right() {
            RECT { left: b.left - ew, top: b.top, right: b.right, bottom: b.bottom }
        } else if self.is_top() {
            RECT { left: b.left, top: b.top, right: b.right, bottom: b.bottom + eh }
        } else {
            RECT { left: b.left, top: b.top, right: b.right + ew, bottom: b.bottom }
        }
    }

    /// Window rect while closed: starts exactly at the screen edge so the bar
    /// sits flush against it, and reaches inward for the copy tab.
    pub fn closed_window_rect(&self) -> RECT {
        let bar = self.compute_bar_rect();
        let px = |v: f64| -> i32 { (v * self.scale).round() as i32 };
        let depth = px(48.0) + px(10.0);
        let extra_len = ((self.bar_len() as f64) * 0.08).max(px(8.0) as f64) as i32;
        let mut r = bar;
        match self.settings.stick_position.as_str() {
            "right" => {
                r.left -= depth;
                r.top -= extra_len;
                r.bottom += extra_len;
            }
            "top" => {
                r.left -= extra_len;
                r.right += extra_len;
                r.bottom += depth;
            }
            _ => {
                r.right += depth;
                r.top -= extra_len;
                r.bottom += extra_len;
            }
        }
        r
    }

    /// Fixed window rectangle: the union of the open blade (plus flyout
    /// gutter) and the closed bar window. Opening and closing never move or
    /// resize the window, so the backbuffer is not rebuilt and no WM_SIZE
    /// repaint fires mid-animation.
    pub fn window_rect(&self) -> RECT {
        let panel = self.compute_panel_rect();
        // Always reserve the full preview gutter (even when no preview is
        // open) so opening or closing the preview never moves or resizes the
        // window and never rebuilds the backbuffer.
        let b = self.blade_open_rect();
        let fw = self.px(440.0);
        let gap = self.px(12.0);
        let full = if self.is_top() {
            RECT { left: b.left, top: b.top, right: b.right, bottom: b.bottom + gap + self.px(460.0) }
        } else if self.is_right() {
            RECT { left: b.left - gap - fw, top: b.top, right: b.right, bottom: b.bottom }
        } else {
            RECT { left: b.left, top: b.top, right: b.right + gap + fw, bottom: b.bottom }
        };
        let c = self.closed_window_rect();
        RECT {
            left: panel.left.min(full.left).min(c.left),
            top: panel.top.min(full.top).min(c.top),
            right: panel.right.max(full.right).max(c.right),
            bottom: panel.bottom.max(full.bottom).max(c.bottom),
        }
    }

    fn apply_window_rect(&mut self, r: RECT) {
        let w = (r.right - r.left).max(1);
        let h = (r.bottom - r.top).max(1);
        let old = self.win_rect;
        let changed = r.left != old.left || r.top != old.top || r.right != old.right || r.bottom != old.bottom;
        if !changed && !self.bb_dc.is_null() && self.bb_w == w && self.bb_h == h {
            return;
        }
        self.win_rect = r;
        if changed {
            unsafe {
                SetWindowPos(
                    self.hwnd,
                    HWND_TOPMOST,
                    r.left,
                    r.top,
                    w,
                    h,
                    SWP_NOACTIVATE | SWP_SHOWWINDOW,
                );
            }
        }
        if self.bb_dc.is_null() || self.bb_w != w || self.bb_h != h {
            self.free_backbuffer();
            self.bb_w = w;
            self.bb_h = h;
        }
    }

    fn set_click_through(&mut self, on: bool) {
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            const WS_EX_TRANSPARENT_BIT: isize = 0x20;
            let next = if on { style | WS_EX_TRANSPARENT_BIT } else { style & !WS_EX_TRANSPARENT_BIT };
            if next != style {
                SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, next);
            }
        }
    }

    pub fn position_closed(&mut self) {
        self.panel_rect = self.compute_panel_rect();
        let r = self.window_rect();
        self.apply_window_rect(r);
        self.set_click_through(true);
    }

    pub fn position_open(&mut self) {
        let panel = self.compute_panel_rect();
        let blade = self.blade_open_rect();
        self.panel_rect = panel;
        let r = self.window_rect();
        self.hit_dx = blade.left - r.left;
        self.hit_dy = blade.top - r.top;
        self.blade_w = (blade.right - blade.left) as f32;
        self.blade_h = (blade.bottom - blade.top) as f32;
        self.apply_window_rect(r);
        self.set_click_through(false);
    }

    pub fn reposition(&mut self) {
        self.snap_valid = false;
        if self.open || self.closing {
            self.position_open();
        } else {
            self.position_closed();
        }
    }

    pub fn free_backbuffer(&mut self) {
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
        }
        self.bb_dc = std::ptr::null_mut();
        self.bb_bmp = std::ptr::null_mut();
        self.bb_old = std::ptr::null_mut();
    }

    pub fn ensure_backbuffer(&mut self) {
        if self.bb_w <= 0 || self.bb_h <= 0 {
            let r = self.win_rect;
            self.bb_w = (r.right - r.left).max(1);
            self.bb_h = (r.bottom - r.top).max(1);
        }
        if !self.bb_dc.is_null() {
            return;
        }
        unsafe {
            let dc = GetDC(self.hwnd);
            let mem = CreateCompatibleDC(dc);
            let bmp = CreateCompatibleBitmap(dc, self.bb_w, self.bb_h);
            ReleaseDC(self.hwnd, dc);
            if mem.is_null() || bmp.is_null() {
                if !mem.is_null() {
                    DeleteDC(mem);
                }
                if !bmp.is_null() {
                    DeleteObject(bmp);
                }
                return;
            }
            self.bb_old = SelectObject(mem, bmp);
            self.bb_bmp = bmp;
            self.bb_dc = mem;
        }
    }

    fn free_snap(&mut self) {
        unsafe {
            if !self.snap_dc.is_null() {
                if !self.snap_old.is_null() {
                    SelectObject(self.snap_dc, self.snap_old);
                }
                if !self.snap_bmp.is_null() {
                    DeleteObject(self.snap_bmp);
                }
                DeleteDC(self.snap_dc);
            }
        }
        self.snap_dc = std::ptr::null_mut();
        self.snap_bmp = std::ptr::null_mut();
        self.snap_old = std::ptr::null_mut();
        self.snap_w = 0;
        self.snap_h = 0;
        self.snap_valid = false;
        self.puff_bg_valid = false;
    }

    /// Makes sure the snapshot bitmap can hold the blade area of the
    /// backbuffer. Returns false when the sizes do not fit (no snapshot).
    fn ensure_snap(&mut self) -> bool {
        let w = self.blade_w.round() as i32;
        let h = self.blade_h.round() as i32;
        if self.bb_dc.is_null() || w <= 0 || h <= 0 || w > self.bb_w || h > self.bb_h {
            return false;
        }
        if !self.snap_dc.is_null() && self.snap_w == w && self.snap_h == h {
            return true;
        }
        self.free_snap();
        unsafe {
            let dc = CreateCompatibleDC(self.bb_dc);
            let bmp = CreateCompatibleBitmap(self.bb_dc, w, h);
            if dc.is_null() || bmp.is_null() {
                if !dc.is_null() {
                    DeleteDC(dc);
                }
                if !bmp.is_null() {
                    DeleteObject(bmp);
                }
                return false;
            }
            self.snap_old = SelectObject(dc, bmp);
            self.snap_bmp = bmp;
            self.snap_dc = dc;
            self.snap_w = w;
            self.snap_h = h;
        }
        true
    }

    pub fn render_now(&mut self) {
        // Inside on_anim, collapse all redraw requests of one tick into one frame.
        if self.in_anim {
            self.render_pending = true;
            return;
        }
        // Any full frame invalidates the clean shelf snapshot behind a cloud.
        self.puff_bg_valid = false;
        if self.open
            && self.edge_trans.is_none()
            && (self.closing || !self.open_s.at_target() || self.content_alpha < 0.999)
        {
            // Open / close in flight: compose the frame from the content
            // snapshot instead of redrawing every card on each spring step.
            // State changed, so the snapshot is refreshed from a full draw.
            self.render_transition(true);
            return;
        }
        if !self.open {
            // Closed: the smooth edge bar lives in its own layered window.
            // Show the bar first, then hide the main window, so closing never
            // leaves a blank frame.
            self.hot.clear();
            self.menu_open = false;
            self.update_closed_view();
            self.apply_region();
            self.last_draw = anim::now();
            // The shelf window is hidden while closed: release its bitmaps so
            // the app does not hold several megabytes of unused pixels.
            self.free_snap();
            self.free_backbuffer();
            return;
        }
        self.ensure_backbuffer();
        if self.bb_dc.is_null() {
            return;
        }
        ui::draw_frame(self);
        self.snap_valid = false;
        self.apply_region();
        self.last_draw = anim::now();
        unsafe {
            InvalidateRect(self.hwnd, std::ptr::null(), 0);
        }
        // Opening from the closed bar: paint the shelf first, then remove the
        // layered bar, so the hand-off never flashes the desktop.
        if self.closed_bar.is_shown() {
            unsafe {
                UpdateWindow(self.hwnd);
            }
            self.closed_bar.hide();
        }
    }

    /// A transition frame from the animation timer: reuses the snapshot.
    fn request_transition(&mut self) {
        if self.in_anim {
            self.transition_pending = true;
        } else {
            self.render_transition(false);
        }
    }

    /// One frame of the open / close transition. The shelf behind the veil
    /// does not change between spring steps, so its blade area is drawn once
    /// into the snapshot bitmap and reused: every later frame only copies it
    /// and redraws the thin fade veil. This keeps the spring at display rate
    /// instead of redrawing every card, text line and thumbnail per step.
    /// `refresh` forces a fresh content draw (the content changed).
    fn render_transition(&mut self, refresh: bool) {
        self.puff_bg_valid = false;
        self.ensure_backbuffer();
        if self.bb_dc.is_null() {
            return;
        }
        // A live drop overlay, flyout or internal drag changes every frame, so
        // those frames redraw the content as usual.
        let live = self.ext_drag
            || self.drag_opened
            || self.drop_accept_at > 0.0
            || self.drag_hold_until > 0.0
            || self.preview_id.is_some()
            || self.drag.is_some();
        if !refresh && self.snap_valid && !live && self.ensure_snap() {
            unsafe {
                PatBlt(self.bb_dc, 0, 0, self.bb_w, self.bb_h, BLACKNESS);
                BitBlt(
                    self.bb_dc,
                    self.hit_dx,
                    self.hit_dy,
                    self.snap_w,
                    self.snap_h,
                    self.snap_dc,
                    0,
                    0,
                    SRCCOPY,
                );
            }
            ui::draw_transition_veil(self);
        } else {
            ui::draw_frame_content(self);
            self.snap_valid = false;
            if !live && self.ensure_snap() {
                unsafe {
                    BitBlt(
                        self.snap_dc,
                        0,
                        0,
                        self.snap_w,
                        self.snap_h,
                        self.bb_dc,
                        self.hit_dx,
                        self.hit_dy,
                        SRCCOPY,
                    );
                }
                self.snap_valid = true;
            }
            ui::draw_transition_veil(self);
        }
        self.apply_region();
        self.last_draw = anim::now();
        unsafe {
            InvalidateRect(self.hwnd, std::ptr::null(), 0);
        }
        // Opening from the closed bar: paint the shelf first, then remove the
        // layered bar, so the hand-off never flashes the desktop.
        if self.closed_bar.is_shown() {
            unsafe {
                UpdateWindow(self.hwnd);
            }
            self.closed_bar.hide();
        }
    }

    /// Paints only `r` (backbuffer pixels) and lets Windows repaint that
    /// strip. Used for hover feedback so moving over buttons never redraws
    /// the whole shelf.
    fn render_partial(&mut self, r: RECT) {
        self.puff_bg_valid = false;
        self.ensure_backbuffer();
        if self.bb_dc.is_null() {
            return;
        }
        ui::draw_frame_partial(self, r);
        self.snap_valid = false;
        unsafe {
            InvalidateRect(self.hwnd, &r, 0);
        }
    }

    /// True when the shelf itself is at rest except for its list gliding to
    /// the scroll target, so a scroll frame can repaint only the list strip.
    fn can_scroll_partial(&self) -> bool {
        if !self.open
            || self.closing
            || self.settings_open
            || self.edge_trans.is_some()
            || self.lang_open
            || !self.intro_done
        {
            return false;
        }
        if !self.open_s.at_target()
            || !self.pinned_s.at_target()
            || !self.seg_thumb.at_target()
            || !self.drag_glow_s.at_target()
            || !self.drag_cue_s.at_target()
        {
            return false;
        }
        if self.content_alpha < 0.999
            || self.preview_id.is_some()
            || self.preview_closing
            || (self.preview_scroll - self.preview_scroll_vis).abs() > 0.01
            || (self.settings_scroll - self.settings_scroll_vis).abs() > 0.01
            || (self.lang_scroll - self.lang_scroll_vis).abs() > 0.01
        {
            return false;
        }
        if (self.drag.is_some() && !self.dragging_card())
            || self.drag_slider.is_some()
            || self.ext_drag
            || self.drop_accept_at > 0.0
            || self.drag_opened
            || self.drag_over
            || self.clear_confirm
            || self.menu_open
            || self.puff.is_some()
            || self.rebound.is_some()
        {
            return false;
        }
        let now = anim::now();
        if self.copied_at > 0.0 && now - self.copied_at < COPY_ANIM_SECS {
            return false;
        }
        if self.enter_id.is_some() && now - self.enter_at < 0.4 {
            return false;
        }
        if !self.toasts.is_empty() && self.toasts.iter().any(|t| now - t.at < 3.4) {
            return false;
        }
        true
    }

    /// Repaints only the list strip of the shelf (header, footer and gutter
    /// stay as they are in the backbuffer) and invalidates just that strip.
    fn render_scroll_partial(&mut self) {
        let top = self.hit_dy + self.list_top;
        let bottom = self.hit_dy + self.list_bottom;
        let left = self.hit_dx;
        let right = self.hit_dx + self.blade_w.round() as i32;
        let r = RECT {
            left: left.max(0),
            top: top.max(0),
            right: right.min(self.bb_w),
            bottom: bottom.min(self.bb_h),
        };
        if bottom <= top || right <= left || r.right <= r.left || r.bottom <= r.top {
            self.render_now();
            return;
        }
        self.render_partial(r);
    }

    /// True when only the preview flyout is changing (scrolling its body)
    /// and the shelf behind it is completely at rest.
    fn can_preview_partial(&self) -> bool {
        if !self.open || self.closing || self.settings_open || self.edge_trans.is_some() || self.lang_open {
            return false;
        }
        if self.preview_id.is_none() || self.preview_closing {
            return false;
        }
        let now = anim::now();
        if !self.open_s.at_target() || !self.pinned_s.at_target() || !self.seg_thumb.at_target() {
            return false;
        }
        if !self.settings.reduce_motion && now < self.preview_in_at + 0.52 {
            return false;
        }
        if self.preview_swap_at > 0.0 && now < self.preview_swap_at + 0.22 {
            return false;
        }
        if (self.scroll - self.scroll_vis).abs() > 0.01
            || (self.settings_scroll - self.settings_scroll_vis).abs() > 0.01
            || (self.lang_scroll - self.lang_scroll_vis).abs() > 0.01
        {
            return false;
        }
        if self.drag.is_some()
            || self.drag_slider.is_some()
            || self.ext_drag
            || self.drop_accept_at > 0.0
            || self.drag_over
            || self.clear_confirm
            || self.menu_open
        {
            return false;
        }
        if self.copied_at > 0.0 && now - self.copied_at < COPY_ANIM_SECS && !self.preview_copy_anim() {
            return false;
        }
        if !self.toasts.is_empty() && self.toasts.iter().any(|t| now - t.at < 2.6) {
            return false;
        }
        true
    }

    /// True while a file card inside the open extended view plays its copy
    /// animation. Only that card changes, so frames can repaint just the flyout.
    fn preview_copy_anim(&self) -> bool {
        let Some(id) = self.preview_id.as_deref() else { return false };
        if self.preview_closing || self.copied_at <= 0.0 || self.copied_sub.is_none() {
            return false;
        }
        if self.copied_id.as_deref() != Some(id) {
            return false;
        }
        let e = anim::now() - self.copied_at;
        e >= 0.0 && e < COPY_ANIM_SECS
    }

    /// Repaints only the area outside the blade (the preview gutter) and
    /// invalidates it. The shelf is static while the preview opens, closes
    /// or swaps, so its cards are not redrawn at all.
    fn render_preview_gutter(&mut self) {
        if !self.open || self.preview_id.is_none() {
            self.render_now();
            return;
        }
        self.puff_bg_valid = false;
        self.ensure_backbuffer();
        if self.bb_dc.is_null() {
            return;
        }
        let bw = self.blade_w.round() as i32;
        let bh = self.blade_h.round() as i32;
        // The whole gutter beside (or under) the blade. The panel can change
        // size or slide while it opens, closes or swaps to another item, so
        // clipping to the old panel rect could leave stale or missing pixels.
        let clip = if self.is_top() {
            RECT {
                left: self.hit_dx,
                top: self.hit_dy + bh,
                right: self.hit_dx + bw,
                bottom: self.bb_h,
            }
        } else if self.is_right() {
            RECT {
                left: 0,
                top: self.hit_dy,
                right: self.hit_dx,
                bottom: self.hit_dy + bh,
            }
        } else {
            RECT {
                left: self.hit_dx + bw,
                top: self.hit_dy,
                right: self.bb_w,
                bottom: self.hit_dy + bh,
            }
        };
        let clip = RECT {
            left: clip.left.max(0),
            top: clip.top.max(0),
            right: clip.right.min(self.bb_w),
            bottom: clip.bottom.min(self.bb_h),
        };
        if clip.right <= clip.left || clip.bottom <= clip.top {
            self.render_now();
            return;
        }
        ui::draw_preview_only_fast(self, clip);
        self.snap_valid = false;
        self.apply_region();
        self.last_draw = anim::now();
        unsafe {
            InvalidateRect(self.hwnd, &clip, 0);
        }
    }

    /// Repaints only the preview flyout rect of the backbuffer and invalidates
    /// that rect. Scrolling a long file stack redraws one panel instead of the
    /// shelf and the panel.
    fn render_preview_partial(&mut self) {
        if !self.can_preview_partial() {
            self.render_now();
            return;
        }
        self.puff_bg_valid = false;
        self.ensure_backbuffer();
        if self.bb_dc.is_null() {
            return;
        }
        let r = self.preview_screen_rect;
        let mut clip = RECT {
            left: r.left - self.win_rect.left - 3,
            top: r.top - self.win_rect.top - 3,
            right: r.right - self.win_rect.left + 3,
            bottom: r.bottom - self.win_rect.top + 3,
        };
        clip.left = clip.left.max(0);
        clip.top = clip.top.max(0);
        clip.right = clip.right.min(self.bb_w);
        clip.bottom = clip.bottom.min(self.bb_h);
        if clip.right <= clip.left || clip.bottom <= clip.top {
            self.render_now();
            return;
        }
        ui::draw_preview_only_fast(self, clip);
        self.snap_valid = false;
        self.apply_region();
        self.last_draw = anim::now();
        unsafe {
            InvalidateRect(self.hwnd, &clip, 0);
        }
    }

    /// True when the client rect `r` lies fully outside the shelf blade.
    fn is_outside_blade(&self, r: RECT) -> bool {
        let bl = self.hit_dx;
        let bt = self.hit_dy;
        let br = bl + self.blade_w.round() as i32;
        let bb = bt + self.blade_h.round() as i32;
        r.right <= bl || r.left >= br || r.bottom <= bt || r.top >= bb
    }

    /// Repaints only the preview flyout inside the client rect `clip`.
    /// Hover changes inside the flyout never redraw the shelf behind it.
    fn render_preview_area(&mut self, clip: RECT) {
        if !self.open || self.preview_id.is_none() || self.preview_closing {
            self.render_now();
            return;
        }
        self.puff_bg_valid = false;
        self.ensure_backbuffer();
        if self.bb_dc.is_null() {
            return;
        }
        let c = RECT {
            left: clip.left.max(0),
            top: clip.top.max(0),
            right: clip.right.min(self.bb_w),
            bottom: clip.bottom.min(self.bb_h),
        };
        if c.right <= c.left || c.bottom <= c.top {
            self.render_now();
            return;
        }
        ui::draw_preview_only(self, c);
        self.snap_valid = false;
        self.apply_region();
        self.last_draw = anim::now();
        unsafe {
            InvalidateRect(self.hwnd, &c, 0);
        }
    }

    pub fn flare_visible(&self) -> bool {
        if !self.settings.show_copy_indicator || self.open || self.closing {
            return false;
        }
        if self.flare_on {
            return true;
        }
        let now = anim::now();
        self.flare_at > 0.0 && now < self.flare_at + 0.62 && self.flare_s.x > 0.004
    }

    fn apply_region(&mut self) {
        if self.open || self.closing {
            // Hash the final integer region geometry instead of the raw spring
            // value, so the window region is only rebuilt when it really
            // changes: sub-pixel spring steps on the same pixel width keep
            // the current region and skip a slow SetWindowRgn call.
            let mut sig: u64 = 0xcbf2_9ce4_8422_2325;
            let mut mix = |v: i64| {
                sig ^= v as u64;
                sig = sig.wrapping_mul(0x0000_0100_0000_01b3);
            };
            let empty = self.closing && self.open_s.x <= 0.002;
            let (x, y, w, h, tl, tr, br, bl) = self.open_region_geom();
            mix(if self.closing { 1 } else { 0 });
            mix(if empty { 1 } else { 0 });
            mix(x as i64);
            mix(y as i64);
            mix(w as i64);
            mix(h as i64);
            mix(tl as i64);
            mix(tr as i64);
            mix(br as i64);
            mix(bl as i64);
            for (rect, rtl, rtr, rbr, rbl) in &self.extra_regions {
                mix(rect.left as i64);
                mix(rect.top as i64);
                mix(rect.right as i64);
                mix(rect.bottom as i64);
                mix(*rtl as i64);
                mix(*rtr as i64);
                mix(*rbr as i64);
                mix(*rbl as i64);
                mix(7);
            }
            if sig == self.region_sig && self.region_sig != 0 {
                return;
            }
            self.region_sig = sig;
            let rgn = self.open_region();
            unsafe {
                if !rgn.is_null() {
                    // No forced redraw: render_now invalidates right after.
                    SetWindowRgn(self.hwnd, rgn, 0);
                }
            }
        } else {
            // Closed: the main window is invisible. The smooth edge bar is a
            // separate layered window (see `update_closed_view`).
            if self.region_sig != u64::MAX {
                self.region_sig = u64::MAX;
                let rgn = unsafe { CreateRectRgn(0, 0, 0, 0) };
                unsafe {
                    if !rgn.is_null() {
                        SetWindowRgn(self.hwnd, rgn, 0);
                    }
                }
            }
        }
    }

    /// Integer geometry of the blade region for the current open progress:
    /// `(x, y, w, h, tl, tr, br, bl)` in window pixels. The corner radius is
    /// clamped the same way `corner_region_hrgn` clamps it.
    fn open_region_geom(&self) -> (i32, i32, i32, i32, i32, i32, i32, i32) {
        let p = if self.settings.reduce_motion { 1.0 } else { self.open_s.x.clamp(0.0, 1.0) };
        let tx = self.hit_dx as f64;
        let ty = self.hit_dy as f64;
        let tw = self.blade_w as f64;
        let th = self.blade_h as f64;
        let bar = self.compute_bar_rect();
        let bx = (bar.left - self.win_rect.left) as f64;
        let by = (bar.top - self.win_rect.top) as f64;
        let bw = (bar.right - bar.left) as f64;
        let bh = (bar.bottom - bar.top) as f64;
        let x0 = anim::lerp(bx, tx, p);
        let y0 = anim::lerp(by, ty, p);
        let x1 = anim::lerp(bx + bw, tx + tw, p);
        let y1 = anim::lerp(by + bh, ty + th, p);
        let w = (x1 - x0).max(1.0).round() as i32;
        let h = (y1 - y0).max(1.0).round() as i32;
        let lim = (w.min(h) / 2).max(0);
        let rad = ((self.px(ui::PANEL_RADIUS) as f64 * p).round() as i32).clamp(0, lim);
        let (tl, tr, br, bl) = if self.is_right() {
            (rad, 0, 0, rad)
        } else if self.is_top() {
            (0, 0, rad, rad)
        } else {
            (0, rad, rad, 0)
        };
        (x0.round() as i32, y0.round() as i32, w, h, tl, tr, br, bl)
    }

    fn open_region(&self) -> HRGN {
        if self.closing && self.open_s.x <= 0.002 {
            return unsafe { CreateRectRgn(0, 0, 0, 0) };
        }
        let (x, y, w, h, tl, tr, br, bl) = self.open_region_geom();
        let rgn = unsafe { corner_region_hrgn(x, y, w, h, tl, tr, br, bl) };
        for (rect, rtl, rtr, rbr, rbl) in &self.extra_regions {
            let ew = (rect.right - rect.left).max(1);
            let eh = (rect.bottom - rect.top).max(1);
            if ew <= 1 || eh <= 1 {
                continue;
            }
            let er = unsafe {
                corner_region_hrgn(
                    rect.left,
                    rect.top,
                    ew,
                    eh,
                    *rtl,
                    *rtr,
                    *rbr,
                    *rbl,
                )
            };
            unsafe {
                if !er.is_null() {
                    if !rgn.is_null() {
                        CombineRgn(rgn, rgn, er, RGN_OR);
                    }
                    DeleteObject(er);
                }
            }
        }
        rgn
    }

    /// Eased progress of the launch intro swell (1 = fully swollen, 0 = rest).
    pub fn intro_l(&self, now: f64) -> f64 {
        if self.intro_done {
            return 0.0;
        }
        let e = now - self.intro_at;
        if e < 0.286 {
            anim::ease_out(e / 0.286)
        } else if e < 0.494 {
            1.0
        } else {
            1.0 - anim::ease_out(anim::progress(e, 0.494, 0.81))
        }
    }

    /// Builds the smooth closed view shape for the layered bar window.
    /// Returns None while the edge bar is hidden during an edge relocation.
    fn closed_shape(&self, now: f64) -> Option<ui::ClosedShape> {
        let mut visible = true;
        let mut bar_scale = 1.0f64;
        if let Some(tr) = &self.edge_trans {
            match tr.stage {
                EdgeStage::Retract | EdgeStage::FadeOut | EdgeStage::Hold | EdgeStage::Expand => {
                    visible = false;
                }
                EdgeStage::FadeIn => {
                    let e = anim::progress(now, tr.since, 0.12);
                    bar_scale = 0.2 + 0.8 * e;
                }
            }
        }
        if !visible || bar_scale <= 0.001 {
            return None;
        }
        let mut add = 0.0f64;
        let mut long = 1.0f64;
        if !self.intro_done {
            let l = self.intro_l(now);
            add = 6.0 * l;
            long = 1.0 + 0.14 * l;
        }
        if self.ext_drag && self.intro_done {
            let cp = self.drag_cue_s.x.clamp(0.0, 1.02);
            add = add.max(3.0 + 7.0 * cp);
            long = long.max(1.04 + 0.10 * cp);
        }
        let s = self.scale;
        let bar = self.compute_bar_rect();
        let horizontal = self.is_top();
        let right = self.is_right();
        let thick = (bar.right - bar.left).min(bar.bottom - bar.top) as f64;
        let len = if horizontal {
            (bar.right - bar.left) as f64
        } else {
            (bar.bottom - bar.top) as f64
        };
        let t_px = ((thick + add * s) * bar_scale).max(1.0) as f32;
        let l_px = (len * long * bar_scale).max(2.0) as f32;
        let taper = (24.0 * s * bar_scale).min(l_px as f64 / 2.0).max(1.0) as f32;
        let alpha = bar_scale.min(1.0) as f32;
        // The layered window is the closed bar box. Make sure it also covers
        // the full copy tab even on a very short bar.
        let mut wr = self.closed_window_rect();
        let need = ((copy_tab_half(self.settings.hot_zone_width.max(1) as f64) + 4.0) * s) as i32;
        if horizontal {
            let cx = (bar.left + bar.right) / 2;
            wr.left = wr.left.min(cx - need);
            wr.right = wr.right.max(cx + need);
        } else {
            let cy = (bar.top + bar.bottom) / 2;
            wr.top = wr.top.min(cy - need);
            wr.bottom = wr.bottom.max(cy + need);
        }
        let (edge_x, edge_y, c_along) = if horizontal {
            (
                0.0f32,
                (bar.top - wr.top) as f32,
                ((bar.left + bar.right) as f32 / 2.0) - wr.left as f32,
            )
        } else if right {
            (
                (bar.right - wr.left) as f32,
                0.0f32,
                ((bar.top + bar.bottom) as f32 / 2.0) - wr.top as f32,
            )
        } else {
            (
                (bar.left - wr.left) as f32,
                0.0f32,
                ((bar.top + bar.bottom) as f32 / 2.0) - wr.top as f32,
            )
        };
        let flare_shown = self.flare_visible();
        let flare = if flare_shown && self.flare_s.x > 0.002 {
            Some(ui::ClosedFlare {
                bar_w: self.settings.hot_zone_width.max(1) as f64,
                p: self.flare_s.x,
                scale: s as f32,
            })
        } else {
            None
        };
        let mut icon = None;
        if flare_shown {
            let ip = self.flare_icon_s.x.clamp(0.0, 1.06);
            let a = ip.min(1.0) as f32;
            if a > 0.01 {
                icon = Some(ui::ClosedIcon {
                    name: if self.settings.copy_indicator_style == "check" {
                        "check"
                    } else {
                        "copy"
                    },
                    away: 25.0 * s as f32,
                    along: 0.0,
                    size: 24.0 * s as f32 * (0.55 + 0.45 * ip as f32),
                    alpha: a,
                });
            }
        }
        Some(ui::ClosedShape {
            wr,
            horizontal,
            flip: right,
            edge_x,
            edge_y,
            c_along,
            t_px,
            l_px,
            taper,
            alpha,
            flare,
            icon,
        })
    }

    /// Draws the closed view into the layered bar window (smooth per-pixel
    /// alpha) and shows or hides it.
    fn update_closed_view(&mut self) {
        let now = anim::now();
        let Some(cv) = self.closed_shape(now) else {
            self.closed_bar.hide();
            return;
        };
        let wr = cv.wr;
        let w = (wr.right - wr.left).max(1);
        let h = (wr.bottom - wr.top).max(1);
        if !self.closed_bar.ensure(w, h) {
            return;
        }
        let bits = self.closed_bar.bits();
        if let Some((g, bmp)) = gfx::Gfx::new_layer(bits, w, h) {
            g.clear(0);
            ui::draw_closed_layer(&g, &cv);
            drop(g);
            gfx::free_bitmap(bmp);
        }
        self.closed_bar.present(wr);
    }

    /// Releases the mouse capture if this window holds it.
    fn release_capture(&self) {
        unsafe {
            if GetCapture() == self.hwnd {
                ReleaseCapture();
            }
        }
    }

    pub fn paint(&self, hdc: HDC, rc: &RECT) {
        if self.bb_dc.is_null() {
            return;
        }
        // Copy only the rectangle Windows asked for: hover and preview frames
        // invalidate a small clip, so the rest of the window must not be
        // blitted again on every paint.
        let x = rc.left.max(0);
        let y = rc.top.max(0);
        let w = rc.right.min(self.bb_w) - x;
        let h = rc.bottom.min(self.bb_h) - y;
        if w <= 0 || h <= 0 {
            return;
        }
        unsafe {
            BitBlt(hdc, x, y, w, h, self.bb_dc, x, y, SRCCOPY);
        }
    }

    // ------------------------------------------------------------------
    // Open / close
    // ------------------------------------------------------------------

    pub fn open_panel(&mut self, hmon: HMONITOR, by_hover: bool) {
        if self.open || self.quitting || self.edge_trans.is_some() {
            return;
        }
        if !hmon.is_null() {
            self.set_monitor(hmon);
        }
        let fg = unsafe { GetForegroundWindow() };
        if fg != self.hwnd && !fg.is_null() {
            self.prev_fg = fg;
        }
        let now = anim::now();
        self.snap_valid = false;
        self.open = true;
        self.closing = false;
        self.open_at = now;
        self.hover_opened = by_hover;
        self.settings_open = false;
        self.settings_scroll = 0.0;
        self.settings_scroll_vis = 0.0;
        self.query.clear();
        self.caret = 0;
        self.scroll = 0.0;
        self.scroll_vis = 0.0;
        self.lang_scroll_vis = 0.0;
        self.hover_id = None;
        self.hover_act = None;
        self.pressed = None;
        self.leave_start = 0;
        self.hover_start = 0;
        self.clear_confirm = false;
        self.lang_open = false;
        self.lang_scroll = 0.0;
        self.preview_id = None;
        self.preview_closing = false;
        self.preview_in_at = 0.0;
        self.preview_out_at = 0.0;
        self.preview_swap_at = 0.0;
        self.extra_regions.clear();
        self.drop_target_id = None;
        self.drop_accept_at = 0.0;
        self.drag_hold_until = 0.0;
        self.drag_lost_at = None;
        self.drag_opened = false;
        // An open shelf hides the copy tab; do not run a stale tab when it closes.
        self.flare_on = false;
        self.flare_at = 0.0;
        if self.settings.reduce_motion {
            self.open_s.snap(1.0);
            self.content_alpha = 1.0;
        } else {
            self.open_s = Spring::bounce(0.0, 0.38, 0.86);
            self.open_s.set_target(1.0);
            self.open_s.v = 1.1;
            self.content_alpha = 0.0;
        }
        self.position_open();
        sound::play(sound::Snd::EdgeExpand);
        if self.settings.reduce_motion {
            self.render_now();
        } else {
            // Let the animation timer draw the first frame: no duplicate full
            // paint before the spring has made any progress.
            self.kick_anim();
        }
    }

    pub fn close_panel(&mut self) {
        if !self.open || self.closing {
            return;
        }
        self.snap_valid = false;
        if self.search_active {
            self.end_search();
        }
        let now = anim::now();
        self.closing = true;
        self.close_at = now;
        self.drag_slider = None;
        self.pressed = None;
        self.clear_confirm = false;
        self.lang_open = false;
        self.lang_scroll = 0.0;
        self.preview_id = None;
        self.preview_closing = false;
        self.extra_regions.clear();
        self.drag = None;
        self.drag_invalid_id = None;
        self.puff = None;
        self.hide_ghost();
        self.release_capture();
        self.drop_target_id = None;
        self.drag_over = false;
        if self.settings.reduce_motion {
            self.open_s.snap(0.0);
            self.content_alpha = 0.0;
            self.finish_close();
            return;
        }
        self.open_s = Spring::response(self.open_s.x.clamp(0.0, 1.0), 0.24);
        self.open_s.set_target(0.0);
        self.position_open();
        sound::play(sound::Snd::Retract);
        self.kick_anim();
    }

    fn finish_close(&mut self) {
        self.snap_valid = false;
        self.open = false;
        self.closing = false;
        self.open_s.snap(0.0);
        self.content_alpha = 0.0;
        self.settings_open = false;
        self.scroll = 0.0;
        self.scroll_vis = 0.0;
        self.settings_scroll = 0.0;
        self.settings_scroll_vis = 0.0;
        self.lang_scroll_vis = 0.0;
        self.query.clear();
        self.caret = 0;
        self.hover_id = None;
        self.hover_act = None;
        self.leave_start = 0;
        self.drag_slider = None;
        self.pressed = None;
        self.preview_id = None;
        self.preview_closing = false;
        self.extra_regions.clear();
        self.drag_opened = false;
        self.drop_accept_at = 0.0;
        self.drag_hold_until = 0.0;
        self.drag_lost_at = None;
        self.drag_over = false;
        self.drop_target_id = None;
        self.drag_invalid_id = None;
        self.puff = None;
        self.hide_ghost();
        self.position_closed();
        self.render_now();
    }

    /// Starts the edge relocation choreography (retract → fade → move → beacon → expand).
    pub fn start_edge_transition(&mut self, to: &str) {
        if self.settings.stick_position == to || self.edge_trans.is_some() {
            return;
        }
        self.snap_valid = false;
        if self.settings.reduce_motion {
            self.settings.stick_position = to.to_string();
            self.settings.sanitize();
            self.settings.save(&self.store.dir);
            sound::play(sound::Snd::Tap);
            self.hover_opened = false;
            self.leave_start = 0;
            self.reposition();
            self.render_now();
            return;
        }
        self.preview_id = None;
        self.preview_closing = false;
        self.extra_regions.clear();
        let now = anim::now();
        self.open_s = Spring::response(self.open_s.x.clamp(0.0, 1.0), 0.24);
        self.open_s.set_target(0.0);
        self.close_at = now;
        self.edge_trans = Some(EdgeTrans {
            stage: EdgeStage::Retract,
            since: now,
            to: to.to_string(),
        });
        sound::play(sound::Snd::Retract);
        self.kick_anim();
    }

    pub fn toggle_panel(&mut self, hmon: HMONITOR, by_hover: bool) {
        if self.open {
            self.close_panel();
        } else {
            self.open_panel(hmon, by_hover);
        }
    }

    fn open_settings(&mut self, hmon: HMONITOR) {
        if !self.open {
            self.open_panel(hmon, false);
        }
        self.settings_open = true;
        self.settings_scroll = 0.0;
        self.settings_scroll_vis = 0.0;
        self.query.clear();
        self.caret = 0;
        self.clear_confirm = false;
        self.lang_open = false;
        self.lang_scroll = 0.0;
        self.lang_scroll_vis = 0.0;
        self.render_now();
    }

    // ------------------------------------------------------------------
    // Search input
    // ------------------------------------------------------------------

    pub fn begin_search(&mut self) {
        if !self.open || self.search_active {
            return;
        }
        let fg = unsafe { GetForegroundWindow() };
        if fg != self.hwnd && !fg.is_null() {
            self.prev_fg = fg;
        }
        self.search_active = true;
        self.caret_on = true;
        self.caret = self.query.chars().count();
        unsafe {
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, style & !(WS_EX_NOACTIVATE as isize));
            SetForegroundWindow(self.hwnd);
            SetFocus(self.hwnd);
            SetTimer(self.hwnd, TIMER_CARET, 530, None);
        }
        self.render_now();
    }

    pub fn end_search(&mut self) {
        if !self.search_active {
            return;
        }
        self.search_active = false;
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(self.hwnd, TIMER_CARET);
            let style = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE);
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, style | (WS_EX_NOACTIVATE as isize));
        }
    }

    fn on_char(&mut self, ch: u32) {
        if !self.search_active {
            return;
        }
        if ch == 8 {
            let n = self.query.chars().count();
            if self.caret > 0 && self.caret <= n {
                let idx = self
                    .query
                    .char_indices()
                    .nth(self.caret - 1)
                    .map(|(b, _)| b)
                    .unwrap_or(self.query.len());
                self.query.remove(idx);
                self.caret -= 1;
                self.scroll = 0.0;
                self.blink_caret();
                self.kick_anim();
                self.render_now();
            }
        } else if ch == 13 {
            let first = self.visible_items().first().map(|it| it.id.clone());
            if let Some(id) = first {
                self.paste_item(&id, false);
            }
        } else if ch == 27 {
            if self.query.is_empty() {
                self.end_search();
            } else {
                self.query.clear();
                self.caret = 0;
                self.scroll = 0.0;
                self.kick_anim();
                self.render_now();
            }
        } else if ch >= 32 && ch != 127 {
            if let Some(c) = char::from_u32(ch) {
                let idx = self
                    .query
                    .char_indices()
                    .nth(self.caret)
                    .map(|(b, _)| b)
                    .unwrap_or(self.query.len());
                self.query.insert(idx, c);
                self.caret += 1;
                self.scroll = 0.0;
                self.blink_caret();
                self.kick_anim();
                self.render_now();
            }
        }
    }

    fn on_keydown(&mut self, vk: u32) {
        if self.search_active {
            let n = self.query.chars().count();
            match vk {
                0x25 => {
                    if self.caret > 0 {
                        self.caret -= 1;
                        self.blink_caret();
                        self.render_now();
                    }
                    return;
                }
                0x27 => {
                    if self.caret < n {
                        self.caret += 1;
                        self.blink_caret();
                        self.render_now();
                    }
                    return;
                }
                0x24 => {
                    if self.caret != 0 {
                        self.caret = 0;
                        self.blink_caret();
                        self.render_now();
                    }
                    return;
                }
                0x23 => {
                    if self.caret != n {
                        self.caret = n;
                        self.blink_caret();
                        self.render_now();
                    }
                    return;
                }
                0x2E => {
                    if self.caret < n {
                        let idx = self
                            .query
                            .char_indices()
                            .nth(self.caret)
                            .map(|(b, _)| b)
                            .unwrap_or(self.query.len());
                        self.query.remove(idx);
                        self.scroll = 0.0;
                        self.blink_caret();
                        self.kick_anim();
                        self.render_now();
                    }
                    return;
                }
                _ => {}
            }
        }
        match vk {
            0x1B => {
                if self.drag.is_some() {
                    self.drag = None;
                    self.drop_target_id = None;
                    self.drag_invalid_id = None;
                    self.hide_ghost();
                    self.release_capture();
                    self.render_now();
                } else if self.preview_id.is_some() {
                    self.close_preview();
                    self.leave_start = 0;
                } else if self.lang_open {
                    self.lang_open = false;
                    sound::play(sound::Snd::Tap);
                    self.render_now();
                } else if self.settings_open {
                    self.settings_open = false;
                    self.lang_open = false;
                    sound::play(sound::Snd::Tap);
                    self.render_now();
                } else if !self.query.is_empty() {
                    self.query.clear();
                    self.caret = 0;
                    self.scroll = 0.0;
                    self.kick_anim();
                    self.render_now();
                } else {
                    self.close_panel();
                }
            }
            0x24 => {
                if self.settings_open {
                    self.settings_scroll = 0.0;
                } else {
                    self.scroll = 0.0;
                }
                self.kick_anim();
                self.render_now();
            }
            0x23 => {
                if self.settings_open {
                    self.settings_scroll = 100000.0;
                } else {
                    self.scroll = self.max_scroll as f64;
                }
                self.kick_anim();
                self.render_now();
            }
            _ => {}
        }
    }

    // ------------------------------------------------------------------
    // Tick, hover and fullscreen
    // ------------------------------------------------------------------

    pub fn tick(&mut self) {
        if !self.tray_added && self.taskbar_msg != 0 {
            self.tray_add();
        }
        self.poll_external_drag();
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut pt);
        }
        let now = now_ms();
        let thumbs_ready = self.poll_thumbs() || self.thumbs_changed;
        if thumbs_ready {
            self.thumbs_changed = false;
            if self.open {
                self.render_now();
            }
        }
        if self.open && self.copied_until != 0 && now >= self.copied_until {
            self.copied_until = 0;
            self.copied_id = None;
            self.copied_sub = None;
            self.copied_at = 0.0;
            self.copied_fmt = None;
            self.render_now();
        }
                if self.closing || self.edge_trans.is_some() {

            return;
        }
        if self.open && self.clear_confirm {
            let inside_panel = pt.x >= self.panel_rect.left
                && pt.x <= self.panel_rect.right
                && pt.y >= self.panel_rect.top
                && pt.y <= self.panel_rect.bottom;
            if !inside_panel {
                self.clear_confirm = false;
                self.render_now();
            }
        }
        if self.open {
            let inside = self.menu_open
                || self.drag_slider.is_some()
                || self.drag.as_ref().map(|d| d.moved).unwrap_or(false)
                || self.ext_drag
                || self.drop_accept_at > 0.0
                || (self.drag_hold_until > 0.0 && anim::now() < self.drag_hold_until + 0.22)
                || (pt.x >= self.panel_rect.left - 8
                    && pt.x <= self.panel_rect.right + 8
                    && pt.y >= self.panel_rect.top - 8
                    && pt.y <= self.panel_rect.bottom + 8);
            if !self.hover_opened {
                if inside && !self.menu_open {
                    self.hover_opened = true;
                }
                self.leave_start = 0;
            } else if inside {
                self.leave_start = 0;
            } else if self.leave_start == 0 {
                self.leave_start = now;
            } else if now.saturating_sub(self.leave_start) > 250 {
                self.close_panel();
            }
            self.hover_start = 0;
            if !self.search_active && self.hover_id.is_some() && !inside {
                self.hover_id = None;
                self.hover_act = None;
            }
            return;
        }
        if !self.settings.hover_activation {
            self.hover_start = 0;
            return;
        }
        if self.settings.suppress_in_fullscreen && fullscreen_foreground(self.hwnd) {
            self.hover_start = 0;
            return;
        }
        let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        let trigger = self.in_trigger_zone(pt, hmon);
        if trigger {
            if self.hover_start == 0 {
                self.hover_start = now;
            }
            let wait = 40 + self.settings.hover_open_delay.max(0) as u64;
            if now.saturating_sub(self.hover_start) >= wait {
                self.open_panel(hmon, true);
            }
        } else {
            self.hover_start = 0;
        }
    }

    /// Watches for a drag from another app (the shell's `SysDragImage` window +
    /// a held mouse button), swells the closed bar as it comes closer, and
    /// opens the shelf straight into its drop zone when the drag reaches it.
    fn poll_external_drag(&mut self) {
        let busy_own = self.drag.is_some()
            || self.drag_slider.is_some()
            || self.closing
            || self.edge_trans.is_some();
        let now = anim::now();
        let held = drag_button_held();
        // While a drag is already alive and the mouse button is still down,
        // keep it alive even when the shell's drag image window blinks away
        // over our own window. That keeps the drop zone steady.
        let signal = !busy_own && (drag_sys_active() || (held && (self.ext_drag || self.drag_opened)));
        if busy_own || signal || !held {
            self.drag_lost_at = None;
        } else if self.ext_drag && self.drag_lost_at.is_none() {
            self.drag_lost_at = Some(now);
        }
        let grace = !busy_own
            && held
            && self
                .drag_lost_at
                .map(|t| now - t < 0.35)
                .unwrap_or(false);
        let active = !busy_own && (signal || grace);
        let was = self.ext_drag;
        if active {
            if !was {
                self.ext_drag_at = now;
                self.ext_drag = true;
            }
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut pt);
            }
            let (pull, catch) = self.edge_drag_metrics(pt);
            let thresholds = [0.25, 0.55, 0.82];
            let mut next = 0;
            for t in thresholds {
                if pull >= t {
                    next += 1;
                }
            }
            let cur = self.drag_step;
            let step = if next == cur {
                cur
            } else {
                let edge = if next > cur {
                    thresholds[(next - 1) as usize]
                } else {
                    thresholds[next as usize]
                };
                if (pull - edge).abs() < 0.04 && (next - cur).abs() == 1 {
                    cur
                } else {
                    next
                }
            };
            if step != self.drag_step {
                self.drag_step = step;
                let target = step as f64 / 3.0;
                if self.settings.reduce_motion {
                    self.drag_cue_s.snap(target);
                } else {
                    self.drag_cue_s.set_target(target);
                }
                self.kick_anim();
                if !self.open && self.settings.reduce_motion {
                    self.render_now();
                }
            }
            if catch {
                if self.drag_catch_since.is_none() {
                    self.drag_catch_since = Some(now);
                }
                if !self.open && self.drag_catch_since.map(|t| now - t >= 0.06).unwrap_or(false) {
                    self.open_for_drag();
                }
            } else {
                self.drag_catch_since = None;
            }
            if self.open {
                let inside = pt.x >= self.panel_rect.left
                    && pt.x < self.panel_rect.right
                    && pt.y >= self.panel_rect.top
                    && pt.y < self.panel_rect.bottom;
                if inside != self.drag_over {
                    self.drag_over = inside;
                    self.kick_anim();
                }
                self.leave_start = 0;
            }
            if !self.open || !self.drag_cue_s.at_target() {
                self.kick_anim();
            }
        } else {
            self.drag_lost_at = None;
            self.ext_drag = false;
            self.drag_over = false;
            self.drag_catch_since = None;
            if self.drag_step != 0 {
                self.drag_step = 0;
                if self.settings.reduce_motion {
                    self.drag_cue_s.snap(0.0);
                } else {
                    self.drag_cue_s.set_target(0.0);
                }
                self.kick_anim();
                if !self.open && self.settings.reduce_motion {
                    self.render_now();
                }
            }
            if was && self.drop_accept_at == 0.0 {
                self.drag_opened = false;
                self.drag_hold_until = now + if self.open { 0.55 } else { 0.30 };
                if self.open {
                    self.kick_anim();
                }
            }
        }
        if self.drop_accept_at > 0.0 && now - self.drop_accept_at >= 0.32 {
            self.drop_accept_at = 0.0;
            self.drag_hold_until = 0.0;
            self.drag_opened = false;
            if self.open {
                self.render_now();
            }
        }
        if self.drag_hold_until > 0.0 && now >= self.drag_hold_until + 0.24 {
            self.drag_hold_until = 0.0;
            if self.open {
                self.render_now();
            }
        }
    }

    /// Distance of the cursor to the edge bar: pull 0..1 and whether it is in
    /// the catch zone (port of `src/lib/edgeDrag.ts`).
    fn edge_drag_metrics(&self, pt: POINT) -> (f64, bool) {
        let bar = self.compute_bar_rect();
        let w = self.mon_work;
        let sc = self.scale;
        let (depth, along, start, end) = match self.settings.stick_position.as_str() {
            "top" => ((pt.y - w.top) as f64, pt.x as f64, bar.left as f64, bar.right as f64),
            "right" => ((w.right - pt.x) as f64, pt.y as f64, bar.top as f64, bar.bottom as f64),
            _ => ((pt.x - w.left) as f64, pt.y as f64, bar.top as f64, bar.bottom as f64),
        };
        let depth = depth.max(0.0);
        let past = if along < start {
            start - along
        } else if along > end {
            along - end
        } else {
            0.0
        };
        let range = 360.0 * sc;
        let dist = (depth * depth + past * past).sqrt();
        let t = (1.0 - dist / range).clamp(0.0, 1.0);
        let pull = t * t * (3.0 - 2.0 * t);
        let max_depth = (if self.settings.stick_position == "top" { 40.0 } else { 48.0 }) * sc;
        let catch = depth <= max_depth && past <= 24.0 * sc;
        (pull, catch)
    }

    /// True while the drop overlay fully hides the shelf, so the shelf
    /// behind it does not need to be drawn.
    pub fn drop_overlay_opaque(&self) -> bool {
        if !self.open || self.drop_accept_at > 0.0 {
            return false;
        }
        if self.drag_opened {
            return true;
        }
        if self.ext_drag {
            return anim::now() - self.ext_drag_at >= 0.14;
        }
        false
    }

    fn open_for_drag(&mut self) {
        if self.open || self.closing || self.edge_trans.is_some() {
            return;
        }
        let hmon = self.mon_hmon;
        self.open_panel(hmon, true);
        if self.open {
            self.drag_opened = true;
            self.drag_open_at = anim::now();
            self.hover_opened = true;
            self.leave_start = 0;
            self.stay_until = now_ms() + 2500;
            // The opening spring is already on the animation timer; the drop
            // overlay is drawn with it on the next frame (no extra full draw).
            if self.settings.reduce_motion {
                self.render_now();
            }
        }
    }

    fn can_merge(&self, src_id: &str, dst_id: &str) -> bool {
        let Some(src) = self.store.items.iter().find(|it| it.id == src_id) else {
            return false;
        };
        let Some(dst) = self.store.items.iter().find(|it| it.id == dst_id) else {
            return false;
        };
        let kinds_ok = |k: &Kind| matches!(k, Kind::Image { .. } | Kind::Files { .. });
        if !kinds_ok(&src.data) || !kinds_ok(&dst.data) {
            return false;
        }
        let mut paths = self.store.item_paths(&dst.data);
        for p in self.store.item_paths(&src.data) {
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        paths.len() <= MAX_STACK
    }

    fn in_trigger_zone(&self, pt: POINT, hmon: HMONITOR) -> bool {
        if !self.mon_hmon.is_null() && hmon != self.mon_hmon {
            return false;
        }
        let bar = self.compute_bar_rect();
        let pad = self.px(3.0).max(2);
        let w = self.mon_work;
        match self.settings.stick_position.as_str() {
            "right" => {
                pt.x >= w.right - pad && pt.x <= w.right + 1 && pt.y >= bar.top - pad && pt.y <= bar.bottom + pad
            }
            "top" => {
                pt.y >= w.top && pt.y <= w.top + pad + 1 && pt.x >= bar.left - pad && pt.x <= bar.right + pad
            }
            _ => pt.x >= w.left - 1 && pt.x <= w.left + pad && pt.y >= bar.top - pad && pt.y <= bar.bottom + pad,
        }
    }

    pub fn kick_anim(&mut self) {
        if !self.anim_on {
            self.anim_on = true;
            self.last_t = anim::now();
            unsafe {
                SetTimer(self.hwnd, TIMER_ANIM, 10, None);
            }
        }
    }

    /// Schedules one frame on the animation timer (at most ~10 ms later)
    /// instead of painting inside an input handler, so a burst of wheel or
    /// mouse-move messages never blocks on a full redraw.
    pub fn request_frame(&mut self) {
        if self.in_anim {
            self.render_pending = true;
            return;
        }
        self.frame_due = true;
        if !self.anim_on {
            self.kick_anim();
        }
    }

    pub fn toast(&mut self, text: String, error: bool) {
        let now = anim::now();
        self.toasts.push(Toast { text, error, at: now });
        if self.toasts.len() > 4 {
            self.toasts.remove(0);
        }
        self.kick_anim();
        if self.open {
            self.render_now();
        }
    }

    // ------------------------------------------------------------------
    // Preview flyout
    // ------------------------------------------------------------------

    pub fn open_preview(&mut self, id: &str) {
        if !self.open || self.settings_open {
            return;
        }
        if !self.store.items.iter().any(|it| it.id == id && item_can_expand(it)) {
            return;
        }
        if self.preview_id.as_deref() == Some(id) && !self.preview_closing {
            self.close_preview();
            return;
        }
        let was = self.preview_id.is_some() && !self.preview_closing;
        let now = anim::now();
        self.preview_id = Some(id.to_string());
        self.pbody.clear();
        self.preview_closing = false;
        self.preview_scroll = 0.0;
        self.preview_scroll_vis = 0.0;
        self.preview_max_scroll = 0;
        if self.settings.reduce_motion {
            self.preview_in_at = now - 1.0;
            self.preview_swap_at = 0.0;
        } else if was {
            // Panel stays put; the new item's body fades and settles in.
            if self.settings.reduce_motion {
                self.preview_swap_at = 0.0;
                self.render_now();
            } else {
                self.preview_swap_at = now;
                self.kick_anim();
            }
        } else {
            self.preview_in_at = now;
            self.preview_out_at = 0.0;
            self.preview_swap_at = 0.0;
            self.kick_anim();
        }
        if !was {
            self.reposition();
        }
        sound::play(sound::Snd::CardExpand(true));
        self.render_now();
    }

    pub fn close_preview(&mut self) {
        if self.preview_id.is_none() || self.preview_closing {
            return;
        }
        self.preview_scroll = 0.0;
        self.preview_scroll_vis = 0.0;
        self.preview_max_scroll = 0;
        if self.settings.reduce_motion {
            self.preview_id = None;
            self.pbody.clear();
            self.reposition();
            self.render_now();
            return;
        }
        self.preview_closing = true;
        self.preview_out_at = anim::now();
        sound::play(sound::Snd::CardExpand(false));
        self.kick_anim();
        self.render_now();
    }

    /// Triggers the liquid copy tab at the edge (780 ms hold, then retract).
    pub fn trigger_copy_flare(&mut self) {
        if !self.settings.show_copy_indicator {
            return;
        }
        // Hidden while the shelf is open (or still drawing back); a flare
        // started here would otherwise replay as a nub after closing.
        if self.open || self.closing {
            return;
        }
        let now = anim::now();
        self.flare_on = true;
        self.flare_until_on = now + FLARE_HOLD;
        self.flare_at = now;
        if !self.settings.reduce_motion {
            self.flare_s = Spring::bounce(0.0, 0.40, 0.72);
            self.flare_s.set_target(0.0);
            self.flare_icon_s = Spring::bounce(0.0, 0.34, 0.62);
            self.flare_icon_s.set_target(0.0);
        } else {
            self.flare_s.snap(1.0);
            self.flare_icon_s.snap(1.0);
        }
        self.kick_anim();
        if !self.open {
            self.render_now();
        }
    }

    pub fn blink_caret(&mut self) {
        self.caret_on = true;
        if self.search_active {
            unsafe {
                SetTimer(self.hwnd, TIMER_CARET, 530, None);
            }
        }
    }

    /// Moves the search caret to the character boundary nearest to a click.
    pub fn place_search_caret(&mut self, x_local: f32) {
        let n = self.query.chars().count();
        if self.search_bounds.len() >= 2 {
            let target = (x_local - self.search_text_x + self.search_shift)
                .clamp(0.0, self.search_text_w.max(1.0));
            let mut best = 0usize;
            let mut best_d = f32::MAX;
            for (i, &b) in self.search_bounds.iter().enumerate() {
                let d = (b - target).abs();
                if d < best_d {
                    best_d = d;
                    best = i;
                }
            }
            self.caret = best.min(n);
        } else {
            self.caret = 0;
        }
        self.blink_caret();
        self.render_now();
    }

    pub fn on_anim(&mut self) {
        let now = anim::now();
        let dt = (now - self.last_t).clamp(0.001, 0.05);
        self.last_t = now;
        let mut busy = false;
        let mut preview_only = false;
        let mut preview_anim = false;
        let mut scroll_only = false;
        let mut drop_moving = false;
        let mut drag_dirty: Vec<String> = Vec::new();
        self.in_anim = true;
        self.render_pending = false;
        let thumbs_ready = self.poll_thumbs() || self.thumbs_changed;
        if thumbs_ready {
            self.thumbs_changed = false;
            busy = true;
            self.render_now();
        }

        // ---- drag auto-scroll at the list edges ---------------------
        // Holding a dragged card near the start or the end of the list
        // scrolls it at a medium speed so off-screen cards can be reached.
        if self.dragging_card() {
            if let Some((px, py)) = self.drag.as_ref().map(|d| (d.x, d.y)) {
                let dir = self.drag_edge_dir(px, py);
                if dir != 0.0 {
                    let speed = 500.0 * self.scale;
                    let next = (self.scroll + dir * speed * dt).clamp(0.0, self.max_scroll as f64);
                    if (next - self.scroll).abs() > 0.0001 {
                        self.scroll = next;
                    }
                }
            }
        }

        // ---- smooth scrolling -----------------------------------------
        // Wheel, keys and filter changes set the target; the drawn position
        // eases toward it with a short exponential step so lists glide.
        if self.open {
            let k = if self.settings.reduce_motion {
                1.0
            } else {
                1.0 - (-dt / 0.016).exp()
            };
            let step = |vis: &mut f64, target: f64| -> bool {
                if (target - *vis).abs() > 0.02 {
                    *vis += (target - *vis) * k;
                    if (target - *vis).abs() < 0.05 {
                        *vis = target;
                    }
                    true
                } else if *vis != target {
                    *vis = target;
                    true
                } else {
                    false
                }
            };
            let mut moved = false;
            let mut other_moved = false;
            let mut shelf_moved = false;
            if step(&mut self.scroll_vis, self.scroll) {
                moved = true;
                shelf_moved = true;
            }
            if step(&mut self.settings_scroll_vis, self.settings_scroll) {
                moved = true;
                other_moved = true;
            }
            if step(&mut self.lang_scroll_vis, self.lang_scroll) {
                moved = true;
                other_moved = true;
            }
            let preview_moved = step(&mut self.preview_scroll_vis, self.preview_scroll);
            if preview_moved {
                moved = true;
            }
            if moved {
                busy = true;
                if !other_moved && preview_moved && self.can_preview_partial() {
                    // The shelf is static while the flyout scrolls: redraw
                    // only the flyout rect, at most about once per 12 ms.
                    let settling = (self.preview_scroll - self.preview_scroll_vis).abs() > 0.02;
                    if !settling || now - self.last_draw >= 0.012 {
                        preview_only = true;
                    }
                } else if shelf_moved && !other_moved && !preview_moved && self.can_scroll_partial() {
                    // Only the list glides: redraw its strip, not the header,
                    // footer and gutter around it.
                    scroll_only = true;
                } else {
                    self.render_now();
                }
            }
            // Drop-overlay glow rises smoothly when a drag enters the shelf.
            let dg_target = if self.drag_over { 1.0 } else { 0.0 };
            if self.settings.reduce_motion {
                self.drag_glow_s.snap(dg_target);
            } else {
                self.drag_glow_s.set_target(dg_target);
                if !self.drag_glow_s.step(dt) {
                    drop_moving = true;
                }
            }
        }

        // ---- drag target refresh and pulse ----------------------------
        // Auto-scroll moves the cards under the pointer without a mouse
        // move, so the highlight is refreshed from the latest layout.
        if self.dragging_card() {
            if let Some((px, py)) = self.drag.as_ref().map(|d| (d.x, d.y)) {
                let old_v = self.drop_target_id.clone();
                let old_i = self.drag_invalid_id.clone();
                if self.update_drag_target(px, py) {
                    for id in [
                        old_v,
                        old_i,
                        self.drop_target_id.clone(),
                        self.drag_invalid_id.clone(),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if !drag_dirty.contains(&id) {
                            drag_dirty.push(id);
                        }
                    }
                }
            }
        }

        // ---- edge relocation choreography -----------------------------
        if let Some(tr) = self.edge_trans.clone() {
            busy = true;
            let el = now - tr.since;
            match tr.stage {
                EdgeStage::Retract => {
                    self.content_alpha =
                        (1.0 - anim::ease_in(anim::progress(el, 0.0, 0.12))).clamp(0.0, 1.0) as f32;
                    let _ = self.open_s.step(dt);
                    if el >= 0.26 {
                        self.open_s.snap(0.0);
                        self.content_alpha = 0.0;
                        self.edge_trans = Some(EdgeTrans {
                            stage: EdgeStage::FadeOut,
                            since: now,
                            ..tr
                        });
                        self.request_transition();
                    } else {
                        self.request_transition();
                    }
                }
                EdgeStage::FadeOut => {
                    if el >= 0.10 {
                        self.settings.stick_position = tr.to.clone();
                        self.settings.sanitize();
                        self.settings.save(&self.store.dir);
                        self.open = false;
                        self.closing = false;
                        self.open_s.snap(0.0);
                        self.content_alpha = 0.0;
                        self.position_closed();
                        self.edge_trans = Some(EdgeTrans {
                            stage: EdgeStage::Hold,
                            since: now,
                            ..tr
                        });
                        self.render_now();
                    }
                }
                EdgeStage::Hold => {
                    if el >= 0.03 {
                        sound::play(sound::Snd::Beacon);
                        self.edge_trans = Some(EdgeTrans {
                            stage: EdgeStage::FadeIn,
                            since: now,
                            ..tr
                        });
                        self.render_now();
                    }
                }
                EdgeStage::FadeIn => {
                    if el >= 0.12 {
                        sound::play(sound::Snd::EdgeExpand);
                        self.open = true;
                        self.closing = false;
                        self.open_at = now;
                        self.open_s = Spring::bounce(0.0, 0.38, 0.86);
                        self.open_s.set_target(1.0);
                        self.open_s.v = 1.1;
                        self.content_alpha = 0.0;
                        self.settings_open = true;
                        self.settings_scroll = 0.0;
                        self.settings_scroll_vis = 0.0;
                        self.position_open();
                        self.snap_valid = false;
                        self.edge_trans = Some(EdgeTrans {
                            stage: EdgeStage::Expand,
                            since: now,
                            ..tr
                        });
                    }
                    self.render_now();
                }
                EdgeStage::Expand => {
                    busy |= !self.open_s.step(dt);
                    if self.open_s.x >= 1.0 {
                        self.open_s.snap(1.0);
                    }
                    self.content_alpha =
                        anim::ease_out(anim::progress(now, self.open_at + 0.05, 0.24)) as f32;
                    if el >= 0.34 && self.open_s.at_target() {
                        self.open_s.snap(1.0);
                        self.content_alpha = 1.0;
                        self.edge_trans = None;
                        self.hover_opened = true;
                        self.leave_start = 0;
                        busy = false;
                    }
                    self.request_transition();
                }
            }
        }

        // ---- shelf open / close ---------------------------------------
        if self.closing && self.edge_trans.is_none() {
            let settled = self.open_s.step(dt);
            self.content_alpha =
                (1.0 - anim::ease_in(anim::progress(now, self.close_at, 0.12))).clamp(0.0, 1.0) as f32;
            if now - self.close_at > 0.31 || (settled && now - self.close_at > 0.1) {
                self.finish_close();
                busy = true;
            } else {
                busy = true;
                self.request_transition();
            }
        } else if self.open && self.edge_trans.is_none() {
            let mut redraw = false;
            if !self.open_s.at_target() {
                self.open_s.step(dt);
                // Cut the invisible overshoot: past 1.0 the blade is clipped at
                // full size, so the remaining spring frames would change nothing.
                if self.open_s.x >= 1.0 {
                    self.open_s.snap(1.0);
                }
                busy = true;
                redraw = true;
            }
            let a = anim::ease_out(anim::progress(now, self.open_at + 0.05, 0.24)) as f32;
            if (self.content_alpha - a).abs() > 0.002 || (a >= 1.0 && self.content_alpha < 1.0) {
                self.content_alpha = a;
                redraw = true;
                // The blade may reach full size before the content fade ends:
                // keep the timer alive until the fade is complete.
                busy = true;
            }
            if redraw {
                self.request_transition();
            }
        }

        // ---- preview flyout -------------------------------------------
        if self.preview_id.is_some() {
            if self.preview_closing {
                if now - self.preview_out_at >= 0.17 {
                    self.preview_id = None;
                    self.preview_closing = false;
                    self.pbody.clear();
                    if self.open {
                        self.reposition();
                    }
                    self.render_now();
                } else {
                    busy = true;
                    if self.open {
                        preview_anim = true;
                    }
                }
            } else if !self.settings.reduce_motion {
                let opening = now < self.preview_in_at + 0.52;
                let swapping = now < self.preview_swap_at + 0.22;
                if opening || swapping {
                    busy = true;
                    if self.open {
                        preview_anim = true;
                    }
                }
            }
        }
        // ---- pinned accordion, filter thumb, toggles, sliders --------
        if self.open {
            let target = if self.pinned_open { 1.0 } else { 0.0 };
            if (self.pinned_s.target - target).abs() > 1e-6 {
                self.pinned_s.set_target(target);
            }
            if !self.pinned_s.at_target() {
                self.pinned_s.step(dt);
                busy = true;
                self.render_now();
            }
        }
        if !self.seg_thumb.at_target() {
            self.seg_thumb.step(dt);
            busy = true;
            if self.open {
                self.render_now();
            }
        }
        let mut toggle_moved = false;
        for sp in self.toggles.values_mut() {
            if !sp.at_target() {
                sp.step(dt);
                toggle_moved = true;
            }
        }
        if toggle_moved {
            busy = true;
            if self.open && self.settings_open {
                self.render_now();
            }
        }
        let mut slider_moved = false;
        for sa in self.sliders.values_mut() {
            if !sa.head.at_target() || !sa.speed.at_target() {
                sa.head.step(dt);
                let vel = (sa.head.x - sa.last_x) / dt.max(0.001);
                sa.last_x = sa.head.x;
                let clamped = vel.clamp(-4.0, 4.0);
                sa.speed.set_target(clamped);
                sa.speed.step(dt);
                slider_moved = true;
            }
        }
        if slider_moved {
            busy = true;
            if self.open && self.settings_open {
                self.render_now();
            }
        }
        // ---- closed-state flair: copy tab, intro swell ---------------
        if !self.open {
            if self.flare_on {
                busy = true;
                if now >= self.flare_until_on {
                    self.flare_on = false;
                    self.flare_at = now;
                    self.flare_s = Spring::response(self.flare_s.x, 0.26);
                    self.flare_s.set_target(0.0);
                    self.flare_icon_s = Spring::response(self.flare_icon_s.x, 0.14);
                    self.flare_icon_s.set_target(0.0);
                    self.render_now();
                }
            }
            if self.flare_at > 0.0 && (self.flare_on || now < self.flare_at + 0.62) {
                if self.flare_on {
                    if now >= self.flare_at + 0.04 {
                        self.flare_s.set_target(1.0);
                    }
                    if now >= self.flare_at + 0.11 {
                        self.flare_icon_s.set_target(1.0);
                    }
                } else if now >= self.flare_at + 0.08 {
                    self.flare_s.set_target(0.0);
                }
                let _ = self.flare_s.step(dt);
                let _ = self.flare_icon_s.step(dt);
                busy = true;
                self.render_now();
                // Done once the tab has sunk back into the bar (sub-pixel).
                if !self.flare_on && now >= self.flare_at + 0.24 && self.flare_s.x <= 0.004 {
                    self.flare_s.snap(0.0);
                    self.flare_icon_s.snap(0.0);
                    self.flare_at = 0.0;
                    self.render_now();
                }
            }
            if !self.intro_done {
                busy = true;
                if now - self.intro_at > INTRO_MS + 0.25 + 0.12 {
                    self.intro_done = true;
                    busy = false;
                    self.render_now();
                } else {
                    self.render_now();
                }
            }
            if !self.drag_cue_s.at_target() {
                self.drag_cue_s.step(dt);
                busy = true;
                self.render_now();
            }
        }

        // ---- drop overlay fade ----------------------------------------
        // Redraw only while something on the overlay actually moves: the
        // accept burst, the hold fade, the glow spring, the drag-in swell.
        // A steady drag hovering over the drop zone repaints nothing.
        let hold_waiting = self.drag_hold_until > 0.0 && now < self.drag_hold_until;
        let hold_active = self.drag_hold_until > 0.0
            && now >= self.drag_hold_until
            && now < self.drag_hold_until + 0.22;
        if hold_waiting || (self.drag_hold_until > 0.0 && now < self.drag_hold_until + 0.22) {
            busy = true;
        }
        if self.open
            && (self.drop_accept_at > 0.0
                || hold_active
                || drop_moving
                || (self.ext_drag && now < self.ext_drag_at + 0.16)
                || (self.drag_opened && now < self.drag_open_at + 0.32))
        {
            busy = true;
            self.render_now();
        }

        // ---- card drag: ghost rebound and merge puff -------------------
        if let Some(rb) = self.rebound {
            busy = true;
            let t = ((now - rb.at) / REBOUND_SECS).clamp(0.0, 1.0);
            let e = anim::ease_spring(t);
            let cx = anim::lerp(rb.from_cx as f64, rb.to_cx as f64, e) as f32;
            let cy = anim::lerp(rb.from_cy as f64, rb.to_cy as f64, e) as f32;
            let w = anim::lerp(rb.from_w as f64, rb.to_w as f64, e) as f32;
            let h = anim::lerp(rb.from_h as f64, rb.to_h as f64, e) as f32;
            let fade = (1.0 - t).max(0.0) as f32;
            let alpha = (fade * fade * 255.0).round().clamp(0.0, 255.0) as u8;
            self.ghost.present(
                (cx - w / 2.0).round() as i32,
                (cy - h / 2.0).round() as i32,
                w.round().max(1.0) as i32,
                h.round().max(1.0) as i32,
                alpha,
            );
            if t >= 1.0 {
                self.hide_ghost();
            }
        }
        if let Some(pf) = self.puff {
            let t = (now - pf.at) / PUFF_SECS;
            if t >= 1.0 {
                self.puff = None;
            } else {
                busy = true;
            }
            self.render_puff_frame(&pf);
        }

        // ---- copy feedback: press + checkmark (cards, rows, tiles) -----
        if self.open && self.copied_at > 0.0 {
            if now - self.copied_at < COPY_ANIM_SECS {
                busy = true;
                if self.preview_copy_anim() && self.can_preview_partial() {
                    // File copy inside the open view: only that card animates,
                    // so repaint the flyout from the cached body instead of
                    // redrawing the shelf and every card at full rate.
                    preview_only = true;
                } else {
                    self.render_now();
                }
            } else {
                self.copied_at = 0.0;
                self.render_now();
            }
        }

        // ---- toasts ---------------------------------------------------
        let before = self.toasts.len();
        self.toasts.retain(|t| now - t.at < if t.error { 3.4 } else { 2.6 });
        if self.toasts.len() != before
            || self.toasts.iter().any(|t| t.at > now - 0.3)
        {
            busy = true;
            if self.open {
                self.render_now();
            }
        }

        // A frame requested by an input handler (hover, wheel) is drawn in
        // the same tick as the scroll step, so one tick never paints twice.
        let do_partial = preview_only && !self.render_pending;
        let do_gutter = preview_anim && !self.render_pending && !preview_only;
        let do_scroll = scroll_only
            && !preview_only
            && !preview_anim
            && !self.render_pending
            && !self.transition_pending;
        let do_drag = !drag_dirty.is_empty()
            && self.can_drag_partial()
            && !preview_only
            && !preview_anim
            && !scroll_only;
        // A wheel step asked for a flyout-only frame: repaint the preview
        // panel from the cached body instead of redrawing the whole shelf.
        if self.preview_frame_due {
            self.preview_frame_due = false;
            if !preview_only && !preview_anim && !self.render_pending && !self.frame_due {
                if self.can_preview_partial() {
                    preview_only = true;
                } else {
                    self.frame_due = true;
                }
            }
        }
        if preview_only {
            self.frame_due = false;
        }
        if self.frame_due {
            self.frame_due = false;
            self.render_now();
        }
        self.in_anim = false;
        if self.render_pending {
            self.render_pending = false;
            self.transition_pending = false;
            self.render_now();
        } else if self.transition_pending {
            // Spring-only frame: compose it from the content snapshot.
            self.transition_pending = false;
            self.render_transition(false);
        } else if do_partial {
            self.render_preview_partial();
        } else if do_scroll {
            self.render_scroll_partial();
        } else if do_drag {
            if let Some(r) = self.ids_rect(&drag_dirty, 10) {
                self.render_partial(r);
            }
        } else if do_gutter {
            self.render_preview_gutter();
        }
        if !busy {
            self.anim_on = false;
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(self.hwnd, TIMER_ANIM);
            }
        }
    }

    pub fn on_onboarding_done(&mut self) {
        let dir = self.store.dir.clone();
        self.settings = crate::model::Settings::load(&dir);
        sound::set_enabled(self.settings.sound_effects);
        self.apply_language();
        self.update_store_policy();
        self.reposition();
        self.kick_anim();
        self.render_now();
    }

    // ------------------------------------------------------------------
    // Clipboard watching
    // ------------------------------------------------------------------

    pub fn on_clipboard_change(&mut self, seq: u32) {
        if seq == self.last_seq {
            return;
        }
        self.last_seq = seq;
        unsafe {
            SetTimer(self.hwnd, TIMER_SETTLE, 170, None);
        }
        if self.settings.show_copy_indicator {
            self.trigger_copy_flare();
        }
    }

    pub fn finish_capture(&mut self) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(self.hwnd, TIMER_SETTLE);
        }
        let result = clipboard::read_clipboard();
        self.last_seq = clipboard::sequence_number();
        let ClipRead::Data(kind, png) = result else { return };
        let key = kind.content_key();
        let now = now_ms();
        let same = key == self.last_key;
        let is_files = matches!(kind, Kind::Files { .. });
        if same && (is_files || now.saturating_sub(self.last_captured_at) < 500) {
            self.last_captured_at = now;
            return;
        }
        self.last_key = key;
        self.last_captured_at = now;
        let added = self.store.add(kind, png);
        if added {
            if let Some(top) = self.store.items.first() {
                self.enter_id = Some(top.id.clone());
            }
            self.enter_at = anim::now();
            self.kick_anim();
            if self.open && !self.settings_open {
                self.scroll = 0.0;
                self.thumbs.clear();
                self.file_meta_cache.borrow_mut().clear();
                self.render_now();
            }
        }
    }

    // ------------------------------------------------------------------
    // Items
    // ------------------------------------------------------------------

    /// Indices into `store.items` that pass the active filter and search.
    /// Cached card style (text/link/colour/code/folder) for an item.
    pub fn card_style_of(&self, it: &Item) -> mediainfo::CardStyle {
        if let Some(s) = self.style_cache.borrow().get(it.id.as_str()) {
            return *s;
        }
        let s = mediainfo::card_style(it);
        let mut c = self.style_cache.borrow_mut();
        if c.len() >= 4000 {
            c.clear();
        }
        c.insert(it.id.clone(), s);
        s
    }

    pub fn visible_indices(&self) -> Vec<usize> {
        let q = self.query.trim().to_lowercase();
        self.store
            .items
            .iter()
            .enumerate()
            .filter(|(_, it)| {
                if !it.data.matches_filter(&self.filter) {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                match &it.data {
                    Kind::Text { text, .. } => text.to_lowercase().contains(&q),
                    Kind::Files { paths } => paths.iter().any(|p| p.to_lowercase().contains(&q)),
                    Kind::Image { .. } => "image screenshot".contains(&q),
                }
            })
            .map(|(i, _)| i)
            .collect()
    }

    pub fn visible_items(&self) -> Vec<&Item> {
        self.visible_indices()
            .into_iter()
            .map(|i| &self.store.items[i])
            .collect()
    }

    /// Collects finished background thumbnail decodes. Returns true when a
    /// new thumbnail (or a failure mark) became available.
    pub fn poll_thumbs(&mut self) -> bool {
        let mut changed = false;
        loop {
            let r = match self.thumb_rx.try_recv() {
                Ok(r) => r,
                Err(_) => break,
            };
            self.thumb_pending.remove(&r.key);
            if r.w == 0 || r.h == 0 {
                if self.thumb_fail.len() > 160 {
                    self.thumb_fail.clear();
                }
                self.thumb_fail.insert(r.key);
                changed = true;
                continue;
            }
            if self.thumbs.contains_key(&r.key) {
                continue;
            }
            if self.thumbs.len() > 96 {
                self.thumbs.clear();
                self.file_meta_cache.borrow_mut().clear();
            }
            let bmp = crate::gfx::make_bgra_bitmap(r.w, r.h, &r.bgra);
            self.thumbs.insert(
                r.key,
                Rc::new(Thumb {
                    w: r.w,
                    h: r.h,
                    _bgra: r.bgra,
                    bmp,
                }),
            );
            changed = true;
        }
        if changed {
            self.thumbs_changed = true;
            self.thumb_gen = self.thumb_gen.wrapping_add(1);
        }
        changed
    }

    pub fn ensure_thumb(&mut self, item_id: &str, image_id: &str) {
        if self.thumbs.contains_key(item_id) {
            return;
        }
        if self.poll_thumbs() && self.thumbs.contains_key(item_id) {
            return;
        }
        if self.thumb_pending.contains(item_id) || self.thumb_fail.contains(item_id) {
            return;
        }
        let path = self.store.image_path(image_id);
        if !path.exists() {
            self.thumb_fail.insert(item_id.to_string());
            return;
        }
        // Decode a few at a time in the background so a frame never waits on
        // disk; the next frame after a decode shows the real thumbnail.
        if self.thumb_pending.len() >= 4 {
            return;
        }
        let max_w = self.px(440.0).max(64) as u32;
        let max_h = self.px(560.0).max(64) as u32;
        self.thumb_pending.insert(item_id.to_string());
        spawn_thumb_decode(item_id.to_string(), path, max_w, max_h, self.thumb_tx.clone());
    }

    /// Thumbnail of an image file referenced by a file card (async: returns
    /// the cached thumbnail or None while the background decode runs).
    pub fn ensure_file_thumb(&mut self, path: &str) -> Option<Rc<Thumb>> {
        let key = format!("f:{}", path);
        if let Some(t) = self.thumbs.get(&key) {
            return Some(t.clone());
        }
        self.poll_thumbs();
        if let Some(t) = self.thumbs.get(&key) {
            return Some(t.clone());
        }
        if self.thumb_fail.contains(&key) || self.thumb_pending.contains(&key) {
            return None;
        }
        let pb = std::path::PathBuf::from(path);
        if self.thumb_pending.len() < 4 && pb.exists() {
            let max_w = self.px(440.0).max(64) as u32;
            let max_h = self.px(560.0).max(64) as u32;
            self.thumb_pending.insert(key.clone());
            spawn_thumb_decode(key, pb, max_w, max_h, self.thumb_tx.clone());
        }
        None
    }

    /// Cached (size, is_dir, kind) for a file path. Reading metadata for
    /// every file card on every frame made preview scrolling slow, so the
    /// result is kept until the shelf contents change (capped at 2000 paths).
    pub fn file_meta(&self, path: &str) -> FileMeta {
        if let Some(m) = self.file_meta_cache.borrow().get(path) {
            return *m;
        }
        let (bytes, is_dir) = mediainfo::bytes_or_zero(path);
        let kind = mediainfo::file_kind_of(path, is_dir);
        let m = FileMeta {
            bytes,
            is_dir,
            kind,
            is_image: !is_dir && kind.kind == "image",
        };
        let mut c = self.file_meta_cache.borrow_mut();
        if c.len() >= 2000 {
            c.clear();
        }
        c.insert(path.to_string(), m);
        m
    }

    fn paste_item(&mut self, id: &str, plain: bool) {
        let Some(item) = self.store.items.iter().find(|it| it.id == id).cloned() else {
            return;
        };
        let png = match &item.data {
            Kind::Image { image_id, .. } => std::fs::read(self.store.image_path(image_id)).ok(),
            _ => None,
        };
        if item.data.type_name() == "image" && png.is_none() {
            return;
        }
        let kind = if plain {
            match &item.data {
                Kind::Text { text, .. } => Kind::Text {
                    text: text.clone(),
                    is_url: false,
                    is_color: false,
                },
                other => other.clone(),
            }
        } else {
            item.data.clone()
        };
        if !clipboard::write_clipboard(&kind, plain, png.as_deref()) {
            return;
        }
        self.last_seq = clipboard::sequence_number();
        self.last_key = item.data.content_key();
        self.last_captured_at = now_ms();
        if self.settings.move_pasted_to_top && !item.pinned {
            self.store.promote(id);
        }
        if self.search_active {
            self.end_search();
        }
        unsafe {
            if GetForegroundWindow() == self.hwnd && !self.prev_fg.is_null() {
                SetForegroundWindow(self.prev_fg);
            }
        }
        std::thread::sleep(Duration::from_millis(25));
        clipboard::send_ctrl_v();
        self.close_panel();
    }

    fn copy_item(&mut self, id: &str, plain: bool) -> bool {
        let Some(item) = self.store.items.iter().find(|it| it.id == id).cloned() else {
            return false;
        };
        let png = match &item.data {
            Kind::Image { image_id, .. } => std::fs::read(self.store.image_path(image_id)).ok(),
            _ => None,
        };
        let kind = if plain {
            match &item.data {
                Kind::Text { text, .. } => Kind::Text {
                    text: text.clone(),
                    is_url: false,
                    is_color: false,
                },
                other => other.clone(),
            }
        } else {
            item.data.clone()
        };
        if clipboard::write_clipboard(&kind, plain, png.as_deref()) {
            self.last_seq = clipboard::sequence_number();
            self.last_key = item.data.content_key();
            self.last_captured_at = now_ms();
            true
        } else {
            false
        }
    }

    // ------------------------------------------------------------------
    // Extra actions
    // ------------------------------------------------------------------

    fn copy_plain(&mut self, text: &str) {
        let kind = Kind::Text {
            text: text.to_string(),
            is_url: false,
            is_color: false,
        };
        if clipboard::write_clipboard(&kind, false, None) {
            self.last_seq = clipboard::sequence_number();
            self.last_key = kind.content_key();
            self.last_captured_at = now_ms();
        }
    }

    fn rgb_to_hsl(r: u8, g: u8, b: u8) -> (f64, f64, f64) {
        let (r, g, b) = (r as f64 / 255.0, g as f64 / 255.0, b as f64 / 255.0);
        let max = r.max(g).max(b);
        let min = r.min(g).min(b);
        let l = (max + min) / 2.0;
        let d = max - min;
        if d.abs() < 1e-9 {
            return (0.0, 0.0, l * 100.0);
        }
        let s = d / (1.0 - (2.0 * l - 1.0).abs());
        let mut h = if (max - r).abs() < 1e-9 {
            ((g - b) / d) % 6.0
        } else if (max - g).abs() < 1e-9 {
            (b - r) / d + 2.0
        } else {
            (r - g) / d + 4.0
        };
        h *= 60.0;
        if h < 0.0 {
            h += 360.0;
        }
        (h, s * 100.0, l * 100.0)
    }

    pub fn color_format(&self, text: &str, which: u8) -> String {
        let Some(ci) = mediainfo::parse_color(text) else {
            return text.trim().to_string();
        };
        match which {
            0 => format!("#{:02X}{:02X}{:02X}", ci.r, ci.g, ci.b),
            1 => {
                if ci.a < 0.999 {
                    format!("rgba({}, {}, {}, {:.2})", ci.r, ci.g, ci.b, ci.a)
                } else {
                    format!("rgb({}, {}, {})", ci.r, ci.g, ci.b)
                }
            }
            _ => {
                let (h, s, l) = Self::rgb_to_hsl(ci.r, ci.g, ci.b);
                format!("hsl({:.0}, {:.0}%, {:.0}%)", h, s, l)
            }
        }
    }

    pub fn copy_color_variant(&mut self, id: &str, which: u8) {
        let Some(text) = self.store.items.iter().find(|it| it.id == id).and_then(|it| match &it.data {
            Kind::Text { is_color: true, text, .. } => Some(text.clone()),
            _ => None,
        }) else {
            return;
        };
        let out = self.color_format(&text, which);
        self.copy_plain(&out);
        self.copied_id = Some(id.to_string());
        self.copied_until = now_ms() + 1100;
        self.copied_sub = None;
        self.copied_at = 0.0;
        self.copied_fmt = Some(which);
        sound::play(sound::Snd::Tap);
        self.kick_anim();
        self.render_now();
    }

    fn finish_drag(&mut self, x: i32, y: i32) {
        self.drop_target_id = None;
        self.drag_invalid_id = None;
        self.release_capture();
        let Some(drag) = self.drag.take() else { return };
        if !drag.moved {
            self.render_now();
            return;
        }
        let now = anim::now();
        let target = self.hit_test(x, y).and_then(|h| match h.act {
            Act::Card(id) if id != drag.id => Some(id),
            _ => None,
        });
        let mut merged_at: Option<(f32, f32, f32)> = None;
        if let Some(tid) = target {
            if self.can_merge(&drag.id, &tid) {
                match self.store.merge_into(&drag.id, &tid) {
                    Ok(()) => {
                        self.thumbs.clear();
                        self.file_meta_cache.borrow_mut().clear();
                        self.enter_id = Some(tid.clone());
                        self.enter_at = now;
                        // Puff cloud on the card that just took the drop.
                        if let Some(h) = self.hot.iter().rev().find(|h| matches!(&h.act, Act::Card(id) if id == &tid)) {
                            let r = h.rect;
                            merged_at = Some((
                                (r.left + r.right) as f32 / 2.0,
                                (r.top + r.bottom) as f32 / 2.0,
                                ((r.right - r.left) as f32).max(40.0),
                            ));
                        }
                        sound::play(sound::Snd::CardExpand(true));
                    }
                    // Rejected by the store: no merge, just rebound silently.
                    Err(_) => {}
                }
            }
        }
        self.hover_id = None;
        self.hover_act = None;
        if let Some((px, py, size)) = merged_at {
            self.hide_ghost();
            self.snap_valid = false;
            if self.settings.reduce_motion {
                self.puff = None;
                self.render_now();
            } else {
                // Draw the clean shelf first and keep a copy of it, then
                // draw the cloud on top. Later cloud frames restore the
                // pixels under the cloud with one BitBlt instead of
                // redrawing the whole shelf.
                self.puff = None;
                self.render_now();
                self.capture_puff_bg();
                let pf = Puff { at: anim::now(), x: px, y: py, size };
                self.puff = Some(pf);
                self.kick_anim();
                self.render_puff_frame(&pf);
            }
            return;
        }
        // No merge. A drop outside the blade is the "drag it out" gesture:
        // it puts the card on the clipboard, pastes it into the app under
        // the pointer, then the ghost rebounds into the shelf slot.
        let bx = x - self.hit_dx;
        let by = y - self.hit_dy;
        let in_blade = bx >= 0 && by >= 0 && (bx as f32) <= self.blade_w && (by as f32) <= self.blade_h;
        if !in_blade {
            if self.copy_item(&drag.id, false) {
                self.paste_to_app_under(x, y);
            }
            sound::play(sound::Snd::Tap);
        }
        self.snap_valid = false;
        if self.settings.reduce_motion {
            self.hide_ghost();
        } else {
            self.start_rebound(x, y, anim::now());
            self.kick_anim();
        }
        self.render_now();
    }

    /// Hands Ctrl+V to the app window under the drop point, so the item that
    /// was just copied to the clipboard lands there directly.
    fn paste_to_app_under(&self, x: i32, y: i32) {
        let pt = POINT {
            x: self.win_rect.left + x,
            y: self.win_rect.top + y,
        };
        unsafe {
            let hit = WindowFromPoint(pt);
            if hit.is_null() {
                return;
            }
            let root = GetAncestor(hit, GA_ROOT);
            let target = if root.is_null() { hit } else { root };
            let mut pid = 0u32;
            GetWindowThreadProcessId(target, &mut pid);
            if pid == std::process::id() {
                return;
            }
            SetForegroundWindow(target);
        }
        // Let the target window take the foreground before the keystroke.
        std::thread::sleep(Duration::from_millis(40));
        clipboard::send_ctrl_v();
    }

    /// True while a card is picked up and follows the pointer.
    pub fn dragging_card(&self) -> bool {
        self.drag.as_ref().map(|d| d.moved).unwrap_or(false)
    }

    /// Id of the card picked up by the current drag (dimmed source card).
    pub fn drag_source_id(&self) -> Option<&str> {
        self.drag.as_ref().filter(|d| d.moved).map(|d| d.id.as_str())
    }

    /// Shadow padding around the ghost card, in pixels.
    fn ghost_pad(&self) -> f32 {
        (24.0 * self.scale) as f32
    }

    /// Renders the dragged card, lifted with a soft shadow, into the layered
    /// ghost window. Called once when the drag passes the move threshold.
    fn begin_ghost(&mut self, id: &str, sx: i32, sy: i32, cx: i32, cy: i32) -> bool {
        let Some(h) = self.hot.iter().rev().find(|h| matches!(&h.act, Act::Card(x) if x == id)) else {
            return false;
        };
        let r = h.rect;
        let (rx, ry) = (r.left as f32, r.top as f32);
        let rw = (r.right - r.left) as f32;
        let rh = (r.bottom - r.top) as f32;
        if rw < 8.0 || rh < 8.0 {
            return false;
        }
        let pad = self.ghost_pad();
        let gw = (rw + 2.0 * pad).ceil() as i32;
        let gh = (rh + 2.0 * pad).ceil() as i32;
        if !self.ghost.ensure(gw, gh) {
            return false;
        }
        let rendered = if let Some((g, bmp)) = gfx::Gfx::new_layer(self.ghost.bits(), gw, gh) {
            g.clear(0);
            // Soft blurred shadow: many faint rounded layers that thin out
            // towards the edge, so the lift fades into the background.
            let steps = 20;
            let off_y = pad * 0.14;
            let cr = (18.0 * self.scale) as f32;
            for i in (1..=steps).rev() {
                let t = i as f32 / steps as f32;
                let e = pad * t;
                let a = 0.050 * (1.0 - 0.40 * t);
                g.fill_round(
                    pad - e,
                    pad - e + off_y,
                    rw + 2.0 * e,
                    rh + 2.0 * e,
                    cr + e,
                    gfx::black(a),
                );
            }
            g.set_base(pad - rx, pad - ry);
            let mut hits: Vec<Hot> = Vec::new();
            ui::draw_card(self, &g, &mut hits, id, rx, ry, rw, rh);
            drop(g);
            gfx::free_bitmap(bmp);
            true
        } else {
            false
        };
        if !rendered {
            return false;
        }
        self.ghost_w = gw;
        self.ghost_h = gh;
        self.ghost_card = (rx, ry, rw, rh);
        // Grab point inside the card (client px from the card corner) plus
        // the shadow padding of the ghost layer.
        let bx = (sx - self.hit_dx) as f32 - rx;
        let by = (sy - self.hit_dy) as f32 - ry;
        self.ghost_off_x = bx.clamp(0.0, rw) + pad;
        self.ghost_off_y = by.clamp(0.0, rh) + pad;
        self.place_ghost(cx as f32, cy as f32, 1.0, 255);
        self.ghost.raise();
        true
    }

    /// Puts the ghost so its grab point stays under the pointer `(cx, cy)`
    /// (client px). `scale` and `alpha` are used by the rebound.
    fn place_ghost(&mut self, cx: f32, cy: f32, scale: f32, alpha: u8) {
        if self.ghost_w <= 0 || self.ghost_h <= 0 {
            return;
        }
        let sx = self.win_rect.left as f32 + cx;
        let sy = self.win_rect.top as f32 + cy;
        let gx = (sx - self.ghost_off_x * scale).round() as i32;
        let gy = (sy - self.ghost_off_y * scale).round() as i32;
        let w = (self.ghost_w as f32 * scale).round().max(1.0) as i32;
        let h = (self.ghost_h as f32 * scale).round().max(1.0) as i32;
        self.ghost.present(gx, gy, w, h, alpha);
    }

    /// Hides the drag ghost and stops any rebound.
    fn hide_ghost(&mut self) {
        self.ghost.hide();
        self.rebound = None;
    }

    /// Recomputes the card under the pointer while a drag is active and
    /// updates the valid / invalid highlight. Returns true on a change.
    fn update_drag_target(&mut self, x: i32, y: i32) -> bool {
        let Some(drag_id) = self.drag.as_ref().map(|d| d.id.clone()) else {
            return false;
        };
        let hovered = self.hit_test(x, y).and_then(|h| match h.act {
            Act::Card(id) if id != drag_id => Some(id),
            _ => None,
        });
        let valid = hovered
            .as_ref()
            .filter(|id| self.can_merge(&drag_id, id))
            .cloned();
        let invalid = hovered.filter(|id| !self.can_merge(&drag_id, id));
        let mut changed = false;
        if valid != self.drop_target_id {
            self.drop_target_id = valid;
            changed = true;
        }
        if invalid != self.drag_invalid_id {
            self.drag_invalid_id = invalid;
            changed = true;
        }
        changed
    }

    /// True when the shelf is at rest behind a card drag, so a highlight
    /// change or pulse frame can repaint just the touched cards.
    fn can_drag_partial(&self) -> bool {
        if !self.open
            || self.closing
            || self.settings_open
            || self.edge_trans.is_some()
            || self.lang_open
            || !self.intro_done
        {
            return false;
        }
        if !self.open_s.at_target()
            || !self.pinned_s.at_target()
            || !self.seg_thumb.at_target()
            || !self.drag_glow_s.at_target()
            || !self.drag_cue_s.at_target()
        {
            return false;
        }
        if self.content_alpha < 0.999
            || self.preview_id.is_some()
            || self.preview_closing
            || (self.scroll - self.scroll_vis).abs() > 0.01
            || (self.preview_scroll - self.preview_scroll_vis).abs() > 0.01
            || (self.settings_scroll - self.settings_scroll_vis).abs() > 0.01
            || (self.lang_scroll - self.lang_scroll_vis).abs() > 0.01
        {
            return false;
        }
        if self.frame_due
            || self.render_pending
            || self.transition_pending
            || self.puff.is_some()
            || self.rebound.is_some()
            || self.ext_drag
            || self.drop_accept_at > 0.0
            || self.drag_opened
            || self.clear_confirm
            || self.menu_open
        {
            return false;
        }
        let now = anim::now();
        if self.copied_at > 0.0 && now - self.copied_at < COPY_ANIM_SECS {
            return false;
        }
        if self.enter_id.is_some() && now - self.enter_at < 0.4 {
            return false;
        }
        if !self.toasts.is_empty() && self.toasts.iter().any(|t| now - t.at < 3.4) {
            return false;
        }
        true
    }

    /// Smallest client rectangle (clipped to the window) covering the cards
    /// with the given ids, padded by `pad` pixels for rings and glows.
    fn ids_rect(&self, ids: &[String], pad: i32) -> Option<RECT> {
        let mut out: Option<RECT> = None;
        for id in ids {
            let b = self.id_hot_box(id);
            if b.right <= b.left || b.bottom <= b.top {
                continue;
            }
            let p = RECT {
                left: (b.left - pad).max(0),
                top: (b.top - pad).max(0),
                right: (b.right + pad).min(self.bb_w),
                bottom: (b.bottom + pad).min(self.bb_h),
            };
            out = Some(match out {
                Some(o) => RECT {
                    left: o.left.min(p.left),
                    top: o.top.min(p.top),
                    right: o.right.max(p.right),
                    bottom: o.bottom.max(p.bottom),
                },
                None => p,
            });
        }
        out.filter(|r| r.right > r.left && r.bottom > r.top)
    }

    /// -1 / +1 when a dragged card is in the auto-scroll zone near the start
    /// or the end of the list (top / bottom, or left / right in the top dock).
    fn drag_edge_dir(&self, x: i32, y: i32) -> f64 {
        if !self.dragging_card() || self.max_scroll <= 0 {
            return 0.0;
        }
        let bx = (x - self.hit_dx) as f32;
        let by = (y - self.hit_dy) as f32;
        if bx < 0.0 || by < 0.0 || bx > self.blade_w || by > self.blade_h {
            return 0.0;
        }
        let zone = (56.0 * self.scale) as f32;
        if self.is_top() {
            if bx < zone {
                -1.0
            } else if bx > self.blade_w - zone {
                1.0
            } else {
                0.0
            }
        } else if by < self.list_top as f32 + zone {
            -1.0
        } else if by > self.list_bottom as f32 - zone {
            1.0
        } else {
            0.0
        }
    }

    /// True when the shelf behind a merge puff is at rest, so each puff frame
    /// can repaint only the card area instead of the whole shelf.
    fn can_puff_partial(&self) -> bool {
        self.open
            && !self.closing
            && self.edge_trans.is_none()
            && self.open_s.at_target()
            && self.content_alpha >= 0.999
            && !self.settings_open
            && self.preview_id.is_none()
            && !self.lang_open
            && !self.ext_drag
            && !self.drag_opened
            && !(self.drop_accept_at > 0.0)
    }

    /// Client rectangle (for partial repaint) covered by a merge puff.
    fn puff_rect(&self, pf: &Puff) -> RECT {
        let half = pf.size * 1.14 + 24.0;
        let x0 = (pf.x - half).max(0.0).floor() as i32;
        let y0 = (pf.y - half).max(0.0).floor() as i32;
        let x1 = (pf.x + half).min(self.blade_w).ceil() as i32;
        let y1 = (pf.y + half).min(self.blade_h).ceil() as i32;
        RECT {
            left: self.hit_dx + x0,
            top: self.hit_dy + y0,
            right: self.hit_dx + x1.max(x0 + 1).min(self.bb_w - self.hit_dx),
            bottom: self.hit_dy + y1.max(y0 + 1).min(self.bb_h - self.hit_dy),
        }
    }

    /// Copies the clean shelf (currently in the backbuffer, no cloud drawn)
    /// into the snap bitmap so the cloud frames can restore it in one BitBlt.
    fn capture_puff_bg(&mut self) {
        self.puff_bg_valid = false;
        if !self.ensure_snap() {
            return;
        }
        let ok = unsafe {
            BitBlt(
                self.snap_dc,
                0,
                0,
                self.snap_w,
                self.snap_h,
                self.bb_dc,
                self.hit_dx,
                self.hit_dy,
                SRCCOPY,
            ) != 0
        };
        self.puff_bg_valid = ok;
    }

    /// One frame of the merge cloud. Restores the clean shelf under the
    /// cloud (and the merged card while its flash runs) from the snapshot
    /// with one BitBlt, redraws that one card live, then draws the cloud.
    /// When the cloud has ended it simply erases it.
    fn render_puff_frame(&mut self, pf: &Puff) {
        let now = anim::now();
        let active = self.puff.is_some();
        let flash = active
            && self.enter_at > 0.0
            && now >= self.enter_at
            && now - self.enter_at < 0.32;
        let usable = self.can_puff_partial()
            && self.puff_bg_valid
            && !self.snap_dc.is_null()
            && (active || !flash);
        if !usable {
            self.snap_valid = false;
            let r = self.puff_rect(pf);
            if self.can_puff_partial() {
                self.render_partial(r);
            } else {
                self.render_now();
            }
            if !active {
                self.puff_bg_valid = false;
            }
            return;
        }
        // Client rect to restore and repaint: the cloud area, plus the
        // merged card while its fresh-capture flash fades out.
        let mut u = self.puff_rect(pf);
        let mut card: Option<(String, RECT)> = None;
        if flash {
            if let Some(cid) = self.enter_id.clone() {
                if let Some(h) = self
                    .hot
                    .iter()
                    .rev()
                    .find(|h| matches!(&h.act, Act::Card(id) if id == &cid))
                {
                    let r = h.rect;
                    let cr = RECT {
                        left: r.left + self.hit_dx,
                        top: r.top + self.hit_dy,
                        right: r.right + self.hit_dx,
                        bottom: r.bottom + self.hit_dy,
                    };
                    u = RECT {
                        left: u.left.min(cr.left),
                        top: u.top.min(cr.top),
                        right: u.right.max(cr.right),
                        bottom: u.bottom.max(cr.bottom),
                    };
                    card = Some((cid, r));
                }
            }
        }
        // The snapshot only covers the blade area.
        let bx1 = (self.hit_dx + self.blade_w.round() as i32).max(self.hit_dx);
        let by1 = (self.hit_dy + self.blade_h.round() as i32).max(self.hit_dy);
        let u = RECT {
            left: u.left.clamp(self.hit_dx, bx1),
            top: u.top.clamp(self.hit_dy, by1),
            right: u.right.clamp(self.hit_dx, bx1),
            bottom: u.bottom.clamp(self.hit_dy, by1),
        };
        let uw = u.right - u.left;
        let uh = u.bottom - u.top;
        if uw <= 0 || uh <= 0 {
            return;
        }
        unsafe {
            BitBlt(
                self.bb_dc,
                u.left,
                u.top,
                uw,
                uh,
                self.snap_dc,
                u.left - self.hit_dx,
                u.top - self.hit_dy,
                SRCCOPY,
            );
        }
        if active {
            let g = gfx::Gfx::new(self.bb_dc);
            g.set_base(self.hit_dx as f32, self.hit_dy as f32);
            let st = g.save_state();
            g.clip_rect(
                (u.left - self.hit_dx) as f32,
                (u.top - self.hit_dy) as f32,
                uw as f32,
                uh as f32,
            );
            if let Some((cid, r)) = &card {
                let mut scratch: Vec<Hot> = Vec::new();
                ui::draw_card(
                    self,
                    &g,
                    &mut scratch,
                    cid,
                    r.left as f32,
                    r.top as f32,
                    (r.right - r.left) as f32,
                    (r.bottom - r.top) as f32,
                );
            }
            ui::draw_puffs(self, &g);
            g.restore_state(st);
            drop(g);
        } else {
            self.puff_bg_valid = false;
        }
        self.snap_valid = false;
        self.last_draw = now;
        unsafe {
            InvalidateRect(self.hwnd, &u, 0);
        }
    }

    /// Starts the ghost flying from the drop point `(cx, cy)` (client px) back
    /// into the slot where the dragged card lives.
    fn start_rebound(&mut self, cx: i32, cy: i32, now: f64) {
        if self.ghost_w <= 0 || self.ghost_h <= 0 || !self.ghost.is_shown() {
            self.hide_ghost();
            return;
        }
        let (rx, ry, rw, rh) = self.ghost_card;
        let ox = self.win_rect.left as f32 + self.hit_dx as f32;
        let oy = self.win_rect.top as f32 + self.hit_dy as f32;
        let to_cx = ox + rx + rw / 2.0;
        let to_cy = oy + ry + rh / 2.0;
        let from_left = self.win_rect.left as f32 + cx as f32 - self.ghost_off_x;
        let from_top = self.win_rect.top as f32 + cy as f32 - self.ghost_off_y;
        let from_w = self.ghost_w as f32;
        let from_h = self.ghost_h as f32;
        let k = 0.45;
        self.rebound = Some(Rebound {
            at: now,
            from_cx: from_left + from_w / 2.0,
            from_cy: from_top + from_h / 2.0,
            from_w,
            from_h,
            to_cx,
            to_cy,
            to_w: from_w * k,
            to_h: from_h * k,
        });
    }

    /// Copies one file of a stack and starts the copy feedback animation.
    fn copy_one_path(&mut self, item_id: &str, idx: usize, path: &str) {
        let kind = Kind::Files {
            paths: vec![path.to_string()],
        };
        if clipboard::write_clipboard(&kind, false, None) {
            self.last_seq = clipboard::sequence_number();
            self.last_key = kind.content_key();
            self.last_captured_at = now_ms();
            self.copied_id = Some(item_id.to_string());
            self.copied_sub = Some(idx);
            self.copied_until = now_ms() + 1150;
            self.copied_at = anim::now();
            self.copied_fmt = None;
            sound::play(sound::Snd::Tap);
            self.kick_anim();
        }
        // Repaint only the flyout from the cached body when possible; the
        // press / check animation then runs on cheap flyout-only frames.
        if self.preview_copy_anim() && self.can_preview_partial() {
            self.render_preview_partial();
        } else {
            self.render_now();
        }
    }

    fn apply_clear(&mut self) {
        self.store.clear();
        self.thumbs.clear();
        self.file_meta_cache.borrow_mut().clear();
        self.thumb_fail.clear();
        self.clear_confirm = false;
        self.hover_id = None;
        self.hover_act = None;
        if self.preview_id.is_some() {
            self.preview_id = None;
            self.preview_closing = false;
            self.preview_in_at = 0.0;
            self.preview_out_at = 0.0;
            self.preview_swap_at = 0.0;
            self.reposition();
        }
        self.render_now();
    }

    // ------------------------------------------------------------------
    // Menus
    // ------------------------------------------------------------------

    unsafe fn popup_menu(&mut self, menu: *mut c_void, x: i32, y: i32, flags: u32) -> u32 {
        self.menu_open = true;
        let fg_before = GetForegroundWindow();
        if fg_before != self.hwnd {
            SetForegroundWindow(self.hwnd);
        }
        let cmd = TrackPopupMenu(menu, flags | TPM_RETURNCMD | TPM_RIGHTBUTTON, x, y, 0, self.hwnd, std::ptr::null());
        PostMessageW(self.hwnd, WM_NULL, 0, 0);
        if GetForegroundWindow() == self.hwnd && fg_before != self.hwnd && !fg_before.is_null() {
            SetForegroundWindow(fg_before);
        }
        self.menu_open = false;
        DestroyMenu(menu);
        cmd as u32
    }

    fn apply_language(&mut self) {
        self.i18n = I18n::load(&self.settings.language);
        self.settings.save(&self.store.dir);
        self.render_now();
    }

    // ------------------------------------------------------------------
    // Settings
    // ------------------------------------------------------------------

    pub fn apply_login(&mut self, enable: bool) -> bool {
        let ok = set_launch_at_login(enable);
        if enable && !ok {
            self.settings.launch_at_login = false;
            self.settings.save(&self.store.dir);
        }
        ok
    }

    fn toggle_state(&self, key: &'static str) -> bool {
        match key {
            "launchAtLogin" => self.settings.launch_at_login,
            "hoverActivation" => self.settings.hover_activation,
            "soundEffects" => self.settings.sound_effects,
            "suppressInFullscreen" => self.settings.suppress_in_fullscreen,
            "clearUnpinnedOnRestart" => self.settings.clear_unpinned_on_restart,
            "movePastedToTop" => self.settings.move_pasted_to_top,
            "showCopyIndicator" => self.settings.show_copy_indicator,
            _ => false,
        }
    }

    fn toggle_setting(&mut self, key: &'static str) {
        let old = self.toggle_state(key);
        match key {
            "launchAtLogin" => {
                let next = !old;
                self.settings.launch_at_login = next;
                if next && !set_launch_at_login(true) {
                    self.settings.launch_at_login = false;
                    let msg = self.i18n.t("toast.launchBlockedByWindows");
                    self.toast(msg, true);
                }
            }
            "hoverActivation" => {
                self.settings.hover_activation = !old;
                self.settings.suppress_in_fullscreen = self.settings.hover_activation;
                self.hover_start = 0;
            }
            "soundEffects" => {
                self.settings.sound_effects = !old;
                sound::set_enabled(self.settings.sound_effects);
                let on = self.settings.sound_effects;
                let sp = self
                    .toggles
                    .entry(key.to_string())
                    .or_insert_with(|| Spring::cfg(if old { 1.0 } else { 0.0 }, 520.0, 32.0, 0.5));
                sp.set_target(if on { 1.0 } else { 0.0 });
                if self.settings.reduce_motion {
                    sp.snap(if on { 1.0 } else { 0.0 });
                }
                if on {
                    sound::play(sound::Snd::Toggle(true));
                }
                self.settings.save(&self.store.dir);
                self.kick_anim();
                self.render_now();
                return;
            }
            "suppressInFullscreen" => {
                self.settings.suppress_in_fullscreen = !old;
            }
            "clearUnpinnedOnRestart" => {
                self.settings.clear_unpinned_on_restart = !old;
            }
            "movePastedToTop" => {
                self.settings.move_pasted_to_top = !old;
            }
            "showCopyIndicator" => {
                self.settings.show_copy_indicator = !old;
                if self.settings.show_copy_indicator {
                    self.trigger_copy_flare();
                }
            }
            _ => {}
        }
        let now_on = self.toggle_state(key);
        let sp = self
            .toggles
            .entry(key.to_string())
            .or_insert_with(|| Spring::cfg(if old { 1.0 } else { 0.0 }, 520.0, 32.0, 0.5));
        sp.set_target(if now_on { 1.0 } else { 0.0 });
        if self.settings.reduce_motion {
            sp.snap(if now_on { 1.0 } else { 0.0 });
        }
        self.settings.save(&self.store.dir);
        sound::play(sound::Snd::Toggle(now_on));
        self.kick_anim();
        self.render_now();
    }

    fn set_choice(&mut self, group: &'static str, value: &str) {
        self.stay_until = now_ms() + 1750;
        match group {
            "pos" => {
                self.start_edge_transition(value);
                return;
            }
            "autoDelete" => {
                self.settings.auto_delete_hours = value.parse::<i32>().unwrap_or(0);
                self.update_store_policy();
                self.store.prune();
                self.store.save();
                self.settings.save(&self.store.dir);
                self.thumbs.clear();
                self.file_meta_cache.borrow_mut().clear();
                sound::play(sound::Snd::Tap);
                self.render_now();
                return;
            }
            "panelHeight" => {
                self.settings.panel_height = value.parse::<f64>().unwrap_or(0.5);
                self.settings.sanitize();
                self.settings.save(&self.store.dir);
                self.reposition();
                sound::play(sound::Snd::Tap);
                self.render_now();
                return;
            }
            "capacity" => {
                self.settings.history_limit = value.parse::<i32>().unwrap_or(250);
                self.settings.sanitize();
                self.update_store_policy();
                self.store.prune();
                self.store.save();
                self.thumbs.clear();
                self.file_meta_cache.borrow_mut().clear();
            }
            "fontSize" => {
                self.settings.font_size_scale = value.parse::<f64>().unwrap_or(1.0);
                self.settings.sanitize();
            }
            "copyStyle" => {
                let st = if value == "check" { "check" } else { "copy" };
                self.settings.copy_indicator_style = st.to_string();
                self.settings.save(&self.store.dir);
                self.trigger_copy_flare();
                sound::play(sound::Snd::Tap);
                self.render_now();
                return;
            }
            _ => return,
        }
        self.settings.save(&self.store.dir);
        sound::play(sound::Snd::Tap);
        self.render_now();
    }

    pub fn update_slider(&mut self, id: SliderId, frac: f64) {
        let f = frac.clamp(0.0, 1.0);
        match id {
            SliderId::HoverDelay => {
                self.settings.hover_open_delay = ((f * 1000.0 / 50.0).round() as i32) * 50;
            }
            SliderId::VerticalOffset => {
                self.settings.vertical_offset = (f * 100.0).round() / 100.0;
            }
        }
        self.settings.sanitize();
        self.update_store_policy();
        self.stay_until = now_ms() + 1750;
        let key = id as u8;
        let dragging = self.drag_slider == Some(id);
        let detent = (f * 27.0).round() as i32;
        let mut tick = false;
        let ent = self.sliders.entry(key).or_insert_with(|| SliderAnim {
            head: Spring::response(f, 0.28),
            speed: Spring::cfg(0.0, 900.0, 70.0, 1.0),
            last_x: f,
            detent,
        });
        if dragging {
            ent.head.snap(f);
            ent.last_x = f;
        } else {
            ent.head.set_target(f);
        }
        if ent.detent != detent {
            ent.detent = detent;
            tick = true;
        }
        if matches!(id, SliderId::VerticalOffset) {
            self.reposition();
        }
        if tick {
            sound::play(sound::Snd::Dial);
        }
        self.kick_anim();
        self.render_now();
    }

    fn finish_slider_change(&mut self) {
        self.settings.sanitize();
        self.settings.save(&self.store.dir);
        self.store.prune();
        self.store.save();
        self.thumbs.clear();
        self.file_meta_cache.borrow_mut().clear();
        self.hover_opened = true;
        self.leave_start = 0;
        self.stay_until = now_ms() + 1750;
        self.reposition();
        self.kick_anim();
        self.render_now();
    }

    fn apply_slider_preset(&mut self, id: SliderId, value: &'static str) {
        let frac = match id {
            SliderId::HoverDelay => value.parse::<f64>().unwrap_or(0.0) / 1000.0,
            SliderId::VerticalOffset => value.parse::<f64>().unwrap_or(0.5),
        };
        self.update_slider(id, frac);
        self.finish_slider_change();
        sound::play(sound::Snd::Dial);
    }

    // ------------------------------------------------------------------
    // Mouse / hit testing
    // ------------------------------------------------------------------

    fn hit_test(&self, x: i32, y: i32) -> Option<Hot> {
        let x = x - self.hit_dx;
        let y = y - self.hit_dy;
        for h in self.hot.iter().rev() {
            let r = h.rect;
            if x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                let is_card = matches!(
                    h.act,
                    Act::Card(_)
                        | Act::PinBtn(_)
                        | Act::DeleteBtn(_)
                        | Act::PreviewBtn(_)
                );
                if is_card && (y < self.list_top || y >= self.list_bottom) {
                    continue;
                }
                return Some(h.clone());
            }
        }
        None
    }

    fn cursor_for(&self, act: &Option<Act>) -> *mut c_void {
        if matches!(act, Some(Act::FocusSearch)) && !self.hcur_ibeam.is_null() {
            return self.hcur_ibeam;
        }
        if act.as_ref().map(|a| self.copy_locked(a)).unwrap_or(false) {
            return self.hcur_arrow;
        }
        let hand = matches!(
            act,
            Some(Act::Card(_))
                | Some(Act::PinBtn(_))
                | Some(Act::DeleteBtn(_))
                | Some(Act::PreviewBtn(_))
                | Some(Act::PreviewClose)
                | Some(Act::PreviewFormat(_))
                | Some(Act::PreviewFile(_, _))
                | Some(Act::PreviewCopy(_, _))
                | Some(Act::DismissToast(_))
                | Some(Act::Filter(_))
                | Some(Act::FocusSearch)
                | Some(Act::ClearQuery)
                | Some(Act::ToggleSettings)
                | Some(Act::TogglePinned)
                | Some(Act::ClearBtn)
                | Some(Act::LanguageMenu)
                | Some(Act::LangPick(_))
                | Some(Act::Toggle(_))
                | Some(Act::Pill(_, _))
                | Some(Act::SliderPreset(_, _))
                | Some(Act::Quit)
        );
        if hand && !self.hcur_hand.is_null() {
            self.hcur_hand
        } else {
            self.hcur_arrow
        }
    }

    fn act_hot_rect(&self, act: &Act) -> Option<RECT> {
        self.hot.iter().rev().find(|h| &h.act == act).map(|h| h.rect)
    }

    /// Converts a blade-local hot rect to backbuffer (client) pixels.
    fn client_rect(&self, r: RECT) -> RECT {
        RECT {
            left: r.left + self.hit_dx,
            top: r.top + self.hit_dy,
            right: r.right + self.hit_dx,
            bottom: r.bottom + self.hit_dy,
        }
    }

    /// Client-area box of the card that owns `id` (all of its hot rects).
    fn id_hot_box(&self, id: &str) -> RECT {
        let mut out: Option<RECT> = None;
        for h in &self.hot {
            let mine = match &h.act {
                Act::Card(x)
                | Act::PinBtn(x)
                | Act::DeleteBtn(x)
                | Act::PreviewBtn(x) => x == id,
                _ => false,
            };
            if mine {
                let r = self.client_rect(h.rect);
                out = Some(match out {
                    Some(o) => RECT {
                        left: o.left.min(r.left),
                        top: o.top.min(r.top),
                        right: o.right.max(r.right),
                        bottom: o.bottom.max(r.bottom),
                    },
                    None => r,
                });
            }
        }
        out.unwrap_or(RECT {
            left: 0,
            top: 0,
            right: 0,
            bottom: 0,
        })
    }

    /// True when the shelf is at rest, so a hover change only needs a small
    /// partial repaint instead of a full frame.
    fn can_partial_hover(&self) -> bool {
        if !self.open || self.closing || self.settings_open || self.edge_trans.is_some() {
            return false;
        }
        let now = anim::now();
        if !self.open_s.at_target() || !self.pinned_s.at_target() || !self.seg_thumb.at_target() {
            return false;
        }
        if (self.scroll - self.scroll_vis).abs() > 0.01
            || (self.settings_scroll - self.settings_scroll_vis).abs() > 0.01
            || (self.lang_scroll - self.lang_scroll_vis).abs() > 0.01
        {
            return false;
        }
        if self.drag.is_some()
            || self.drag_slider.is_some()
            || self.ext_drag
            || self.drop_accept_at > 0.0
            || self.drag_over
        {
            return false;
        }
        if self.copied_at > 0.0 && now - self.copied_at < COPY_ANIM_SECS {
            return false;
        }
        if self.preview_id.is_some() || self.preview_closing {
            if self.preview_closing || now < self.preview_in_at + 0.52 {
                return false;
            }
            if self.preview_swap_at > 0.0 && now < self.preview_swap_at + 0.22 {
                return false;
            }
            if (self.preview_scroll - self.preview_scroll_vis).abs() > 0.01 {
                return false;
            }
        }
        if self.frame_due || self.render_pending || self.lang_open || self.clear_confirm {
            return false;
        }
        true
    }

    /// Smallest client rectangle covering everything the old and new hover
    /// states can change: the involved hot rects and any card whose hover
    /// state flips. None means a full frame is needed.
    fn hover_dirty(
        &self,
        old_act: &Option<Act>,
        old_id: &Option<String>,
        new_act: &Option<Act>,
        new_id: &Option<String>,
    ) -> Option<RECT> {
        let mut out: Option<RECT> = None;
        let add = |out: &mut Option<RECT>, r: RECT, pad: i32| {
            let p = RECT {
                left: r.left - pad,
                top: r.top - pad,
                right: r.right + pad,
                bottom: r.bottom + pad,
            };
            *out = Some(match *out {
                Some(o) => RECT {
                    left: o.left.min(p.left),
                    top: o.top.min(p.top),
                    right: o.right.max(p.right),
                    bottom: o.bottom.max(p.bottom),
                },
                None => p,
            });
        };
        for act in [old_act, new_act] {
            let Some(a) = act else { continue };
            // Preview flyout controls (close, file cards, copy, format rows)
            // also have tight hot rects, so hovering them repaints only the
            // touched card or button, not the whole flyout.
            let Some(r) = self.act_hot_rect(a) else {
                return None;
            };
            add(&mut out, self.client_rect(r), 6);
        }
        for id in [old_id, new_id] {
            if let Some(i) = id {
                let b = self.id_hot_box(i);
                if b.right <= b.left || b.bottom <= b.top {
                    return None;
                }
                add(&mut out, b, 4);
            }
        }
        let r = out?;
        let c = RECT {
            left: r.left.max(0),
            top: r.top.max(0),
            right: r.right.min(self.bb_w),
            bottom: r.bottom.min(self.bb_h),
        };
        if c.right > c.left && c.bottom > c.top {
            Some(c)
        } else {
            None
        }
    }

    fn on_mouse_move(&mut self, lparam: LPARAM) {
        if !self.open || self.closing {
            return;
        }
        let x = (lparam & 0xffff) as i16 as i32;
        let y = ((lparam >> 16) & 0xffff) as i16 as i32;
        if self.clear_confirm {
            let on_clear = self
                .hit_test(x, y)
                .map(|h| matches!(h.act, Act::ClearBtn))
                .unwrap_or(false);
            if !on_clear {
                self.clear_confirm = false;
                self.render_now();
            }
        }
        if self.drag.is_some() {
            let mut drag_id = String::new();
            let mut moved = false;
            let mut just_moved = false;
            let mut start_x = 0;
            let mut start_y = 0;
            if let Some(d) = self.drag.as_mut() {
                let was_moved = d.moved;
                let now_moved = was_moved || (x - d.start_x).abs() > 4 || (y - d.start_y).abs() > 4;
                d.x = x;
                d.y = y;
                drag_id = d.id.clone();
                moved = now_moved;
                just_moved = now_moved && !was_moved;
                start_x = d.start_x;
                start_y = d.start_y;
            }
            if just_moved {
                // Lift the card: drop the hover actions, dim the card in the
                // shelf and build the ghost that follows the pointer.
                self.hover_id = None;
                self.hover_act = None;
                self.clear_confirm = false;
                self.begin_ghost(&drag_id, start_x, start_y, x, y);
                if let Some(d) = self.drag.as_mut() {
                    d.moved = true;
                }
                moved = true;
            }
            if moved {
                let old_valid = self.drop_target_id.clone();
                let old_invalid = self.drag_invalid_id.clone();
                let changed = self.update_drag_target(x, y);
                self.place_ghost(x as f32, y as f32, 1.0, 255);
                if self.drag_edge_dir(x, y) != 0.0 {
                    self.kick_anim();
                }
                unsafe {
                    SetCursor(self.hcur_grab);
                }
                if just_moved {
                    // First frame of the drag: hide the source card and drop
                    // the hover actions behind the ghost right away.
                    self.snap_valid = false;
                    self.render_now();
                } else if changed {
                    // Only the old and the new highlight cards change: repaint
                    // those strips instead of the whole shelf so fast drags
                    // over many cards stay smooth.
                    let mut ids: Vec<String> = Vec::new();
                    for id in [
                        old_valid,
                        old_invalid,
                        self.drop_target_id.clone(),
                        self.drag_invalid_id.clone(),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        if !ids.contains(&id) {
                            ids.push(id);
                        }
                    }
                    if self.can_drag_partial() {
                        match self.ids_rect(&ids, 10) {
                            Some(r) => self.render_partial(r),
                            None => self.request_frame(),
                        }
                    } else {
                        self.request_frame();
                    }
                }
            }
            return;
        }
        if self.ext_drag || self.drag_opened || self.drop_accept_at > 0.0 {
            // A drag from another app owns the cursor: the drop overlay
            // covers the shelf, so hover changes must not repaint cards.
            return;
        }
        let hit = self.hit_test(x, y);
        let new_act = hit.as_ref().map(|h| h.act.clone());
        let new_id = new_act.as_ref().and_then(|a| match a {
            Act::Card(id)
            | Act::PinBtn(id)
            | Act::DeleteBtn(id)
            | Act::PreviewBtn(id) => Some(id.clone()),
            _ => None,
        });
        if new_act != self.hover_act || new_id != self.hover_id {
            let old_act = self.hover_act.clone();
            let old_id = self.hover_id.clone();
            let partial = if self.can_partial_hover() {
                self.hover_dirty(&old_act, &old_id, &new_act, &new_id)
            } else {
                None
            };
            self.hover_act = new_act.clone();
            self.hover_id = new_id.clone();
            match partial {
                Some(r) => {
                    // Hover inside the preview flyout: repaint only the flyout.
                    if self.preview_id.is_some()
                        && !self.preview_closing
                        && self.is_outside_blade(r)
                    {
                        self.render_preview_area(r);
                    } else {
                        self.render_partial(r);
                    }
                }
                None => self.request_frame(),
            }
        }
        unsafe {
            SetCursor(self.cursor_for(&new_act));
        }
        // Slider drag
        if let Some(id) = self.drag_slider {
            if let Some(h) = self.hot.iter().rev().find(|h| h.act == Act::Slider(id)) {
                let r = h.rect;
                let frac = (((x - self.hit_dx) - r.left) as f64) / ((r.right - r.left).max(1) as f64);
                self.update_slider(id, frac);
            }
        }
    }

    fn on_lbutton_down(&mut self, lparam: LPARAM) {
        if !self.open || self.closing {
            return;
        }
        let x = (lparam & 0xffff) as i16 as i32;
        let y = ((lparam >> 16) & 0xffff) as i16 as i32;
        let hit = self.hit_test(x, y);
        if let Some(h) = &hit {
            if self.copy_locked(&h.act) {
                self.pressed = None;
                return;
            }
        }
        if self.clear_confirm && !matches!(hit.as_ref().map(|h| &h.act), Some(Act::ClearBtn)) {
            self.clear_confirm = false;
                self.render_now();
        }
        // Open dropdown / popup menus capture clicks first.
        if self.lang_open {
            let keep = matches!(
                hit.as_ref().map(|h| &h.act),
                Some(Act::LangPick(_)) | Some(Act::LanguageMenu)
            );
            if !keep {
                self.lang_open = false;
                self.pressed = None;
                sound::play(sound::Snd::Tap);
                self.render_now();
                return;
            }
        }
        // Clicking outside any control menu closes an open preview.
        let Some(hit) = hit else {
            self.pressed = None;
            if self.preview_id.is_some() && !self.preview_closing {
                self.close_preview();
                self.leave_start = 0;
            }
            return;
        };
        match &hit.act {
            Act::FocusSearch => {
                self.begin_search();
                self.place_search_caret((x - self.hit_dx) as f32);
            }
            Act::Slider(id) => {
                self.drag_slider = Some(*id);
                let r = hit.rect;
                let frac = (((x - self.hit_dx) - r.left) as f64) / ((r.right - r.left).max(1) as f64);
                self.update_slider(*id, frac);
                if let Some(sa) = self.sliders.get_mut(&(*id as u8)) {
                    sa.head.snap(frac.clamp(0.0, 1.0));
                    sa.last_x = sa.head.x;
                }
                unsafe {
                    SetCapture(self.hwnd);
                }
            }
            Act::Card(id) => {
                self.pressed = Some(hit.act.clone());
                if !(self.preview_id.is_some() && !self.preview_closing) {
                    self.drop_target_id = None;
                    self.drag_invalid_id = None;
                    self.hide_ghost();
                    self.drag = Some(Drag {
                        id: id.clone(),
                        start_x: x,
                        start_y: y,
                        x,
                        y,
                        moved: false,
                    });
                    // Keep the mouse stream while dragging so a release over
                    // another card (or outside the shelf) always ends the drag.
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                }
            }
            _ => {
                self.pressed = Some(hit.act);
            }
        }
    }

    fn on_lbutton_up(&mut self, lparam: LPARAM) {
        if self.drag_slider.is_some() {
            self.drag_slider = None;
            unsafe {
                if GetCapture() == self.hwnd {
                    ReleaseCapture();
                }
            }
            self.finish_slider_change();
            return;
        }
        let x = (lparam & 0xffff) as i16 as i32;
        let y = ((lparam >> 16) & 0xffff) as i16 as i32;
        // Hand a moved drag to `finish_drag` with `self.drag` still set: it
        // takes the drag state and merges the source card into the target.
        if self.drag.as_ref().map(|d| d.moved).unwrap_or(false) {
            self.pressed = None;
            self.release_capture();
            self.finish_drag(x, y);
            let act = self.hit_test(x, y).map(|h| h.act);
            unsafe {
                SetCursor(self.cursor_for(&act));
            }
            return;
        }
        self.drag = None;
        self.release_capture();
        let pressed = self.pressed.take();
        let Some(pressed) = pressed else { return };
        let Some(hit) = self.hit_test(x, y) else { return };
        if hit.act == pressed {
            self.perform(hit.act);
        }
    }

    fn on_wheel(&mut self, wparam: WPARAM) {
        let delta = ((wparam >> 16) & 0xffff) as i16 as i32;
        self.on_wheel_delta(delta, false);
    }

    fn on_wheel_delta(&mut self, delta: i32, horizontal: bool) {
        if !self.open || self.closing || delta == 0 {
            return;
        }
        let top = self.is_top();
        if horizontal && !top {
            return;
        }
        // A right tilt (positive horizontal delta) scrolls the dock to the right,
        // which moves the content left, the same as a negative vertical delta.
        let d = if horizontal { -delta } else { delta };
        // 64 px per vertical notch and 28 px per horizontal notch. Fractional
        // pixel targets keep high-resolution wheels and touchpads smooth.
        let per_notch = if horizontal { 28.0 } else { 64.0 };
        let dy = d as f64 / 120.0 * per_notch * self.scale;
        // The preview flyout scrolls first when the cursor is over it.
        if self.preview_id.is_some()
            && !self.preview_closing
            && self.preview_max_scroll > 0
            && !self.lang_open
            && !self.settings_open
        {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut pt);
            }
            let r = self.preview_screen_rect;
            if pt.x >= r.left && pt.x <= r.right && pt.y >= r.top && pt.y <= r.bottom {
                let before = self.preview_scroll;
                self.preview_scroll =
                    (self.preview_scroll - dy).clamp(0.0, self.preview_max_scroll as f64);
                if (self.preview_scroll - before).abs() < 0.0001 {
                    return;
                }
                if self.settings.reduce_motion {
                    self.preview_scroll_vis = self.preview_scroll;
                    self.render_now();
                } else {
                    // Move most of the way at once so the wheel feels direct;
                    // the timer eases the small remainder. The frame repaints
                    // only the flyout (cached body), not the whole shelf.
                    self.preview_scroll_vis += (self.preview_scroll - self.preview_scroll_vis) * 0.90;
                    self.preview_frame_due = true;
                    if !self.anim_on {
                        self.kick_anim();
                    }
                }
                return;
            }
        }
        let which = if self.lang_open {
            0u8
        } else if self.settings_open {
            1u8
        } else {
            2u8
        };
        let (before, max) = match which {
            0 => (self.lang_scroll, self.lang_max_scroll),
            1 => (self.settings_scroll, self.settings_max_scroll),
            _ => (self.scroll, self.max_scroll),
        };
        let next = (before - dy).clamp(0.0, max.max(0) as f64);
        if (next - before).abs() < 0.0001 {
            return;
        }
        match which {
            0 => self.lang_scroll = next,
            1 => self.settings_scroll = next,
            _ => self.scroll = next,
        }
        if self.settings.reduce_motion {
            self.scroll_vis = self.scroll;
            self.settings_scroll_vis = self.settings_scroll;
            self.lang_scroll_vis = self.lang_scroll;
            self.preview_scroll_vis = self.preview_scroll;
            self.render_now();
        } else {
            // Move most of the way at once so the wheel feels direct; the
            // timer eases the small remainder and draws the frame.
            let vis = match which {
                0 => &mut self.lang_scroll_vis,
                1 => &mut self.settings_scroll_vis,
                _ => &mut self.scroll_vis,
            };
            *vis += (next - *vis) * 0.90;
            self.request_frame();
        }
    }

    fn on_dropfiles(&mut self, hdrop: HDROP) {
        unsafe {
            let count = DragQueryFileW(hdrop, u32::MAX, std::ptr::null_mut(), 0);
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
                    paths.push(String::from_utf16_lossy(&buf));
                }
            }
            DragFinish(hdrop);
            let nowf = anim::now();
            self.ext_drag = false;
            self.drag_lost_at = None;
            self.drag_over = false;
            self.drag_catch_since = None;
            self.drag_step = 0;
            if self.settings.reduce_motion {
                self.drag_cue_s.snap(0.0);
            } else {
                self.drag_cue_s.set_target(0.0);
            }
            self.drop_accept_at = nowf;
            self.drag_hold_until = 0.0;
            self.kick_anim();
            if !paths.is_empty() {
                let data = Kind::Files { paths };
                self.last_key = data.content_key();
                self.last_captured_at = now_ms();
                if self.store.add(data, None) {
                    self.thumbs.clear();
                    self.file_meta_cache.borrow_mut().clear();
                    if let Some(top) = self.store.items.first() {
                        self.enter_id = Some(top.id.clone());
                    }
                    self.enter_at = nowf;
                    if self.open {
                        self.scroll = 0.0;
                        self.kick_anim();
                        self.stay_until = now_ms() + 800;
                        self.hover_opened = true;
                        self.leave_start = 0;
                        self.render_now();
                    }
                }
            }
            if !self.open {
                self.render_now();
            }
        }
    }

    fn pin_action(&mut self, id: &str) {
        self.store.toggle_pin(id);
        let now_pinned = self
            .store
            .items
            .iter()
            .find(|it| it.id == id)
            .map(|it| it.pinned)
            .unwrap_or(false);
        sound::play(sound::Snd::Toggle(now_pinned));
        self.pin_glow_at = anim::now();
        self.pin_glow_kind = if now_pinned { 1 } else { -1 };
        self.copied_id = None;
        self.copied_sub = None;
        self.copied_at = 0.0;
        self.copied_fmt = None;
        self.kick_anim();
        self.render_now();
    }

    fn delete_action(&mut self, id: &str) {
        self.store.delete(id);
        if self.hover_id.as_deref() == Some(id) {
            self.hover_id = None;
        }
        self.thumbs.remove(id);
        if self.preview_id.as_deref() == Some(id) {
            self.preview_id = None;
            self.preview_closing = false;
            self.preview_in_at = 0.0;
            self.preview_out_at = 0.0;
            self.preview_swap_at = 0.0;
            self.reposition();
        }
        sound::play(sound::Snd::Delete);
        self.kick_anim();
        self.render_now();
    }

    fn copy_feedback(&mut self, id: &str) {
        self.copied_id = Some(id.to_string());
        self.copied_until = now_ms() + 1150;
        self.copied_sub = None;
        self.copied_at = anim::now();
        self.copied_fmt = None;
        sound::play(sound::Snd::Tap);
        self.kick_anim();
        self.render_now();
    }

    /// True while the copy animation of a card or one file plays. Clicks, pin
    /// and expand on that target are ignored until the animation finishes.
    pub fn copy_locked(&self, act: &Act) -> bool {
        let Some(cid) = self.copied_id.as_deref() else { return false };
        if self.copied_at <= 0.0 {
            return false;
        }
        let el = anim::now() - self.copied_at;
        if el < 0.0 || el >= COPY_ANIM_SECS {
            return false;
        }
        match act {
            Act::Card(id)
            | Act::PinBtn(id)
            | Act::DeleteBtn(id)
            | Act::PreviewBtn(id) => id == cid && self.copied_sub.is_none(),
            Act::PreviewFile(id, i) | Act::PreviewCopy(id, i) => {
                id == cid && (self.copied_sub.is_none() || self.copied_sub == Some(*i))
            }
            _ => false,
        }
    }

    pub fn perform(&mut self, act: Act) {
        if self.copy_locked(&act) {
            return;
        }
        match act {
            Act::Filter(f) => {
                self.filter = f;
                let idx = match self.filter.as_str() {
                    "all" => 0,
                    "text" => 1,
                    "links" => 2,
                    "images" => 3,
                    "files" => 4,
                    _ => 0,
                };
                if self.settings.reduce_motion {
                    self.seg_thumb.snap(idx as f64);
                } else {
                    self.seg_thumb.set_target(idx as f64);
                    self.kick_anim();
                }
                self.scroll = 0.0;
                self.scroll_vis = 0.0;
                self.caret = 0;
                self.clear_confirm = false;
                sound::play(sound::Snd::Tap);
                self.kick_anim();
                self.render_now();
            }
            Act::FocusSearch => self.begin_search(),
            Act::ClearQuery => {
                self.query.clear();
                self.caret = 0;
                if self.search_active {
                    self.caret = 0;
                }
                self.scroll = 0.0;
                self.scroll_vis = 0.0;
                sound::play(sound::Snd::Tap);
                self.kick_anim();
                self.render_now();
            }
            Act::ToggleSettings => {
                self.end_search();
                if self.preview_id.is_some() {
                    self.preview_id = None;
                    self.preview_closing = false;
                    self.preview_in_at = 0.0;
                    self.preview_out_at = 0.0;
                    self.preview_swap_at = 0.0;
                    self.extra_regions.clear();
                }
                self.settings_open = !self.settings_open;
                self.query.clear();
                self.caret = 0;
                self.scroll = 0.0;
                self.clear_confirm = false;
                self.lang_open = false;
                self.lang_scroll = 0.0;
                // One settings page: always open at the top.
                self.settings_scroll = 0.0;
                self.settings_scroll_vis = 0.0;
                self.lang_scroll_vis = self.lang_scroll as f64;
                self.scroll_vis = self.scroll as f64;
                self.reposition();
                sound::play(sound::Snd::Tap);
                self.render_now();
            }
            Act::TogglePinned => {
                self.pinned_open = !self.pinned_open;
                if self.settings.reduce_motion {
                    self.pinned_s.snap(if self.pinned_open { 1.0 } else { 0.0 });
                } else {
                    self.pinned_s.set_target(if self.pinned_open { 1.0 } else { 0.0 });
                    self.kick_anim();
                }
                sound::play(sound::Snd::Expand(self.pinned_open));
                self.render_now();
            }
            Act::Card(id) => {
                if self.preview_id.as_deref() == Some(id.as_str()) && !self.preview_closing {
                    self.close_preview();
                    self.leave_start = 0;
                } else {
                    if self.preview_id.is_some() {
                        self.close_preview();
                    }
                    // A click on the card copies the item, including every
                    // file of a grouped stack.
                    self.copy_item(&id, false);
                    self.copy_feedback(&id);
                }
            }
            Act::PinBtn(id) => self.pin_action(&id),
            Act::DeleteBtn(id) => self.delete_action(&id),
            Act::PreviewBtn(id) => self.open_preview(&id),
            Act::PreviewClose => {
                self.close_preview();
                self.leave_start = 0;
            }
            Act::PreviewFormat(which) => {
                if let Some(id) = self.preview_id.clone() {
                    self.copy_color_variant(&id, which);
                }
            }
            Act::PreviewFile(id, idx) | Act::PreviewCopy(id, idx) => {
                let path = self
                    .store
                    .items
                    .iter()
                    .find(|it| it.id == id)
                    .and_then(|it| match &it.data {
                        Kind::Files { paths } => paths.get(idx).cloned(),
                        _ => None,
                    });
                if let Some(p) = path {
                    self.copy_one_path(&id, idx, &p);
                }
            }
            Act::ClearBtn => {
                if !self.clear_confirm {
                    self.clear_confirm = true;
                    self.lang_open = false;
                    sound::play(sound::Snd::Tap);
                    self.render_now();
                } else {
                    self.apply_clear();
                    sound::play(sound::Snd::Delete);
                }
            }
            Act::LanguageMenu => {
                self.lang_open = !self.lang_open;
                if self.lang_open {
                    self.lang_scroll = 0.0;
                    self.lang_scroll_vis = 0.0;
                    self.clear_confirm = false;
                            }
                sound::play(sound::Snd::Tap);
                self.render_now();
            }
            Act::LangPick(idx) => {
                if idx == 0 {
                    self.settings.language = "system".into();
                } else if let Some(l) = LANGS.get(idx as usize - 1) {
                    self.settings.language = l.code.to_string();
                }
                self.lang_open = false;
                self.lang_scroll = 0.0;
                self.lang_scroll_vis = 0.0;
                sound::play(sound::Snd::Tap);
                self.apply_language();
            }
            Act::Toggle(k) => self.toggle_setting(k),
            Act::Pill(g, v) => {
                if g == "pos" {
                    self.start_edge_transition(&v);
                } else {
                    self.set_choice(g, &v);
                }
            }
            Act::Slider(_) => {}
            Act::SliderPreset(id, v) => self.apply_slider_preset(id, v),
            Act::DismissToast(i) => {
                if (i as usize) < self.toasts.len() {
                    self.toasts.remove(i as usize);
                    self.render_now();
                }
            }
            Act::Quit => self.quit(),
        }
    }

    // ------------------------------------------------------------------
    // Tray and lifecycle
    // ------------------------------------------------------------------

    fn on_tray(&mut self, lparam: LPARAM) {
        let event = (lparam & 0xffff) as u32;
        const WM_LBUTTONUP_M: u32 = 0x0202;
        const WM_LBUTTONDBLCLK_M: u32 = 0x0203;
        const WM_RBUTTONUP_M: u32 = 0x0205;
        if event == WM_LBUTTONUP_M || event == WM_LBUTTONDBLCLK_M {
            let mut pt = POINT { x: 0, y: 0 };
            unsafe {
                GetCursorPos(&mut pt);
            }
            let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
            self.toggle_panel(hmon, false);
        } else if event == WM_RBUTTONUP_M {
            self.show_tray_menu();
        }
    }

    fn show_tray_menu(&mut self) {
        let mut pt = POINT { x: 0, y: 0 };
        unsafe {
            GetCursorPos(&mut pt);
        }
        let menu = unsafe { CreatePopupMenu() };
        if menu.is_null() {
            return;
        }
        let show_label = crate::util::wide(&self.i18n.t("tray.showClipboard"));
        let settings = crate::util::wide(&self.i18n.t("tray.settings"));
        let stick = crate::util::wide(&self.i18n.t("tray.stickTo"));
        let left = crate::util::wide(&self.i18n.t("tray.left"));
        let right = crate::util::wide(&self.i18n.t("tray.right"));
        let top = crate::util::wide(&self.i18n.t("tray.top"));
        let quit = crate::util::wide(&self.i18n.t("tray.quit"));
        let tour = crate::util::wide(&self.i18n.t("tray.tour"));
        let hover_lbl = crate::util::wide(&self.i18n.t("behaviour.hoverActivationTitle"));
        let sub = unsafe { CreatePopupMenu() };
        unsafe {
            let pos = self.settings.stick_position.as_str();
            AppendMenuW(sub, MF_STRING | if pos == "left" { MF_CHECKED } else { 0 }, 4, left.as_ptr());
            AppendMenuW(sub, MF_STRING | if pos == "right" { MF_CHECKED } else { 0 }, 5, right.as_ptr());
            AppendMenuW(sub, MF_STRING | if pos == "top" { MF_CHECKED } else { 0 }, 6, top.as_ptr());
            AppendMenuW(menu, MF_STRING, 1, show_label.as_ptr());
            AppendMenuW(
                menu,
                MF_STRING | if self.settings.hover_activation { MF_CHECKED } else { 0 },
                9,
                hover_lbl.as_ptr(),
            );
            AppendMenuW(menu, MF_STRING, 3, settings.as_ptr());
            AppendMenuW(menu, MF_POPUP, sub as usize, stick.as_ptr());
            AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
            AppendMenuW(menu, MF_STRING, 8, tour.as_ptr());
            AppendMenuW(menu, MF_STRING, 7, quit.as_ptr());
            SetForegroundWindow(self.hwnd);
        }
        let cmd = unsafe { self.popup_menu(menu, pt.x, pt.y, TPM_BOTTOMALIGN | TPM_LEFTALIGN) };
        let mut p = POINT { x: pt.x, y: pt.y };
        unsafe {
            GetCursorPos(&mut p);
        }
        let hmon = unsafe { MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST) };
        match cmd {
            1 => self.toggle_panel(hmon, false),
            3 => self.open_settings(hmon),
            4 => self.start_edge_transition("left"),
            5 => self.start_edge_transition("right"),
            6 => self.start_edge_transition("top"),
            7 => self.quit(),
            8 => {
                onboarding::open(self.hwnd);
            }
            9 => self.toggle_setting("hoverActivation"),
            _ => {}
        }
    }

    pub fn on_display_change(&mut self) {
        let hmon = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) };
        if !hmon.is_null() {
            self.set_monitor(hmon);
        }
        self.reposition();
        self.render_now();
    }

    pub fn on_dpi_changed(&mut self) {
        let hmon = unsafe { MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST) };
        if !hmon.is_null() {
            self.set_monitor(hmon);
        }
        let dpi = unsafe { GetDpiForWindow(self.hwnd) };
        if dpi > 0 {
            self.scale = (dpi as f64 / 96.0).clamp(0.75, 4.0);
        }
        self.reposition();
        self.render_now();
    }

    pub fn quit(&mut self) {
        if self.quitting {
            return;
        }
        self.quitting = true;
        self.end_search();
        self.store.save();
        self.settings.save(&self.store.dir);
        unsafe {
            if self.tray_added {
                let nid = self.tray_nid();
                Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            RemoveClipboardFormatListener(self.hwnd);
            windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(self.hwnd, TIMER_TICK);
            windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(self.hwnd, TIMER_SETTLE);
            windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(self.hwnd, TIMER_CARET);
            if !self.tray_icon.is_null() {
                DestroyIcon(self.tray_icon);
                self.tray_icon = std::ptr::null_mut();
            }
            PostQuitMessage(0);
        }
    }
}

fn self_login_bool(s: &Settings) -> bool {
    s.launch_at_login
}

// ---------------------------------------------------------------------------
// Win32 helpers
// ---------------------------------------------------------------------------

pub fn set_launch_at_login(enable: bool) -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
        KEY_SET_VALUE, REG_SZ,
    };
    let sub = crate::util::wide("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
    let name = crate::util::wide("EdgeDropNative");
    let mut key: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_SET_VALUE, &mut key) };
    if rc != 0 {
        return false;
    }
    let ok;
    if enable {
        let exe = std::env::current_exe()
            .ok()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let val = format!("\"{}\"", exe);
        let wv = crate::util::wide(&val);
        let bytes = unsafe {
            std::slice::from_raw_parts(wv.as_ptr() as *const u8, wv.len() * 2)
        };
        let rc = unsafe {
            RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, bytes.as_ptr(), bytes.len() as u32)
        };
        ok = rc == 0;
    } else {
        let rc = unsafe { RegDeleteValueW(key, name.as_ptr()) };
        // Missing value is fine.
        ok = rc == 0 || rc == 2;
    }
    unsafe {
        RegCloseKey(key);
    }
    ok
}

// ---------------------------------------------------------------------------
// Copy-tab profile (port of src/lib/copyIndicatorShape.ts)
// ---------------------------------------------------------------------------

pub const COPY_TAB_DEPTH: f64 = 48.0;
const COPY_TAB_A: f64 = 30.0;
const COPY_TAB_SOFT: f64 = 10.0;

fn erf_approx(v: f64) -> f64 {
    let s = if v < 0.0 { -1.0 } else { 1.0 };
    let x = v.abs();
    let t = 1.0 / (1.0 + 0.3275911 * x);
    let y = 1.0 - (((((1.061405429 * t - 1.453152027) * t + 1.421413741) * t - 0.284496736) * t + 0.254829592) * t) * (-x * x).exp();
    s * y
}

/// Distance of the tab outline from the screen edge at position `y` along it.
pub fn copy_tab_profile(y: f64, bar_width: f64) -> f64 {
    let box_ = 0.5 * (erf_approx((COPY_TAB_A - y) / COPY_TAB_SOFT) + erf_approx((COPY_TAB_A + y) / COPY_TAB_SOFT));
    bar_width + (COPY_TAB_DEPTH - bar_width) * (box_ / erf_approx(COPY_TAB_A / COPY_TAB_SOFT))
}

pub fn copy_tab_half(bar_width: f64) -> f64 {
    let bar = bar_width.max(0.0);
    let mut half = COPY_TAB_A;
    while copy_tab_profile(half, bar) - bar > 0.05 {
        half += 0.5;
    }
    half
}

/// Builds a GDI region with independent corner radii, in window pixels.
/// The outline is a polygon with short arcs at each rounded corner, so the
/// corners are really cut out (a union of full rects would stay square).
unsafe fn corner_region_hrgn(x: i32, y: i32, w: i32, h: i32, tl: i32, tr: i32, br: i32, bl: i32) -> HRGN {
    if w <= 0 || h <= 0 {
        return CreateRectRgn(0, 0, 0, 0);
    }
    let lim = (w.min(h) / 2).max(0);
    let tl = tl.clamp(0, lim);
    let tr = tr.clamp(0, lim);
    let br = br.clamp(0, lim);
    let bl = bl.clamp(0, lim);
    let mut pts: Vec<POINT> = Vec::with_capacity(40);
    let (fx, fy, fw, fh) = (x as f64, y as f64, w as f64, h as f64);
    if tl > 0 {
        push_arc(&mut pts, fx + tl as f64, fy + tl as f64, tl as f64, 180.0, 270.0);
    } else {
        pts.push(POINT { x, y });
    }
    if tr > 0 {
        push_arc(&mut pts, fx + fw - tr as f64, fy + tr as f64, tr as f64, 270.0, 360.0);
    } else {
        pts.push(POINT { x: x + w, y });
    }
    if br > 0 {
        push_arc(&mut pts, fx + fw - br as f64, fy + fh - br as f64, br as f64, 0.0, 90.0);
    } else {
        pts.push(POINT { x: x + w, y: y + h });
    }
    if bl > 0 {
        push_arc(&mut pts, fx + bl as f64, fy + fh - bl as f64, bl as f64, 90.0, 180.0);
    } else {
        pts.push(POINT { x, y: y + h });
    }
    CreatePolygonRgn(pts.as_ptr(), pts.len() as i32, 1)
}

/// Appends a sampled circular arc (degrees, screen coordinates) to a polygon.
fn push_arc(pts: &mut Vec<POINT>, cx: f64, cy: f64, r: f64, a0: f64, a1: f64) {
    const STEPS: i32 = 24;
    for i in 0..=STEPS {
        let a = (a0 + (a1 - a0) * i as f64 / STEPS as f64).to_radians();
        pts.push(POINT {
            x: (cx + r * a.cos()).round() as i32,
            y: (cy + r * a.sin()).round() as i32,
        });
    }
}

/// Low-level mouse hook: sends wheel notches over the open shelf to the app.
unsafe extern "system" fn wheel_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && (wparam == WM_MOUSEWHEEL as usize || wparam == WM_MOUSEHWHEEL as usize) {
        let app_ptr = HOOK_APP.load(Ordering::Relaxed);
        if !app_ptr.is_null() {
            let a = &*app_ptr;
            if a.open && !a.closing && !a.hwnd.is_null() {
                let horizontal = wparam == WM_MOUSEHWHEEL as usize;
                let usable = !horizontal || a.is_top();
                if usable {
                    let info = &*(lparam as *const MSLLHOOKSTRUCT);
                    let pt = info.pt;
                    let r = a.win_rect;
                    if pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom {
                        let raw = ((info.mouseData >> 16) & 0xffff) as u16 as i16 as i32;
                        let packed = ((raw as u32) & 0xffff) as usize;
                        PostMessageW(a.hwnd, WM_APP_WHEEL, packed, if horizontal { 1 } else { 0 });
                        return 1;
                    }
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

pub fn fullscreen_foreground(our_hwnd: HWND) -> bool {
    unsafe {
        let fg = GetForegroundWindow();
        if fg.is_null() || fg == our_hwnd {
            return false;
        }
        let mut class_buf = [0u16; 64];
        let n = GetClassNameW(fg, class_buf.as_mut_ptr(), 64);
        if n > 0 {
            let class = String::from_utf16_lossy(&class_buf[..n as usize]);
            if class == "Progman" || class == "WorkerW" || class == "Shell_TrayWnd" {
                return false;
            }
        }
        let mut wr: RECT = std::mem::zeroed();
        if GetWindowRect(fg, &mut wr) == 0 {
            return false;
        }
        let hmon = MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmon, &mut mi) == 0 {
            return false;
        }
        let full = mi.rcMonitor;
        wr.left <= full.left && wr.top <= full.top && wr.right >= full.right && wr.bottom >= full.bottom
    }
}

// ---------------------------------------------------------------------------
// Window procedure
// ---------------------------------------------------------------------------

fn drag_button_held() -> bool {
    unsafe {
        let l = GetAsyncKeyState(0x01) as u16 & 0x8000;
        let r = GetAsyncKeyState(0x02) as u16 & 0x8000;
        l != 0 || r != 0
    }
}

fn drag_sys_active() -> bool {
    if !drag_button_held() {
        return false;
    }
    let cls = crate::util::wide("SysDragImage");
    unsafe { !FindWindowW(cls.as_ptr(), std::ptr::null()).is_null() }
}

pub unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lparam as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
    }
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *ptr;
    if app.taskbar_msg != 0 && msg == app.taskbar_msg {
        app.tray_add();
        return 0;
    }
    match msg {
        WM_PAINT => {
            let mut ps: windows_sys::Win32::Graphics::Gdi::PAINTSTRUCT = std::mem::zeroed();
            let hdc = windows_sys::Win32::Graphics::Gdi::BeginPaint(hwnd, &mut ps);
            app.paint(hdc, &ps.rcPaint);
            windows_sys::Win32::Graphics::Gdi::EndPaint(hwnd, &ps);
            0
        }
        windows_sys::Win32::UI::WindowsAndMessaging::WM_ERASEBKGND => 1,
        WM_SIZE => {
            app.render_now();
            0
        }
        WM_TIMER => {
            match wparam {
                TIMER_TICK => app.tick(),
                TIMER_SETTLE => app.finish_capture(),
                TIMER_ANIM => app.on_anim(),
                TIMER_CARET => {
                    if app.search_active {
                        app.caret_on = !app.caret_on;
                        app.render_now();
                    } else {
                        windows_sys::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, TIMER_CARET);
                    }
                }
                _ => {}
            }
            0
        }
        WM_CLIPBOARDUPDATE => {
            app.on_clipboard_change(clipboard::sequence_number());
            0
        }
        WM_APP_TRAY => {
            app.on_tray(lparam);
            0
        }
        WM_APP_SHOW => {
            let mut pt = POINT { x: 0, y: 0 };
            GetCursorPos(&mut pt);
            let hmon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
            app.open_panel(hmon, false);
            0
        }
        onboarding::WM_APP_ONBOARD_DONE => {
            app.on_onboarding_done();
            0
        }
        WM_SETCURSOR => {
            // While a card follows the pointer the grabbing hand wins
            // everywhere, even outside the client area (mouse capture keeps
            // the mouse stream).
            if app.dragging_card() {
                unsafe {
                    SetCursor(app.hcur_grab);
                }
                return 1;
            }
            // LOWORD is the hit-test code; HTCLIENT (1) covers the client area.
            if ((lparam & 0xffff) as u32) == 1 {
                let mut pt = POINT { x: 0, y: 0 };
                unsafe {
                    GetCursorPos(&mut pt);
                }
                let mut rc: RECT = unsafe { std::mem::zeroed() };
                unsafe {
                    GetWindowRect(hwnd, &mut rc);
                }
                let act = app.hit_test(pt.x - rc.left, pt.y - rc.top).map(|h| h.act);
                unsafe {
                    SetCursor(app.cursor_for(&act));
                }
                return 1;
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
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
        WM_MOUSEWHEEL => {
            app.on_wheel(wparam);
            0
        }
        WM_APP_WHEEL => {
            let delta = (wparam & 0xffff) as u16 as i16 as i32;
            app.on_wheel_delta(delta, lparam != 0);
            0
        }
        WM_MOUSEHWHEEL => {
            let delta = ((wparam >> 16) & 0xffff) as i16 as i32;
            app.on_wheel_delta(delta, true);
            0
        }
        WM_MOUSEACTIVATE => {
            // Clicking the shelf must not steal focus from the app being pasted into.
            if app.search_active {
                windows_sys::Win32::UI::WindowsAndMessaging::MA_ACTIVATE as isize
            } else {
                windows_sys::Win32::UI::WindowsAndMessaging::MA_NOACTIVATE as isize
            }
        }
        WM_CHAR => {
            app.on_char(wparam as u32);
            0
        }
        WM_KEYDOWN => {
            app.on_keydown(wparam as u32);
            0
        }
        WM_ACTIVATE => {
            if (wparam & 0xffff) as u32 == 0 {
                if app.search_active {
                    app.end_search();
                    app.close_panel();
                }
            }
            0
        }
        WM_DROPFILES => {
            app.on_dropfiles(wparam as HDROP);
            0
        }
        WM_DISPLAYCHANGE | WM_SETTINGCHANGE => {
            app.on_display_change();
            0
        }
        WM_DPICHANGED_MSG => {
            app.on_dpi_changed();
            0
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

impl std::ops::Drop for App {
    fn drop(&mut self) {
        if !self.hcur_grab.is_null() && self.hcur_grab != self.hcur_hand {
            unsafe {
                DestroyCursor(self.hcur_grab);
            }
        }
        self.remove_wheel_hook();
        self.free_snap();
        self.free_backbuffer();
        self.closed_bar.destroy();
        self.ghost.destroy();
    }
}

