//! Native drawing of the Edge-Drop shelf, written to match the original
//! Electron UI: 270 px black blade, white filter pill, pill search bar,
//! rounded cards, fanned folder stacks, and the tabbed settings page.

use crate::anim;
use crate::app::{
    copy_tab_half, copy_tab_profile, Act, App, Hot, SliderId, Thumb, COPY_TAB_DEPTH, PUFF_SECS,
};
use crate::gfx::{self, Face, Gfx};
use crate::i18n::LANGS;
use crate::mediainfo::{self, CardStyle};
use crate::model::{Item, Kind};
use std::rc::Rc;
use windows_sys::Win32::Foundation::RECT;

pub const PANEL_W: f64 = 270.0;
pub const PANEL_RADIUS: f64 = 24.0;

// Panel colours (0xRRGGBB).
const C_CARD: u32 = 0x141414;
const C_CARD_HOVER: u32 = 0x1c1c1c;
const C_TRACK: u32 = 0x141414;
const C_MUTED: u32 = 0xa1a1aa;
const C_RED: u32 = 0xff6b6b;
const C_DELETE_RED: u32 = 0xd93a3a;
const C_SKY: u32 = 0x38bdf8;
const C_CYAN: u32 = 0x06b6d4;
const C_GREEN: u32 = 0x34d399;

// Shelf card colours: flat dark surface with a lighter inset viewport.
const C_SIMPLE: u32 = 0x1a1a1a;
const C_SIMPLE_HOVER: u32 = 0x262626;
const C_SIMPLE_PINNED: u32 = 0x202020;
const C_SIMPLE_VIEW: u32 = 0x242424;
// Card under a drag that cannot take the dragged card: red warning fill.
const C_DRAG_BAD: u32 = 0x8a2222;
// Card under a drag that can take it: flat soft light-blue fill, the same
// way the red fill marks a card that cannot take it. No ring, no pulse.
const C_DRAG_OK: u32 = 0x3a72b0;

// ---------------------------------------------------------------------------
// Small helpers
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct TS {
    s: f32,
    fs: f32,
}

impl TS {
    /// Layout px -> device px.
    fn p(self, v: f32) -> f32 {
        v * self.s
    }
    /// Font size (CSS px) -> device px.
    fn f(self, v: f32) -> f32 {
        v * self.s * self.fs
    }
}

fn hit_rect(hits: &mut Vec<Hot>, x: f32, y: f32, w: f32, h: f32, act: Act) {
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    hits.push(Hot {
        rect: RECT {
            left: x.round() as i32,
            top: y.round() as i32,
            right: (x + w).round() as i32,
            bottom: (y + h).round() as i32,
        },
        act,
    });
}

fn hit_clipped(hits: &mut Vec<Hot>, x: f32, y: f32, w: f32, h: f32, act: Act, top: f32, bottom: f32) {
    let y0 = y.max(top);
    let y1 = (y + h).min(bottom);
    if y1 > y0 + 1.0 {
        hit_rect(hits, x, y0, w, y1 - y0, act);
    }
}

/// Hit rect clamped to a box (left, top, right, bottom).
#[allow(clippy::too_many_arguments)]
fn hit_box(hits: &mut Vec<Hot>, x: f32, y: f32, w: f32, h: f32, act: Act, l: f32, t: f32, r: f32, b: f32) {
    let x0 = x.max(l);
    let y0 = y.max(t);
    let x1 = (x + w).min(r);
    let y1 = (y + h).min(b);
    if x1 > x0 + 1.0 && y1 > y0 + 1.0 {
        hit_rect(hits, x0, y0, x1 - x0, y1 - y0, act);
    }
}

/// Clamps all hit rects added since `from` to a box; drops empty ones.
fn clamp_hits(hits: &mut Vec<Hot>, from: usize, l: f32, t: f32, r: f32, b: f32) {
    let li = l.round() as i32;
    let ti = t.round() as i32;
    let ri = r.round() as i32;
    let bi = b.round() as i32;
    let mut kept: Vec<Hot> = Vec::with_capacity(hits.len().saturating_sub(from));
    for h in hits.drain(from..) {
        let rc = RECT {
            left: h.rect.left.max(li),
            top: h.rect.top.max(ti),
            right: h.rect.right.min(ri),
            bottom: h.rect.bottom.min(bi),
        };
        if rc.right > rc.left && rc.bottom > rc.top {
            kept.push(Hot { rect: rc, act: h.act });
        }
    }
    hits.extend(kept);
}

fn is_hover(app: &App, act: &Act) -> bool {
    app.hover_act.as_ref() == Some(act)
}

/// Horizontal scroll-edge fade: a solid dark edge that fades out to clear.
fn edge_fade_h(g: &Gfx, x: f32, y: f32, w: f32, h: f32, f: f32, left: bool) {
    if f <= 0.001 || w <= 0.0 {
        return;
    }
    let dark = gfx::black(0.98 * f);
    let solid = (w * 0.45).max(2.0);
    let feather = (w - solid).max(1.0);
    if left {
        g.fill_rect(x, y, solid, h, dark);
        g.gradient_h(x + solid, y, feather, h, dark, gfx::black(0.0));
    } else {
        g.fill_rect(x + w - solid, y, solid, h, dark);
        g.gradient_h(x + w - solid - feather, y, feather, h, gfx::black(0.0), dark);
    }
}

/// Elapsed time (0..COPY_ANIM_SECS) of the copy animation for one item
/// (idx = None) or one file inside a stack (idx = Some(i)).
fn copied_elapsed(app: &App, item_id: &str, idx: Option<usize>) -> Option<f32> {
    if app.copied_id.as_deref() == Some(item_id) && app.copied_sub == idx && app.copied_at > 0.0 {
        let e = (anim::now() - app.copied_at) as f32;
        if e >= 0.0 && e < crate::app::COPY_ANIM_SECS as f32 {
            return Some(e);
        }
    }
    None
}

/// "Button press" scale: the card dips down, then springs back.
fn copy_press_scale(el: f32) -> f32 {
    if el < 0.09 {
        1.0 - 0.045 * anim::ease_out((el / 0.09) as f64) as f32
    } else if el < 0.42 {
        1.0 - 0.045 * (1.0 - anim::ease_spring(((el - 0.09) / 0.33) as f64) as f32)
    } else {
        1.0
    }
}

/// Copy feedback taken from Checkmark.svg: the white copy icon collapses to
/// the centre, a rounded-square burst of line segments draws on and wipes
/// away, and a checkmark draws itself with round caps and joins. It holds,
/// then fades. `size` is the 24-unit icon box in device pixels.
fn draw_copy_anim(g: &Gfx, cx: f32, cy: f32, size: f32, el: f32) {
    let t = el.max(0.0);
    if t >= crate::app::COPY_ANIM_SECS as f32 {
        return;
    }
    let fade_in = anim::ease_out((t / 0.06).clamp(0.0, 1.0) as f64) as f32;
    let fade_out = 1.0 - anim::ease_in(((t - 0.88) / 0.12).clamp(0.0, 1.0) as f64) as f32;
    let alpha = fade_in * fade_out;
    if alpha <= 0.004 {
        return;
    }
    let u = size / 24.0;
    let ox = cx - size / 2.0;
    let oy = cy - size / 2.0;
    // 24-space point -> screen point, scaled by `k` around the canvas centre
    // (12,12), the same way the SVG group transform collapses the icon.
    let p = |x: f32, y: f32, k: f32| {
        (
            ox + u * (12.0 + (x - 12.0) * k),
            oy + u * (12.0 + (y - 12.0) * k),
        )
    };

    // Soft dark plate behind the strokes so they read on any card.
    let pad = size * 0.14;
    let bw = size + 2.0 * pad;
    g.fill_round(ox - pad, oy - pad, bw, bw, bw * 0.30, gfx::rgba(16, 16, 18, 0.62 * alpha));

    // 1. Copy icon: two overlapping rounded squares collapse to zero.
    const ICON_END: f32 = 0.3166;
    if t < ICON_END {
        let q = (t / ICON_END).clamp(0.0, 1.0);
        let k = 1.0 - q * q * q * q;
        if k > 0.01 {
            let col = gfx::white(0.96 * alpha);
            let lw = (1.5 * u).max(1.0);
            let back = [
                (6.25, 15.0),
                (4.5, 13.25),
                (4.5, 6.5),
                (6.5, 4.5),
                (13.25, 4.5),
                (15.0, 6.25),
            ];
            let back_pts: Vec<(f32, f32)> = back.iter().map(|&(x, y)| p(x, y, k)).collect();
            g.stroke_polyline_round(&back_pts, col, lw, 1.0);
            let front = [
                (-3.25, -5.25),
                (3.25, -5.25),
                (5.25, -3.25),
                (5.25, 3.25),
                (3.25, 5.25),
                (-3.25, 5.25),
                (-5.25, 3.25),
                (-5.25, -3.25),
            ];
            let mut front_pts: Vec<(f32, f32)> = front
                .iter()
                .map(|&(x, y)| p(13.75 + x, 13.75 + y, k))
                .collect();
            front_pts.push(front_pts[0]);
            g.stroke_polyline_round(&front_pts, col, lw, 1.0);
        }
    }

    // 2. Rounded-square burst: 8 segments draw on, then wipe away.
    if (0.1666..0.5165).contains(&t) {
        let dp = ((t - 0.1666) / 0.1667).clamp(0.0, 1.0);
        let mut vis = 1.0 - (1.0 - dp).powf(2.6);
        if t > 0.3333 {
            let e = ((t - 0.3333) / 0.1832).clamp(0.0, 1.0);
            vis *= 1.0 - anim::ease_in_out(e as f64) as f32;
        }
        if vis > 0.005 {
            let col = gfx::white(0.92 * alpha);
            let lw = (1.5 * u).max(1.0);
            let segs: [((f32, f32), (f32, f32)); 8] = [
                ((12.0, 5.675), (12.0, 4.025)),
                ((16.47, 7.53), (17.64, 6.36)),
                ((18.325, 12.0), (19.975, 12.0)),
                ((16.47, 16.47), (17.64, 17.64)),
                ((12.0, 18.325), (12.0, 19.975)),
                ((7.53, 16.47), (6.36, 17.64)),
                ((5.675, 12.0), (4.025, 12.0)),
                ((7.53, 7.53), (6.36, 6.36)),
            ];
            for (a, b) in segs {
                let pts = [p(a.0, a.1, 1.0), p(b.0, b.1, 1.0)];
                g.stroke_polyline_round(&pts, col, lw, vis);
            }
        }
    }

    // 3. Checkmark: draws on with a smooth ease, holds, then fades.
    if t >= 0.2166 {
        let q = ((t - 0.2166) / 0.2833).clamp(0.0, 1.0);
        let chk = q * q * (3.0 - 2.0 * q);
        if chk > 0.002 {
            let pts = [
                p(7.95, 12.45, 1.0),
                p(9.975, 14.7, 1.0),
                p(15.6, 8.85, 1.0),
            ];
            g.stroke_polyline_round(&pts, gfx::white(alpha), (1.7 * u).max(1.2), chk);
        }
    }
}

fn plural(app: &App, key: &str, n: usize) -> String {
    let suffix = if n == 1 { "one" } else { "other" };
    let ns = n.to_string();
    app.i18n.tf(&format!("{}.{}", key, suffix), &[("count", &ns)])
}

/// Returns (horizontal shift, caret offset) for the search field so the
/// caret stays visible when the query is longer than the field.
fn search_layout(app: &App, g: &Gfx, tpx: f32, text_w: f32) -> (f32, f32) {
    let prefix: String = app.query.chars().take(app.caret.min(app.query.chars().count())).collect();
    let caret_x = g.typo_width(&prefix, Face::M, tpx);
    let full = g.typo_width(&app.query, Face::M, tpx);
    let overflow = (full - (text_w - 2.0)).max(0.0);
    (overflow, caret_x)
}

/// Stores the search text layout in blade-local coordinates so a mouse click
/// can move the caret to the nearest character boundary.
fn record_search_geom(app: &mut App, g: &Gfx, tpx: f32, text_x: f32, text_w: f32, shift: f32) {
    app.search_text_x = text_x;
    app.search_text_w = text_w;
    app.search_shift = shift;
    let n = app.query.chars().count();
    let mut xs: Vec<f32> = Vec::with_capacity(n + 1);
    if n == 0 {
        xs.push(0.0);
        xs.push(text_w);
    } else {
        xs.push(0.0);
        let mut acc = String::new();
        for c in app.query.chars() {
            acc.push(c);
            xs.push(g.typo_width(&acc, Face::M, tpx));
        }
    }
    app.search_bounds = xs;
}

/// Full-colour file art asset for a file kind.
fn file_art_for(kind: &str, is_dir: bool) -> &'static str {
    if is_dir {
        return "file_folder";
    }
    match kind {
        "archive" => "file_archive",
        "audio" => "file_audio",
        "code" => "file_code",
        "excel" => "file_excel",
        "executable" => "file_executable",
        "image" => "file_image",
        "pdf" => "file_pdf",
        "powerpoint" => "file_powerpoint",
        "text" => "file_text",
        "video" => "file_video",
        "word" => "file_word",
        _ => "file_file",
    }
}

fn get_item(app: &App, id: &str) -> Option<Item> {
    app.store.items.iter().find(|it| it.id == id).cloned()
}

// ---------------------------------------------------------------------------
// Frame entry points
// ---------------------------------------------------------------------------

pub fn draw_frame(app: &mut App) {
    draw_frame_inner(app, None, true);
}

/// Redraws only the client rectangle `clip` of a frame (hover feedback).
/// The area is cleared to black first; the rest of the backbuffer stays.
pub fn draw_frame_partial(app: &mut App, clip: RECT) {
    draw_frame_inner(app, Some(clip), true);
}

/// Draws the full frame without the open / close veil. The transition code
/// saves the blade area of this frame as its snapshot, then lays the veil on
/// top with `draw_transition_veil`.
pub fn draw_frame_content(app: &mut App) {
    draw_frame_inner(app, None, false);
}

/// Draws only the open / close veil over the frame already in the backbuffer.
pub fn draw_transition_veil(app: &App) {
    if app.bb_dc.is_null() {
        return;
    }
    let g = Gfx::new(app.bb_dc);
    g.set_base(app.hit_dx as f32, app.hit_dy as f32);
    draw_veil(app, &g);
}

fn draw_frame_inner(app: &mut App, clip: Option<RECT>, veil: bool) {
    let g = Gfx::new(app.bb_dc);
    if let Some(r) = clip {
        let cw = (r.right - r.left).max(1) as f32;
        let ch = (r.bottom - r.top).max(1) as f32;
        g.fill_rect(r.left as f32, r.top as f32, cw, ch, gfx::black(1.0));
        g.clip_rect(r.left as f32, r.top as f32, cw, ch);
    } else {
        g.clear(gfx::black(1.0));
    }
    app.extra_regions.clear();
    if !app.open {
        app.hot.clear();
        app.menu_open = false;
        return;
    }
    let mut hits: Vec<Hot> = Vec::new();
    g.set_base(app.hit_dx as f32, app.hit_dy as f32);
    // A solid drop overlay covers the whole blade: skip drawing the shelf
    // (cards, text, thumbnails) underneath it, and keep the old hit list.
    let solid_overlay = app.drop_overlay_opaque();
    if !solid_overlay {
        if app.settings_open {
            if app.is_top() {
                draw_top_settings(app, &g, &mut hits);
            } else {
                draw_settings(app, &g, &mut hits);
            }
        } else if app.is_top() {
            draw_top_dock(app, &g, &mut hits);
        } else {
            draw_shelf(app, &g, &mut hits);
        }
    }
    draw_drop_overlay(app, &g);
    if !solid_overlay {
        draw_puffs(app, &g);
    }
    if veil {
        draw_veil(app, &g);
    }
    draw_preview_flyout(app, &g, &mut hits);
    if app.lang_open && app.settings_open && !solid_overlay {
        draw_lang_dropdown(app, &g, &mut hits);
    }
    draw_toasts(app, &g, &mut hits);
    if !solid_overlay {
        app.hot = hits;
        app.menu_open = app.lang_open;
    }
}

/// Veil layered over the shelf during open / close. `content_alpha` fades the
/// content itself: the shelf follows the growing shape on open, and dims away
/// first on close. The gradient softens the moving leading edge of the blade.
fn draw_veil(app: &App, g: &Gfx) {
    if app.settings.reduce_motion {
        return;
    }
    let p = app.open_s.x.clamp(0.0, 1.0) as f32;
    let vw = app.blade_w;
    let vh = app.blade_h;
    let dim = (1.0 - app.content_alpha.clamp(0.0, 1.0)) * 0.96;
    if dim > 0.004 {
        g.fill_rect(0.0, 0.0, vw, vh, gfx::black(dim));
    }
    if p < 0.999 {
        let a = ((1.0 - p) * 0.96).clamp(0.0, 1.0);
        let soft = 24.0 * app.scale as f32;
        match app.settings.stick_position.as_str() {
            "left" => {
                let cw = (vw * p).max(1.0);
                g.fill_rect(cw, 0.0, vw - cw, vh, gfx::black(0.96));
                g.gradient_h(cw - soft, 0.0, soft, vh, gfx::black(0.0), gfx::black(a));
            }
            "right" => {
                let cw = (vw * p).max(1.0);
                g.fill_rect(0.0, 0.0, vw - cw, vh, gfx::black(0.96));
                g.gradient_h(vw - cw, 0.0, soft, vh, gfx::black(a), gfx::black(0.0));
            }
            _ => {
                let ch = (vh * p).max(1.0);
                g.fill_rect(0.0, ch, vw, vh - ch, gfx::black(0.96));
                g.gradient_v(0.0, ch - soft, vw, soft, gfx::black(0.0), gfx::black(a));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Shelf
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Closed view (layered window)
// ---------------------------------------------------------------------------

/// Parameters of the smooth closed view: the edge bar that swells for the
/// intro and drag cue, and the liquid copy tab that grows out of it.
pub struct ClosedShape {
    /// Screen rect of the layered bar window.
    pub wr: RECT,
    /// Top dock (bar runs along the top edge).
    pub horizontal: bool,
    /// Right dock (the bar grows leftwards from the right edge).
    pub flip: bool,
    /// Window-local position of the screen edge line.
    pub edge_x: f32,
    pub edge_y: f32,
    /// Window-local centre of the bar along the edge.
    pub c_along: f32,
    /// Bar thickness and length in device pixels.
    pub t_px: f32,
    pub l_px: f32,
    pub taper: f32,
    pub alpha: f32,
    pub flare: Option<ClosedFlare>,
    pub icon: Option<ClosedIcon>,
}

pub struct ClosedFlare {
    /// Edge bar thickness in CSS px (profile input).
    pub bar_w: f64,
    /// Copy tab spring progress.
    pub p: f64,
    /// Device pixel scale.
    pub scale: f32,
}

pub struct ClosedIcon {
    pub name: &'static str,
    /// Distance from the screen edge and position along it (device px).
    pub away: f32,
    pub along: f32,
    pub size: f32,
    pub alpha: f32,
}

/// Draws the closed view into a premultiplied layer bitmap: antialiased black
/// bar (flush on the screen edge, rounded free side) and the copy tab.
pub fn draw_closed_layer(g: &Gfx, cv: &ClosedShape) {
    let map = |u: f32, v: f32| -> (f32, f32) {
        if cv.horizontal {
            (cv.c_along + v, cv.edge_y + u)
        } else if cv.flip {
            (cv.edge_x - u, cv.c_along + v)
        } else {
            (cv.edge_x + u, cv.c_along + v)
        }
    };
    let color = gfx::black(cv.alpha);
    g.fill_edge_bar(&map, cv.t_px, cv.l_px / 2.0, cv.taper, color);
    if let Some(fl) = &cv.flare {
        let pf = fl.p.clamp(0.0, 1.06);
        let min_sx = (fl.bar_w / COPY_TAB_DEPTH).clamp(0.02, 1.0);
        let sx = (min_sx + (1.0 - min_sx) * pf).clamp(min_sx, 1.06);
        let sy = (0.62 + 0.38 * pf).clamp(0.62, 1.06);
        let half = copy_tab_half(fl.bar_w);
        let s = fl.scale;
        let steps = ((2.0 * half * sy).ceil() as usize).clamp(48, 256);
        let mut pts: Vec<(f32, f32)> = Vec::with_capacity(steps + 3);
        pts.push(map(-40.0 * s, (-half * sy) as f32 * s));
        for i in 0..=steps {
            let y = -half + (2.0 * half * i as f64) / steps as f64;
            let v = (y * sy * s as f64) as f32;
            let u = (sx * copy_tab_profile(y.abs(), fl.bar_w) * s as f64) as f32;
            pts.push(map(u, v));
        }
        pts.push(map(-40.0 * s, (half * sy) as f32 * s));
        g.fill_polygon(&pts, color);
    }
    if let Some(ic) = &cv.icon {
        let (x, y) = map(ic.away, ic.along);
        let isz = ic.size;
        g.draw_icon(ic.name, x - isz / 2.0, y - isz / 2.0, isz, 0xFFFFFF, ic.alpha);
    }
}

fn card_height(app: &App, g: &Gfx, it: &Item, cw: f32) -> f32 {
    let s = app.scale as f32;
    let fs = app.settings.font_size_scale as f32;
    let ts = TS { s, fs };
    let style = app.card_style_of(it);
    // Height depends only on the item, the column width and the font scale,
    // so cache it: scroll and animation frames reuse the wrapped values.
    let bucket = (
        (cw * 2.0).round() as i32,
        (s * fs * 100.0).round() as i32,
    );
    if let Some(h) = app.height_cache.borrow().get(&bucket).and_then(|m| m.get(it.id.as_str())) {
        return *h;
    }
    let computed = match style {
        CardStyle::Folder => ts.p(205.0),
        CardStyle::Text => {
            let Kind::Text { text, .. } = &it.data else { return ts.p(140.0) };
            let preview = mediainfo::preview_text(text);
            let px = ts.f(13.0);
            let lh = px * 1.4;
            let wrap_w = (cw - ts.p(34.0)).max(ts.p(20.0));
            let lines = g.wrap(&preview, Face::R, px, wrap_w, 3).len().max(1);
            let content = ts.p(10.0) + lines as f32 * lh + ts.p(8.0);
            content + ts.p(52.0) + ts.p(10.0)
        }
        CardStyle::Code => {
            let Kind::Text { text, .. } = &it.data else { return ts.p(160.0) };
            let lines = text.lines().filter(|l| !l.trim().is_empty()).count().clamp(1, 5);
            let lh = ts.f(11.5) * 1.45;
            let content = ts.p(10.0) + lines as f32 * lh + ts.p(8.0);
            content + ts.p(52.0) + ts.p(10.0)
        }
        CardStyle::Color => ts.p(84.0) + ts.p(52.0) + ts.p(10.0),
        CardStyle::Link => {
            let Kind::Text { text, .. } = &it.data else { return ts.p(140.0) };
            let info = mediainfo::parse_url_info(text);
            let body_px = ts.f(13.5);
            let body_lh = body_px * 1.4;
            let wrap_w = (cw - ts.p(34.0)).max(ts.p(20.0));
            let lines = g.wrap(&info.body, Face::M, body_px, wrap_w, 2).len().max(1);
            let top_h = ts.f(11.5) * 1.35 + ts.p(4.0) + lines as f32 * body_lh;
            let content = ts.p(10.0) + top_h + ts.p(8.0);
            content + ts.p(52.0) + ts.p(10.0)
        }
    };
    {
        let mut hc = app.height_cache.borrow_mut();
        if hc.len() > 256 {
            hc.clear();
        }
        let m = hc.entry(bucket).or_default();
        if m.len() > 4000 {
            m.clear();
        }
        m.insert(it.id.clone(), computed);
    }
    computed
}

enum PlanEntry {
    Card(usize, f32, f32),
    PinnedPill(f32, usize),
}

fn draw_shelf(app: &mut App, g: &Gfx, hits: &mut Vec<Hot>) {
    let s = app.scale as f32;
    let fs = app.settings.font_size_scale as f32;
    let ts = TS { s, fs };
    let w = app.blade_w;
    let h = app.blade_h;

    // ---- header -----------------------------------------------------------
    let row_y = ts.p(12.0);
    let row_h = ts.p(32.0);
    let cy = row_y + row_h / 2.0;

    let filters: [(&str, &str); 5] = [
        ("all", "clockCounterClockwise"),
        ("text", "textT"),
        ("links", "link"),
        ("images", "image"),
        ("files", "files"),
    ];
    let sel = filters.iter().position(|(k, _)| *k == app.filter).unwrap_or(0);
    let track_x = ts.p(14.0);
    let track_w = ts.p(134.0);
    let track_y = cy - ts.p(15.0);
    let track_h = ts.p(30.0);
    g.fill_round(track_x, track_y, track_w, track_h, ts.p(15.0), gfx::rgb(C_TRACK, 1.0));
    // White jelly thumb that slides between filter slots on a spring.
    {
        let size = ts.p(26.0);
        let thumb_idx = if app.settings.reduce_motion {
            sel as f32
        } else {
            app.seg_thumb.x.clamp(0.0, 4.0) as f32
        };
        let held = app.seg_held == Some(sel);
        let grow = if held && !app.settings.reduce_motion {
            ts.p(1.6)
        } else {
            0.0
        };
        let tx = track_x + ts.p(2.0) + thumb_idx * ts.p(26.0);
        let ty = track_y + ts.p(2.0);
        g.fill_round(tx - grow, ty - grow, size + 2.0 * grow, size + 2.0 * grow, size / 2.0 + grow, gfx::white(1.0));
    }
    for (i, (key, icon)) in filters.iter().enumerate() {
        let sx = track_x + ts.p(2.0) + i as f32 * ts.p(26.0);
        let sy = track_y + ts.p(2.0);
        let size = ts.p(26.0);
        let act = Act::Filter((*key).to_string());
        let active = i == sel;
        let hovered = is_hover(app, &act);
        let col = if active {
            gfx::rgb(0x000000, 1.0)
        } else {
            gfx::white(if hovered { 1.0 } else { 0.72 })
        };
        let isz = ts.p(14.0);
        g.draw_icon(icon, sx + (size - isz) / 2.0, sy + (size - isz) / 2.0, isz, col & 0xFFFFFF, 1.0);
        hit_rect(hits, sx, sy, size, size, act);
    }
    // gear button
    let gear = Act::ToggleSettings;
    let gx = w - ts.p(14.0) - ts.p(32.0);
    let gy = cy - ts.p(16.0);
    if is_hover(app, &gear) {
        g.fill_circle(gx + ts.p(16.0), gy + ts.p(16.0), ts.p(16.0), gfx::rgb(C_CARD_HOVER, 1.0));
    }
    let isz = ts.p(16.0);
    g.draw_icon("gearSix", gx + (ts.p(32.0) - isz) / 2.0, gy + (ts.p(32.0) - isz) / 2.0, isz, 0xFFFFFF, 1.0);
    hit_rect(hits, gx, gy, ts.p(32.0), ts.p(32.0), gear);

    // ---- search bar -------------------------------------------------------
    let sx = ts.p(14.0);
    let sy = ts.p(52.0);
    let sw = w - ts.p(28.0);
    let sh = ts.p(34.0);
    let focus_act = Act::FocusSearch;
    let focus_hover = is_hover(app, &focus_act);
    let search_bg = if app.search_active {
        0x222222
    } else if focus_hover {
        C_CARD_HOVER
    } else {
        C_CARD
    };
    g.fill_round(sx, sy, sw, sh, sh / 2.0, gfx::rgb(search_bg, 1.0));
    let focus = app.search_active || !app.query.is_empty();
    let isz = ts.p(14.0);
    g.draw_icon(
        "magnifyingGlass",
        sx + ts.p(12.0),
        sy + (sh - isz) / 2.0,
        isz,
        0xFFFFFF,
        if focus { 0.85 } else { 0.48 },
    );
    let text_x = sx + ts.p(34.0);
    let text_w = sw - ts.p(68.0);
    let tpx = ts.f(13.0);
    let (shift, caret_off) = search_layout(app, g, tpx, text_w);
    record_search_geom(app, g, tpx, text_x, text_w, shift);
    if app.query.is_empty() {
        let pst = g.save_state();
        g.clip_rect(text_x, sy, text_w, sh);
        g.text_typo(&app.i18n.t("header.searchPlaceholder"), Face::R, tpx, gfx::white(0.48), text_x, sy, text_w, sh, 1);
        g.restore_state(pst);
    } else if shift > 0.0 {
        let st = g.save_state();
        g.clip_rect(text_x, sy, text_w, sh);
        g.text_typo(&app.query, Face::M, tpx, gfx::white(1.0), text_x - shift, sy, text_w + shift + ts.p(6.0), sh, 1);
        g.restore_state(st);
    } else {
        g.text_typo(&app.query, Face::M, tpx, gfx::white(1.0), text_x, sy, text_w, sh, 1);
    }
    if app.search_active && app.caret_on {
        let cx = text_x + caret_off - shift;
        let ch = ts.p(16.0);
        let st = g.save_state();
        g.clip_rect(text_x, sy, text_w, sh);
        g.fill_rect(cx, sy + (sh - ch) / 2.0, (1.5 * s).max(1.0), ch, gfx::white(0.9));
        g.restore_state(st);
    }
    hit_rect(hits, sx, sy, sw, sh, focus_act);
    if !app.query.is_empty() {
        let ca = Act::ClearQuery;
        let hov = is_hover(app, &ca);
        let cr = ts.p(9.0);
        let ccx = sx + sw - ts.p(10.0) - cr;
        let ccy = sy + sh / 2.0;
        g.fill_circle(ccx, ccy, cr, gfx::white(if hov { 0.5 } else { 0.3 }));
        let xsz = ts.p(10.0);
        g.draw_icon("x", ccx - xsz / 2.0, ccy - xsz / 2.0, xsz, 0x141414, 1.0);
        hit_rect(hits, ccx - ts.p(13.0), ccy - ts.p(13.0), ts.p(26.0), ts.p(26.0), ca);
    }

    // ---- footer geometry ---------------------------------------------------
    let fy = h - ts.p(12.0) - ts.p(28.0);
    let clear_top = fy - ts.p(6.0);
    let list_top = ts.p(92.0);
    let list_bottom = clear_top;
    let list_h = (list_bottom - list_top).max(1.0);
    app.list_top = list_top.round() as i32;
    app.list_bottom = list_bottom.round() as i32;

    // ---- visible items split ---------------------------------------------
    let visible_idx: Vec<usize> = app.visible_indices();
    let mut pinned_idx: Vec<usize> = Vec::new();
    let mut recent_idx: Vec<usize> = Vec::new();
    for &ix in &visible_idx {
        if app.store.items[ix].pinned {
            pinned_idx.push(ix);
        } else {
            recent_idx.push(ix);
        }
    }

    let cw = w - ts.p(28.0);
    let cx = ts.p(14.0);
    let gap = ts.p(8.0);
    let mut plan: Vec<PlanEntry> = Vec::new();
    let mut y = ts.p(2.0);
    if app.pinned_open {
        for &ix in &pinned_idx {
            let ch = card_height(app, g, &app.store.items[ix], cw);
            plan.push(PlanEntry::Card(ix, y, ch));
            y += ch + gap;
        }
    }
    if !pinned_idx.is_empty() {
        let pill_y = y + ts.p(2.0);
        plan.push(PlanEntry::PinnedPill(pill_y, pinned_idx.len()));
        y = pill_y + ts.p(24.0) + ts.p(6.0);
    }
    for &ix in &recent_idx {
        let ch = card_height(app, g, &app.store.items[ix], cw);
        plan.push(PlanEntry::Card(ix, y, ch));
        y += ch + gap;
    }
    let total_h = y;
    let max_scroll = ((total_h - list_h).max(0.0)).round() as i32;
    app.max_scroll = max_scroll;
    let max_scroll_f = max_scroll as f64;
    if app.scroll > max_scroll_f {
        app.scroll = max_scroll_f;
    }
    if app.scroll < 0.0 {
        app.scroll = 0.0;
    }
    app.scroll_vis = app.scroll_vis.clamp(0.0, max_scroll as f64);
    let scrolled = app.scroll_vis.clamp(0.0, max_scroll as f64) as f32;

    // Decode image thumbnails only for cards that are actually on screen.
    let mut jobs: Vec<(String, String)> = Vec::new();
    for entry in &plan {
        if let PlanEntry::Card(ix, ry, ch) = entry {
            let cy = list_top - scrolled + *ry;
            if cy + *ch < list_top - 4.0 || cy > list_bottom + 4.0 {
                continue;
            }
            if let Kind::Image { image_id, .. } = &app.store.items[*ix].data {
                jobs.push((app.store.items[*ix].id.clone(), image_id.clone()));
            }
        }
    }
    for (id, image_id) in jobs {
        app.ensure_thumb(&id, &image_id);
    }

    // ---- list --------------------------------------------------------------
    if pinned_idx.is_empty() && recent_idx.is_empty() {
        draw_empty_state(app, g, w, list_top, list_h);
    } else {
        let st = g.save_state();
        g.clip_rect(0.0, list_top, w, list_h);
        for entry in &plan {
            match entry {
                PlanEntry::Card(ix, ry, ch) => {
                    let cy = list_top - scrolled + ry;
                    if cy + *ch < list_top - 4.0 || cy > list_bottom + 4.0 {
                        continue;
                    }
                    let id = app.store.items[*ix].id.clone();
                    draw_card(app, g, hits, &id, cx, cy, cw, *ch);
                }
                PlanEntry::PinnedPill(py, count) => {
                    let py = list_top - scrolled + py;
                    draw_pinned_pill(app, g, hits, cx + ts.p(1.0), py, *count);
                }
            }
        }
        g.restore_state(st);
    }

    // Soft black fades at the top and bottom of the scroll area.
    let fade_h = ts.p(24.0);
    let top_f = (app.scroll_vis / 14.0).clamp(0.0, 1.0) as f32;
    let bottom_f = ((max_scroll_f - app.scroll_vis) / 14.0).clamp(0.0, 1.0) as f32;
    if top_f > 0.001 || bottom_f > 0.001 {
        let fst = g.save_state();
        g.clip_rect(0.0, list_top, w, list_h);
        if top_f > 0.001 {
            g.gradient_v(0.0, list_top, w, fade_h, gfx::black(0.96 * top_f), gfx::black(0.0));
        }
        if bottom_f > 0.001 {
            g.gradient_v(0.0, list_bottom - fade_h, w, fade_h, gfx::black(0.0), gfx::black(0.96 * bottom_f));
        }
        g.restore_state(fst);
    }

    // ---- footer ------------------------------------------------------------
    let count_vis = visible_idx.len();
    let count_text = count_vis.to_string();
    let cpx = ts.f(11.5);
    let ctw = g.measure(&count_text, Face::SB, cpx);
    let cap_w = (ts.p(16.0) + ctw).max(ts.p(28.0));
    g.fill_round(cx, fy, cap_w, ts.p(28.0), ts.p(14.0), gfx::rgb(C_CARD, 1.0));
    g.text(&count_text, Face::SB, cpx, gfx::white(0.75), cx, fy, cap_w, ts.p(28.0), 1, 1, false);

    let clearable = recent_idx.len();
    let b_w = clear_pill_width(app, g, ts, clearable);
    let b_x = w - ts.p(14.0) - b_w;
    draw_clear_pill(app, g, hits, ts, b_x, fy, clearable);
}

fn draw_empty_state(app: &App, g: &Gfx, w: f32, list_top: f32, list_h: f32) {
    let s = app.scale as f32;
    let fs = app.settings.font_size_scale as f32;
    let ts = TS { s, fs };
    let has_query = !app.query.trim().is_empty();
    if has_query {
        let title = app.i18n.t("emptyState.noResultsFound");
        let tpx = ts.f(15.0);
        let top = list_top + (list_h - tpx * 1.4) / 2.0;
        g.text(&title, Face::SB, tpx, gfx::white(1.0), ts.p(24.0), top, w - ts.p(48.0), tpx * 1.4, 1, 1, false);
        return;
    }
    let filter = app.filter.as_str();
    let (title_key, hint_key) = if filter == "all" {
        ("emptyState.shelfEmpty", "emptyState.shelfEmptyHint")
    } else {
        match filter {
            "text" => ("emptyState.noneText", "emptyState.hintText"),
            "links" => ("emptyState.noneLinks", "emptyState.hintLinks"),
            "images" => ("emptyState.noneImages", "emptyState.hintImages"),
            "files" => ("emptyState.noneFiles", "emptyState.hintFiles"),
            _ => ("emptyState.shelfEmpty", "emptyState.shelfEmptyHint"),
        }
    };
    let title = app.i18n.t(title_key);
    let hint = app.i18n.t(hint_key);
    let tpx = ts.f(15.0);
    let hpx = ts.f(13.0);
    let hw = ts.p(220.0).min(w - ts.p(48.0));
    let hlx = hpx * 1.45;
    let hlines = g.wrap(&hint, Face::R, hpx, hw, 4).len().max(1);
    let gap = ts.p(6.0);
    let total = tpx * 1.4 + gap + hlines as f32 * hlx;
    let top = list_top + (list_h - total) / 2.0;
    g.text(&title, Face::SB, tpx, gfx::white(1.0), ts.p(24.0), top, w - ts.p(48.0), tpx * 1.4, 1, 1, false);
    let mut ty = top + tpx * 1.4 + gap;
    for line in g.wrap(&hint, Face::R, hpx, hw, 4) {
        g.text(&line, Face::R, hpx, gfx::rgb(C_MUTED, 1.0), ts.p(24.0), ty, w - ts.p(48.0), hlx, 1, 1, false);
        ty += hlx;
    }
}

/// Width of the Clear / Delete ALL pill.
fn clear_pill_width(app: &App, g: &Gfx, ts: TS, clearable: usize) -> f32 {
    let confirm = app.clear_confirm && clearable > 0;
    let label = if confirm {
        app.i18n.t("item.deleteAll")
    } else {
        app.i18n.t("item.clear")
    };
    let ltw = g.measure(&label, Face::M, ts.f(11.5));
    ts.p(9.0) + ts.p(13.0) + ts.p(5.0) + ltw + ts.p(10.0)
}

/// Clear / Delete ALL pill with two-step confirm. `x` is its left edge.
fn draw_clear_pill(app: &App, g: &Gfx, hits: &mut Vec<Hot>, ts: TS, x: f32, y: f32, clearable: usize) {
    let confirm = app.clear_confirm && clearable > 0;
    let disabled = clearable == 0;
    let label = if confirm {
        app.i18n.t("item.deleteAll")
    } else {
        app.i18n.t("item.clear")
    };
    let lpx = ts.f(11.5);
    let ltw = g.measure(&label, Face::M, lpx);
    let isz = ts.p(13.0);
    let b_w = ts.p(9.0) + isz + ts.p(5.0) + ltw + ts.p(10.0);
    let b_h = ts.p(28.0);
    let act = Act::ClearBtn;
    let hov = !disabled && is_hover(app, &act);
    if confirm {
        let bg = if hov { 0xef4a4a } else { C_DELETE_RED };
        g.fill_round(x, y, b_w, b_h, ts.p(14.0), gfx::rgb(bg, 1.0));
        g.draw_icon("trash", x + ts.p(9.0), y + (b_h - isz) / 2.0, isz, 0xFFFFFF, 1.0);
        g.text(&label, Face::SB, lpx, gfx::white(1.0), x + ts.p(9.0) + isz + ts.p(5.0), y, ltw + 4.0, b_h, 0, 1, false);
    } else {
        let bg = if hov { C_CARD_HOVER } else { C_CARD };
        let mut text_col = if hov { gfx::white(1.0) } else { gfx::white(0.75) };
        let mut icon_col = if hov { C_RED } else { 0xFFFFFF };
        let mut icon_a = if hov { 1.0 } else { 0.75 };
        let mut bg_a = 1.0;
        if disabled {
            text_col = gfx::white(0.35);
            icon_col = 0xFFFFFF;
            icon_a = 0.35;
            bg_a = 0.4;
        }
        g.fill_round(x, y, b_w, b_h, ts.p(14.0), gfx::rgb(bg, bg_a));
        g.draw_icon("trash", x + ts.p(9.0), y + (b_h - isz) / 2.0, isz, icon_col, icon_a);
        g.text(&label, Face::M, lpx, text_col, x + ts.p(9.0) + isz + ts.p(5.0), y, ltw + 4.0, b_h, 0, 1, false);
    }
    if !disabled {
        hit_rect(hits, x, y, b_w, b_h, act);
    }
}

fn draw_pinned_pill(app: &App, g: &Gfx, hits: &mut Vec<Hot>, x: f32, y: f32, count: usize) {
    let ts = TS { s: app.scale as f32, fs: app.settings.font_size_scale as f32 };
    let act = Act::TogglePinned;
    let hov = is_hover(app, &act);
    let ipx = ts.f(11.0);
    let num = count.to_string();
    let nw = g.measure(&num, Face::SB, ipx);
    let isz = ts.p(11.0);
    let gap = ts.p(5.0);
    let w = ts.p(7.0) + isz + gap + nw + gap + isz + ts.p(8.0);
    let h = ts.p(24.0);
    g.fill_round(x, y, w, h, h / 2.0, gfx::rgb(if hov { C_CARD_HOVER } else { C_CARD }, 1.0));
    if hov {
        g.fill_round(x, y, w, h, h / 2.0, gfx::white(0.04));
    }
    let mut bx = x + ts.p(7.0);
    g.draw_icon("pushPin_fill", bx, y + (h - isz) / 2.0, isz, 0xFFFFFF, 0.92);
    bx += isz + gap;
    g.text(&num, Face::SB, ipx, gfx::white(0.9), bx, y, nw + 4.0, h, 0, 1, false);
    bx += nw + gap;
    if app.pinned_open {
        let st = g.save_state();
        g.set_local(bx + isz / 2.0, y + h / 2.0, 180.0, 1.0);
        g.draw_icon("caretDown", -isz / 2.0, -isz / 2.0, isz, 0xFFFFFF, 0.6);
        g.restore_state(st);
    } else {
        g.draw_icon("caretDown", bx, y + (h - isz) / 2.0, isz, 0xFFFFFF, 0.6);
    }
    hit_rect(hits, x, y, w, h, act);
}

// ---------------------------------------------------------------------------
// Cards
// ---------------------------------------------------------------------------

pub fn draw_card(app: &mut App, g: &Gfx, hits: &mut Vec<Hot>, id: &str, x: f32, y: f32, w: f32, h: f32) {
    let Some(idx) = app.store.items.iter().position(|it| it.id == id) else {
        return;
    };
    let s = app.scale as f32;
    let fs = app.settings.font_size_scale as f32;
    let ts = TS { s, fs };
    hit_rect(hits, x, y, w, h, Act::Card(id.to_string()));
    if app.drag_source_id() == Some(id) {
        // The card is lifted off the shelf: the ghost window carries it, so
        // the old slot stays empty (no second copy under the drag).
        return;
    }
    let copy_el = copied_elapsed(app, id, None);
    let hovered = app.hover_id.as_deref() == Some(id) && copy_el.is_none();
    let style = app.card_style_of(&app.store.items[idx]);
    // Button-press dip for the copy animation: scale the card around its centre.
    let wst = if let Some(el) = copy_el {
        let k = copy_press_scale(el);
        if k < 0.9995 {
            let st = g.save_state();
            let ccx = x + w / 2.0;
            let ccy = y + h / 2.0;
            g.set_scale_about(ccx, ccy, k);
            Some(st)
        } else {
            None
        }
    } else {
        None
    };
    if style == CardStyle::Folder {
        let it = app.store.items[idx].clone();
        draw_folder_card(app, g, hits, &it, x, y, w, h, hovered);
        if let Some(st) = wst {
            g.restore_state(st);
        }
        if let Some(el) = copy_el {
            draw_copy_anim(g, x + w / 2.0, y + h / 2.0, ts.p(56.0), el);
        }
        return;
    }
    // Text, link, code and colour cards use the same folder-style layout as
    // file cards: preview in the viewport, format badge on the raised flap,
    // item name and time below it.
    let it = &app.store.items[idx];
    let info = InfoCard {
        style,
        x,
        y,
        w,
        h,
        hovered,
    };
    draw_info_card(app, g, hits, it, &info, ts);
    if let Some(st) = wst {
        g.restore_state(st);
    }
    if let Some(el) = copy_el {
        draw_copy_anim(g, x + w / 2.0, y + h / 2.0, ts.p(56.0), el);
    }
}

/// Geometry passed to `draw_info_card`.
struct InfoCard {
    style: CardStyle,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    hovered: bool,
}

/// Folder-style card for text, link, code and colour items: the content
/// preview lives in the upper viewport, the raised flap holds the format
/// badge ("text", "links", "code", "color") on its tab and the item name
/// (first line / domain / first code line / hex) plus relative time below.
fn draw_info_card(app: &App, g: &Gfx, hits: &mut Vec<Hot>, it: &Item, ic: &InfoCard, ts: TS) {
    let x = ic.x;
    let y = ic.y;
    let w = ic.w;
    let h = ic.h;
    let style = ic.style;
    let hovered = ic.hovered;
    let horizontal = app.is_top();
    let pinned = it.pinned;
    let mut color_info: Option<mediainfo::ColorInfo> = None;
    if style == CardStyle::Color {
        if let Kind::Text { text, .. } = &it.data {
            color_info = mediainfo::parse_color(text);
        }
    }
    let is_light_opt = color_info.as_ref().map(|c| c.is_light);
    let light = is_light_opt == Some(true);
    let invalid = app.drag_invalid_id.as_deref() == Some(it.id.as_str());
    let ok = app.drop_target_id.as_deref() == Some(it.id.as_str());
    let bg = if invalid {
        C_DRAG_BAD
    } else if ok {
        C_DRAG_OK
    } else if hovered {
        C_SIMPLE_HOVER
    } else if pinned {
        C_SIMPLE_PINNED
    } else {
        C_SIMPLE
    };
    g.fill_round(x, y, w, h, ts.p(18.0), gfx::rgb(bg, 1.0));

    let inner_x = x + ts.p(5.0);
    let inner_y = y + ts.p(5.0);
    let inner_w = w - ts.p(10.0);
    let inner_h = h - ts.p(10.0);
    let flap_h = ts.p(if horizontal { 46.0 } else { 52.0 });
    let overlap = ts.p(if horizontal { 24.0 } else { 26.0 });
    let vp_h = (inner_h - flap_h + overlap).max(ts.p(24.0));
    let rc = ts.p(13.0);
    let vp_fill = match &color_info {
        Some(ci) => gfx::rgba(ci.r, ci.g, ci.b, ci.a),
        None => gfx::rgb(C_SIMPLE_VIEW, 1.0),
    };
    g.fill_corners(inner_x, inner_y, inner_w, vp_h, rc, rc, 0.0, 0.0, vp_fill);
    let st = g.save_state();
    g.clip_corners(inner_x, inner_y, inner_w, vp_h, rc, rc, 0.0, 0.0);

    let pad = ts.p(12.0);
    let cx0 = inner_x + pad;
    let cw0 = (inner_w - 2.0 * pad).max(ts.p(10.0));
    let top = inner_y + ts.p(10.0);
    let content_h = (vp_h - overlap).max(ts.p(24.0));
    let main_col = if let Some(l) = is_light_opt {
        if l { gfx::rgb(0, 1.0) } else { gfx::white(1.0) }
    } else {
        gfx::white(if hovered { 1.0 } else { 0.92 })
    };
    let dim_col = if light { gfx::black(0.55) } else { gfx::white(0.5) };
    match style {
        CardStyle::Text => {
            if let Kind::Text { text, .. } = &it.data {
                let preview = mediainfo::preview_text(text);
                let px = ts.f(if horizontal { 12.0 } else { 13.0 });
                let lh = px * 1.4;
                let max_lines = (((content_h - ts.p(4.0)) / lh).floor() as usize).clamp(1, 3);
                for (i, line) in g.wrap(&preview, Face::R, px, cw0, max_lines).iter().enumerate() {
                    g.text(line, Face::R, px, main_col, cx0, top + i as f32 * lh, cw0, lh, 0, 1, false);
                }
            }
        }
        CardStyle::Code => {
            if let Kind::Text { text, .. } = &it.data {
                let px = ts.f(if horizontal { 10.5 } else { 11.5 });
                let lh = px * 1.45;
                let max_lines = (((content_h - ts.p(4.0)) / lh).floor() as usize).clamp(1, 5);
                let num_w = g.measure("00", Face::Mono, px) + ts.p(8.0);
                for (i, line) in text
                    .lines()
                    .filter(|l| !l.trim().is_empty())
                    .take(max_lines)
                    .enumerate()
                {
                    let ly = top + i as f32 * lh;
                    let num = format!("{}", i + 1);
                    g.text(&num, Face::Mono, px, if light { gfx::black(0.35) } else { gfx::white(0.26) }, cx0, ly, num_w - ts.p(8.0), lh, 2, 1, false);
                    g.text(line.trim_end(), Face::Mono, px, main_col, cx0 + num_w, ly, cw0 - num_w, lh, 0, 1, true);
                }
            }
        }
        CardStyle::Link => {
            if let Kind::Text { text, .. } = &it.data {
                let info = mediainfo::parse_url_info(text);
                let top_px = ts.f(if horizontal { 10.5 } else { 11.5 });
                let top_lh = top_px * 1.35;
                let icol = ts.p(12.0);
                g.draw_icon("link", cx0, top + (top_lh - icol) / 2.0, icol, if light { 0 } else { 0xFFFFFF }, 0.5);
                g.text(&info.top, Face::M, top_px, dim_col, cx0 + icol + ts.p(5.0), top, cw0 - icol - ts.p(5.0), top_lh, 0, 1, true);
                let bpx = ts.f(if horizontal { 12.0 } else { 13.5 });
                let blh = bpx * 1.4;
                let by = top + top_lh + ts.p(4.0);
                let blines = g.wrap(&info.body, Face::M, bpx, cw0, 2);
                for (i, line) in blines.iter().enumerate() {
                    g.text(line, Face::M, bpx, gfx::white(1.0), cx0, by + i as f32 * blh, cw0, blh, 0, 1, false);
                }
            }
        }
        CardStyle::Color => {
            if let Some(ci) = &color_info {
                let px = ts.f(if horizontal { 15.0 } else { 17.0 });
                let lh = px * 1.2;
                let ty = inner_y + content_h / 2.0 - lh / 2.0;
                g.text(&ci.display, Face::MonoB, px, main_col, cx0, ty, cw0, lh, 0, 1, true);
            }
        }
        CardStyle::Folder => {}
    }
    g.restore_state(st);

    // Raised flap: format badge on the tab, name and time on the footer row.
    let flap_x = inner_x;
    let flap_y = inner_y + vp_h - overlap;
    g.fill_flap(flap_x, flap_y, inner_w, flap_h, gfx::rgb(bg, 1.0));
    let (badge, badge_col, badge_alpha) = match style {
        CardStyle::Link => (app.i18n.t("badge.links"), 0xFFFFFF, 0.9),
        CardStyle::Color => (app.i18n.t("badge.color"), 0xFFFFFF, 0.9),
        CardStyle::Code => (app.i18n.t("badge.code"), C_SKY, 1.0),
        _ => (app.i18n.t("badge.text"), 0xFFFFFF, 0.9),
    };
    let bpx = ts.f(if horizontal { 10.0 } else { 10.5 });
    let tab_h = flap_h * (24.0 / if horizontal { 70.0 } else { 74.0 });
    g.text(&badge, Face::SB, bpx, gfx::rgb(badge_col, badge_alpha), flap_x + ts.p(10.0), flap_y + ts.p(1.0), inner_w - ts.p(20.0), tab_h, 0, 1, true);

    let name = info_card_name(app, it, style, &color_info);
    let fpx = ts.f(if horizontal { 10.5 } else { 11.5 });
    let flh = fpx * 1.3;
    let fy = flap_y + flap_h - ts.p(5.0) - flh;
    let rel = mediainfo::rel_time(&app.i18n, it.captured_at);
    let rpx = ts.f(if horizontal { 10.0 } else { 11.0 });
    let time_w = g.measure(&rel, Face::M, rpx);
    if !hovered {
        g.text(&rel, Face::M, rpx, gfx::white(0.4), flap_x + ts.p(10.0), fy, inner_w - ts.p(20.0), flh, 2, 1, false);
    }
    let name_max_w = inner_w - ts.p(20.0) - if hovered { 0.0 } else { time_w + ts.p(6.0) };
    g.text(&name, Face::M, fpx, gfx::white(0.85), flap_x + ts.p(10.0), fy, name_max_w.max(ts.p(20.0)), flh, 0, 1, true);

    // Fresh capture flash.
    if app.enter_id.as_deref() == Some(it.id.as_str()) {
        let e = (anim::now() - app.enter_at) as f32;
        if e >= 0.0 && e < 0.32 {
            let a = (1.0 - e / 0.32) * 0.10;
            g.fill_round(x, y, w, h, ts.p(18.0), gfx::white(a));
        }
    }
    if hovered {
        draw_actions(app, g, hits, &it.id, x, y, w, h, pinned, is_light_opt, if horizontal { 28.0 } else { 37.0 });
    }
}

/// Name shown under the format badge on text / link / code / colour cards.
fn info_card_name(app: &App, it: &Item, style: CardStyle, color_info: &Option<mediainfo::ColorInfo>) -> String {
    let raw = match style {
        CardStyle::Color => color_info.as_ref().map(|c| c.display.clone()).unwrap_or_default(),
        CardStyle::Link => match &it.data {
            Kind::Text { text, .. } => {
                let info = mediainfo::parse_url_info(text);
                if !info.domain.is_empty() { info.domain } else { info.body }
            }
            _ => String::new(),
        },
        CardStyle::Code => match &it.data {
            Kind::Text { text, .. } => text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_string(),
            _ => String::new(),
        },
        _ => match &it.data {
            Kind::Text { text, .. } => mediainfo::preview_text(text)
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .to_string(),
            _ => String::new(),
        },
    };
    if raw.is_empty() {
        app.i18n.t(match style {
            CardStyle::Link => "badge.links",
            CardStyle::Color => "badge.color",
            CardStyle::Code => "badge.code",
            _ => "badge.text",
        })
    } else {
        raw
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_actions(
    app: &App,
    g: &Gfx,
    hits: &mut Vec<Hot>,
    id: &str,
    card_x: f32,
    card_y: f32,
    card_w: f32,
    card_h: f32,
    pinned: bool,
    is_light: Option<bool>,
    bottom_offset: f32,
) {
    let ts = TS { s: app.scale as f32, fs: app.settings.font_size_scale as f32 };
    let (bh, bw, isz) = (ts.p(26.0), ts.p(26.0), ts.p(14.0));
    // Pin, preview (only when the item can preview), delete: one tight group
    // with no divider between them.
    let can_expand = app
        .store
        .items
        .iter()
        .find(|it| it.id == id)
        .map(crate::app::item_can_expand)
        .unwrap_or(false);
    let total_w = (if can_expand { 3.0 } else { 2.0 }) * bw;
    let mut ax = card_x + card_w - ts.p(7.0) - total_w;
    let ay = card_y + card_h - ts.p(bottom_offset) - bh;
    let light = is_light == Some(true);

    let mut button = |ax: f32, act: Act, icon: &str, active: bool, danger: bool| -> f32 {
        let hov = is_hover(app, &act);
        let circle = if active {
            Some(gfx::white(0.95))
        } else if danger && hov {
            Some(gfx::rgba(255, 107, 107, 0.16))
        } else if hov {
            Some(if light { gfx::black(0.10) } else { gfx::white(0.12) })
        } else {
            None
        };
        let icon_col = if active {
            gfx::black(1.0)
        } else if danger && hov {
            gfx::rgb(C_RED, 1.0)
        } else if light {
            if hov { gfx::rgb(0, 1.0) } else { gfx::black(0.62) }
        } else {
            gfx::white(if hov { 1.0 } else { 0.78 })
        };
        if let Some(c) = circle {
            g.fill_circle(ax + bw / 2.0, ay + bh / 2.0, ts.p(13.0), c);
        }
        g.draw_icon(icon, ax + (bw - isz) / 2.0, ay + (bh - isz) / 2.0, isz, icon_col & 0xFFFFFF, 1.0);
        hit_rect(hits, ax, ay, bw, bh, act);
        ax + bw
    };

    ax = button(ax, Act::PinBtn(id.to_string()), if pinned { "pushPin_fill" } else { "pushPin" }, pinned, false);
    if can_expand {
        let preview_on = app.preview_id.as_deref() == Some(id) && !app.preview_closing;
        let icon = if preview_on { "arrowsInSimple" } else { "arrowsOutSimple" };
        ax = button(ax, Act::PreviewBtn(id.to_string()), icon, preview_on, false);
    }
    let _ = button(ax, Act::DeleteBtn(id.to_string()), "trash", false, true);
}

// ---- folder cards ----------------------------------------------------------

struct FolderEntry {
    is_dir: bool,
    name: String,
    kind: mediainfo::FileKind,
    thumb: Option<Rc<Thumb>>,
}

/// Grouped files ("N files" / "N images"): up to four previews sit behind
/// each other, offset up and to the right with a small tilt and scale step,
/// like the original bundle stack. Entries with a thumbnail show a cover
/// photo, other entries show their file-kind art. The first entry is in front.
fn draw_bundle_stack(g: &Gfx, entries: &[FolderEntry], cx: f32, cy: f32, horizontal: bool, ts: TS) {
    let n = entries.len().min(4);
    if n == 0 {
        return;
    }
    let spread = ts.p(if horizontal { 14.0 } else { 19.0 });
    let rot_spread = if horizontal { 5.0 } else { 7.0 };
    let photo = ts.p(if horizontal { 78.0 } else { 112.0 });
    let center_off = ((n as f32 - 1.0) * spread) / 2.0;
    let center_rot = ((n as f32 - 1.0) * rot_spread) / 2.0;
    for real in (0..n).rev() {
        let tx = real as f32 * spread - center_off;
        let rot = real as f32 * rot_spread - center_rot;
        let sc = 1.0 - real as f32 * 0.05;
        let e = &entries[real];
        let st = g.save_state();
        g.set_local(cx + tx, cy - ts.p(3.0), rot, sc);
        if let Some(th) = &e.thumb {
            let r = ts.p(if horizontal { 10.0 } else { 12.0 });
            g.fill_round(-photo / 2.0, -photo / 2.0, photo, photo, r, gfx::rgb(0x222222, 1.0));
            g.draw_bitmap_cover_round(th.bmp, th.w, th.h, -photo / 2.0, -photo / 2.0, photo, photo, r);
            if real > 0 {
                g.fill_round(-photo / 2.0, -photo / 2.0, photo, photo, r, gfx::black(0.16 + 0.05 * real as f32));
            }
        } else if !e.is_dir && e.kind.kind == "image" {
            let isz = photo * 0.88;
            g.draw_asset_dim("file_image", -isz / 2.0, -isz / 2.0, isz, isz, 1.0, if real == 0 { 1.0 } else { 0.8 });
        } else {
            let isz = photo * if horizontal { 0.96 } else { 0.94 };
            let art = file_art_for(e.kind.kind, e.is_dir);
            let dim = if real == 0 { 1.0 } else if real == 3 { 0.62 } else { 0.78 };
            g.draw_asset_dim(art, -isz / 2.0, -isz / 2.0, isz, isz, 1.0, dim);
        }
        g.restore_state(st);
    }
}

/// Folder / image / file card sized for the top dock (210 x 146): the art
/// sits in the upper viewport, the raised flap and its two rows below it.
#[allow(clippy::too_many_arguments)]
fn draw_folder_card_horizontal(
    app: &mut App,
    g: &Gfx,
    hits: &mut Vec<Hot>,
    it: &Item,
    entries: &[FolderEntry],
    image_item: bool,
    total_count: usize,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    hovered: bool,
) {
    let s = app.scale as f32;
    let ts = TS { s, fs: app.settings.font_size_scale as f32 };
    let invalid = app.drag_invalid_id.as_deref() == Some(it.id.as_str());
    let ok = app.drop_target_id.as_deref() == Some(it.id.as_str());
    let bg = if invalid {
        C_DRAG_BAD
    } else if ok {
        C_DRAG_OK
    } else if hovered {
        C_SIMPLE_HOVER
    } else if it.pinned {
        C_SIMPLE_PINNED
    } else {
        C_SIMPLE
    };
    g.fill_round(x, y, w, h, ts.p(18.0), gfx::rgb(bg, 1.0));
    let inner_x = x + ts.p(5.0);
    let inner_y = y + ts.p(5.0);
    let inner_w = w - ts.p(10.0);
    let inner_h = h - ts.p(10.0);
    let flap_h = ts.p(46.0);
    let overlap = ts.p(24.0);
    let vp_h = inner_h - flap_h + overlap;
    let rc = ts.p(13.0);
    g.fill_corners(inner_x, inner_y, inner_w, vp_h, rc, rc, 0.0, 0.0, gfx::rgb(C_SIMPLE_VIEW, 1.0));
    let st = g.save_state();
    g.clip_corners(inner_x, inner_y, inner_w, vp_h, rc, rc, 0.0, 0.0);

    let content_h = vp_h - overlap;
    let ccx = inner_x + inner_w / 2.0;
    let ccy = inner_y + content_h / 2.0 + ts.p(2.0);
    let single = total_count <= 1;
    if single {
        let e = &entries[0];
        if image_item {
            if let Some(th) = &e.thumb {
                let max_w = inner_w - ts.p(16.0);
                let max_h = content_h - ts.p(8.0);
                let k = (max_w / th.w as f32).min(max_h / th.h as f32).min(4.0);
                let dw = th.w as f32 * k;
                let dh = th.h as f32 * k;
                g.draw_bitmap_round(th.bmp, th.w, th.h, ccx - dw / 2.0, ccy - dh / 2.0, dw, dh, ts.p(8.0));
            } else {
                let isz = ts.p(94.0);
                g.draw_asset("file_image", ccx - isz / 2.0, ccy - isz / 2.0, isz, isz);
            }
        } else {
            let isz = ts.p(94.0);
            let art = file_art_for(e.kind.kind, e.is_dir);
            g.draw_asset(art, ccx - isz / 2.0, ccy - isz / 2.0, isz, isz);
        }
    } else {
        // Grouped card: up to four previews stacked behind each other.
        draw_bundle_stack(g, entries, ccx, ccy, true, ts);
    }
    g.restore_state(st);

    // Flap with badge and footer.
    let flap_x = inner_x;
    let flap_y = inner_y + inner_h - flap_h;
    g.fill_flap(flap_x, flap_y, inner_w, flap_h, gfx::rgb(bg, 1.0));

    let (badge, badge_col) = if image_item {
        if single {
            (app.i18n.t("badge.image"), C_CYAN)
        } else {
            (plural(app, "count.images", total_count), 0xFFFFFF)
        }
    } else if single {
        let k = entries[0].kind;
        (mediainfo::kind_badge(&app.i18n, k.kind), k.color)
    } else {
        (plural(app, "count.files", total_count), 0xFFFFFF)
    };
    let badge_alpha = if single { 1.0 } else { 0.65 };
    let bpx = ts.f(10.5);
    g.text(&badge, Face::SB, bpx, gfx::rgb(badge_col, badge_alpha), flap_x + ts.p(10.0), flap_y + ts.p(1.0), inner_w - ts.p(20.0), overlap, 0, 1, true);

    let fpx = ts.f(10.5);
    let flh = fpx * 1.3;
    let fy = flap_y + flap_h - ts.p(5.0) - flh;
    let rel = mediainfo::rel_time(&app.i18n, it.captured_at);
    let rpx = ts.f(10.0);
    let time_w = g.measure(&rel, Face::M, rpx);
    if !hovered {
        g.text(&rel, Face::M, rpx, gfx::white(0.4), flap_x + ts.p(10.0), fy, inner_w - ts.p(20.0), flh, 2, 1, false);
    }
    let name_max_w = inner_w - ts.p(20.0) - if hovered { 0.0 } else { time_w + ts.p(6.0) };
    let name = entries.first().map(|e| e.name.clone()).unwrap_or_default();
    g.text(&name, Face::M, fpx, gfx::white(0.85), flap_x + ts.p(10.0), fy, name_max_w.max(ts.p(20.0)), flh, 0, 1, true);

    if hovered {
        draw_actions(app, g, hits, &it.id, x, y, w, h, it.pinned, None, 28.0);
    }
}

fn draw_folder_card(
    app: &mut App,
    g: &Gfx,
    hits: &mut Vec<Hot>,
    it: &Item,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    hovered: bool,
) {
    let s = app.scale as f32;
    let fs = app.settings.font_size_scale as f32;
    let ts = TS { s, fs };
    let invalid = app.drag_invalid_id.as_deref() == Some(it.id.as_str());
    let ok = app.drop_target_id.as_deref() == Some(it.id.as_str());
    let bg = if invalid {
        C_DRAG_BAD
    } else if ok {
        C_DRAG_OK
    } else if hovered {
        C_SIMPLE_HOVER
    } else if it.pinned {
        C_SIMPLE_PINNED
    } else {
        C_SIMPLE
    };
    let pinned = it.pinned;

    // Determine entries.
    let mut entries: Vec<FolderEntry> = Vec::new();
    let mut image_item = false;
    let mut total_count = 0usize;
    match &it.data {
        Kind::Image { .. } => {
            image_item = true;
            total_count = 1;
            let th = app.thumbs.get(&it.id).cloned();
            entries.push(FolderEntry {
                is_dir: false,
                name: mediainfo::image_display_name(&format!("{}.png", it.id), it.captured_at, true, &app.i18n),
                kind: mediainfo::kind_info("image"),
                thumb: th,
            });
        }
        Kind::Files { paths } => {
            total_count = paths.len();
            for p in paths.iter().take(4) {
                let meta = app.file_meta(p);
                let (is_dir, kind) = (meta.is_dir, meta.kind);
                let thumb = if meta.is_image { app.ensure_file_thumb(p) } else { None };
                entries.push(FolderEntry {
                    is_dir,
                    name: mediainfo::file_name_of(p),
                    kind,
                    thumb,
                });
            }
            image_item = !entries.is_empty() && entries.iter().all(|e| !e.is_dir && e.kind.kind == "image");
        }
        _ => {}
    }
    if entries.is_empty() {
        // Unreadable folder card fallback.
        g.fill_round(x, y, w, h, ts.p(18.0), gfx::rgb(bg, 1.0));
        return;
    }
    if app.is_top() {
        draw_folder_card_horizontal(app, g, hits, it, &entries, image_item, total_count, x, y, w, h, hovered);
        return;
    }

    g.fill_round(x, y, w, h, ts.p(18.0), gfx::rgb(bg, 1.0));

    let inner_x = x + ts.p(5.0);
    let inner_y = y + ts.p(5.0);
    let inner_w = w - ts.p(10.0);
    let inner_h = h - ts.p(10.0);
    let flap_h = ts.p(52.0);
    let vp_h = inner_h - flap_h + ts.p(26.0);
    let rc = ts.p(13.0);

    // Viewport.
    g.fill_corners(inner_x, inner_y, inner_w, vp_h, rc, rc, 0.0, 0.0, gfx::rgb(C_SIMPLE_VIEW, 1.0));
    let st = g.save_state();
    g.clip_corners(inner_x, inner_y, inner_w, vp_h, rc, rc, 0.0, 0.0);

    // Content area (leaves room for the flap).
    let content_h = vp_h - ts.p(36.0);
    let ccx = inner_x + inner_w / 2.0;
    let ccy = inner_y + content_h / 2.0;
    let single = total_count <= 1;

    if single {
        let e = &entries[0];
        if image_item {
            if let Some(th) = &e.thumb {
                let max_w = inner_w - ts.p(24.0);
                let max_h = content_h - ts.p(20.0);
                let k = (max_w / th.w as f32).min(max_h / th.h as f32).min(4.0);
                let dw = th.w as f32 * k;
                let dh = th.h as f32 * k;
                g.draw_bitmap_round(th.bmp, th.w, th.h, ccx - dw / 2.0, ccy - dh / 2.0, dw, dh, ts.p(8.0));
            } else {
                let isz = ts.p(136.0);
                g.draw_asset("file_image", ccx - isz / 2.0, ccy - isz / 2.0, isz, isz);
            }
        } else {
            let isz = ts.p(136.0);
            let art = file_art_for(e.kind.kind, e.is_dir);
            g.draw_asset(art, ccx - isz / 2.0, ccy - isz / 2.0, isz, isz);
        }
    } else {
        // Grouped card: up to four previews stacked behind each other.
        draw_bundle_stack(g, &entries, ccx, ccy, false, ts);
    }
    g.restore_state(st);

    // Flap.
    let flap_x = inner_x;
    let flap_y = inner_y + vp_h - ts.p(26.0);
    g.fill_flap(flap_x, flap_y, inner_w, flap_h, gfx::rgb(bg, 1.0));

    // Flap header badge.
    let (badge, badge_col) = if image_item {
        if single {
            (app.i18n.t("badge.image"), C_CYAN)
        } else {
            (plural(app, "count.images", total_count), 0xFFFFFF)
        }
    } else if single {
        let k = entries[0].kind;
        (mediainfo::kind_badge(&app.i18n, k.kind), k.color)
    } else {
        (plural(app, "count.files", total_count), 0xFFFFFF)
    };
    let badge_alpha = if single { 1.0 } else { 0.65 };
    let bpx = ts.f(10.5);
    let tab_h = flap_h * (24.0 / 74.0);
    g.text(&badge, Face::SB, bpx, gfx::rgb(badge_col, badge_alpha), flap_x + ts.p(9.0), flap_y + ts.p(1.0), inner_w - ts.p(18.0), tab_h, 0, 1, true);

    // Flap footer: name, optional hit badge, time.
    let fpx = ts.f(11.5);
    let flh = fpx * 1.45;
    let fy = flap_y + flap_h - ts.p(6.0) - flh;
    let rel = mediainfo::rel_time(&app.i18n, it.captured_at);
    let rpx = ts.f(11.0);
    let time_w = g.measure(&rel, Face::M, rpx);
    if !hovered {
        g.text(&rel, Face::M, rpx, gfx::white(0.4), flap_x + ts.p(12.0), fy, inner_w - ts.p(24.0), flh, 2, 1, false);
    }
    let mut name_max_w = inner_w - ts.p(24.0) - time_w - ts.p(6.0);
    if hovered {
        name_max_w = inner_w - ts.p(24.0);
    }
    let name = entries.first().map(|e| e.name.clone()).unwrap_or_default();
    g.text(&name, Face::M, fpx, gfx::white(0.85), flap_x + ts.p(12.0), fy, name_max_w.max(ts.p(20.0)), flh, 0, 1, true);

    if hovered {
        draw_actions(app, g, hits, &it.id, x, y, w, h, pinned, None, 37.0);
    }
}

// ---------------------------------------------------------------------------
// Language dropdown
// ---------------------------------------------------------------------------

fn lang_option_label(app: &App, idx: usize) -> String {
    if idx == 0 {
        app.i18n.t("behaviour.systemDefault")
    } else {
        LANGS.get(idx - 1).map(|l| l.name.to_string()).unwrap_or_default()
    }
}

fn draw_lang_dropdown(app: &mut App, g: &Gfx, hits: &mut Vec<Hot>) {
    let ts = TS { s: app.scale as f32, fs: app.settings.font_size_scale as f32 };
    let a = app.lang_anchor;
    let w = ((a.right - a.left) as f32).max(ts.p(120.0));
    let total = 1 + LANGS.len();
    let px = ts.f(12.0);
    let row_h = ts.p(14.0) + px * 1.45;
    let pad = ts.p(4.0);
    let sw = app.blade_w;
    let shh = app.blade_h;
    let max_h = ts.p(140.0).min((shh - ts.p(16.0)).max(ts.p(60.0)));
    let content_h = total as f32 * row_h + 2.0 * pad;
    let h = content_h.min(max_h);
    let max_scroll = ((content_h - max_h).max(0.0)).round() as i32;
    app.lang_max_scroll = max_scroll;
    app.lang_scroll = app.lang_scroll.clamp(0.0, max_scroll as f64);
    app.lang_scroll_vis = app.lang_scroll_vis.clamp(0.0, max_scroll as f64);
    // Keep the dropdown inside the blade (flip above the field if needed).
    let x = (a.left as f32).clamp(ts.p(8.0), (sw - w - ts.p(8.0)).max(ts.p(8.0)));
    let mut y = (a.bottom as f32) + ts.p(6.0);
    if y + h > shh - ts.p(8.0) {
        y = (a.top as f32) - ts.p(6.0) - h;
    }
    let y = y.clamp(ts.p(8.0), (shh - h - ts.p(8.0)).max(ts.p(8.0)));

    g.soft_shadow(x, y, w, h, ts.p(10.0), ts.p(8.0), 0.5);
    g.fill_round(x, y, w, h, ts.p(10.0), gfx::rgb(0x121214, 1.0));
    g.stroke_round(x, y, w, h, ts.p(10.0), gfx::white(0.14), 1.0 * ts.s);
    let st = g.save_state();
    g.clip_corners(x, y, w, h, ts.p(10.0), ts.p(10.0), ts.p(10.0), ts.p(10.0));
    let mut ry = y + pad - app.lang_scroll_vis as f32;
    let rx = x + pad;
    let rw = w - 2.0 * pad;
    let selected = app.settings.language.clone();
    for i in 0..total {
        let active = if i == 0 {
            selected == "system"
        } else {
            LANGS.get(i - 1).map(|l| l.code == selected).unwrap_or(false)
        };
        if ry + row_h > y && ry < y + h {
            let act = Act::LangPick(i as u8);
            let hov = is_hover(app, &act);
            if active {
                g.fill_round(rx, ry, rw, row_h, ts.p(7.0), gfx::white(0.12));
            } else if hov {
                g.fill_round(rx, ry, rw, row_h, ts.p(7.0), gfx::white(0.07));
            }
            let isz = ts.p(12.0);
            let right_pad = if active { ts.p(10.0) + isz + ts.p(6.0) } else { ts.p(10.0) };
            let label = lang_option_label(app, i);
            let col = if active {
                gfx::white(1.0)
            } else if hov {
                gfx::white(0.95)
            } else {
                gfx::white(0.82)
            };
            let face = if active { Face::SB } else { Face::M };
            g.text(&label, face, px, col, rx + ts.p(10.0), ry, rw - ts.p(10.0) - right_pad, row_h, 0, 1, true);
            if active {
                g.draw_icon("check", rx + rw - ts.p(10.0) - isz, ry + (row_h - isz) / 2.0, isz, C_GREEN, 1.0);
            }
            hit_rect(hits, rx, ry.max(y), rw, (ry + row_h).min(y + h) - ry.max(y), act);
        }
        ry += row_h;
    }
    g.restore_state(st);
    // Soft black fades at the top and bottom of the language list.
    let fade_h = ts.p(14.0);
    let top_f = (app.lang_scroll_vis / 8.0).clamp(0.0, 1.0) as f32;
    let bot_f = ((max_scroll as f64 - app.lang_scroll_vis) / 8.0).clamp(0.0, 1.0) as f32;
    if top_f > 0.001 || bot_f > 0.001 {
        let fst = g.save_state();
        g.clip_corners(x, y, w, h, ts.p(10.0), ts.p(10.0), ts.p(10.0), ts.p(10.0));
        if top_f > 0.001 {
            g.gradient_v(x, y, w, fade_h, gfx::rgb(0x121214, top_f), gfx::rgb(0x121214, 0.0));
        }
        if bot_f > 0.001 {
            g.gradient_v(x, y + h - fade_h, w, fade_h, gfx::rgb(0x121214, 0.0), gfx::rgb(0x121214, bot_f));
        }
        g.restore_state(fst);
    }
}

// ---------------------------------------------------------------------------
// Settings
// ---------------------------------------------------------------------------

struct Row {
    kind: RowKind,
    h: f32,
}

enum RowKind {
    Toggle {
        key: &'static str,
        title: String,
        desc: String,
        on: bool,
        disabled: bool,
    },
    Dropdown {
        title: String,
        desc: String,
        value: String,
    },
    Slider {
        id: SliderId,
        title: String,
        desc: String,
        value_text: String,
        frac: f32,
        labels: Vec<(String, &'static str, bool)>,
        disabled: bool,
    },
    Pills {
        title: String,
        desc: String,
        group: &'static str,
        options: Vec<(String, String, bool)>,
        placement: bool,
    },
    Beacon {
        title: String,
        desc: String,
        on: bool,
        options: Vec<(String, String, bool)>,
    },
}

struct Group {
    rows: Vec<Row>,
}

fn wrap_lines(g: &Gfx, text: &str, face: Face, px: f32, width: f32, max: usize) -> usize {
    if text.is_empty() {
        0
    } else {
        g.wrap(text, face, px, width.max(8.0), max).len().max(1)
    }
}

/// iOS-style toggle switch shared by the setting rows.
#[allow(clippy::too_many_arguments)]
fn draw_switch(
    g: &Gfx,
    app: &App,
    ts: TS,
    key: &'static str,
    on: bool,
    disabled: bool,
    hovered: bool,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
) {
    let v = if disabled {
        if on { 1.0 } else { 0.0 }
    } else {
        app.toggles
            .get(key)
            .map(|sp| sp.x.clamp(0.0, 1.0) as f32)
            .unwrap_or(if on { 1.0 } else { 0.0 })
    };
    let off_a = if disabled { 0.08 } else if hovered { 0.18 } else { 0.12 };
    let track_a = off_a + (if disabled { 0.5 } else { 0.95 } - off_a) * v;
    g.fill_round(x, y, w, h, h / 2.0, gfx::white(track_a));
    let r = (h - ts.p(6.0)) / 2.0;
    let cx = x + ts.p(3.0) + r + (w - h) * v;
    let thumb = if v > 0.5 {
        gfx::rgb(0, 1.0)
    } else {
        gfx::white(if disabled { 0.55 } else { 0.95 })
    };
    let pressed = 1.0 + 0.12 * (1.0 - (v - 0.5).abs() * 2.0).max(0.0);
    g.fill_circle(cx, y + h / 2.0, r * pressed, thumb);
}

/// Row of option pills that share the available width.
#[allow(clippy::too_many_arguments)]
fn draw_pill_options(
    app: &App,
    g: &Gfx,
    hits: &mut Vec<Hot>,
    ts: TS,
    group: &'static str,
    options: &[(String, String, bool)],
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    px: f32,
    radius: f32,
    clip_top: f32,
    clip_bottom: f32,
) {
    let gap = ts.p(4.0);
    let widths = fit_pill_widths(g, options, px, w, gap, ts.p(8.0));
    let mut px_ = x;
    for (i, (label, value, active)) in options.iter().enumerate() {
        let pw = widths[i];
        let act = Act::Pill(group, value.clone());
        let hov = is_hover(app, &act);
        let bg = if *active {
            gfx::white(0.97)
        } else if hov {
            gfx::white(0.10)
        } else {
            gfx::white(0.06)
        };
        g.fill_round(px_, y, pw, h, radius, bg);
        let col = if *active {
            gfx::rgb(0, 1.0)
        } else if hov {
            gfx::white(0.95)
        } else {
            gfx::white(0.76)
        };
        let face = if *active { Face::SB } else { Face::M };
        g.text(label, face, px, col, px_ + ts.p(3.0), y, pw - ts.p(6.0), h, 1, 1, true);
        hit_clipped(hits, px_, y, pw, h, act, clip_top, clip_bottom);
        px_ += pw + gap;
    }
}

fn toggle_row(g: &Gfx, ts: TS, cw: f32, key: &'static str, title: String, desc: String, on: bool, disabled: bool) -> Row {
    let inner = cw - ts.p(28.0);
    let tpx = ts.f(14.0);
    let tlh = tpx * 1.3;
    let dpx = ts.f(12.5);
    let dlh = dpx * 1.42;
    let tl = wrap_lines(g, &title, Face::SB, tpx, inner - ts.p(46.0),32);
    let dl = wrap_lines(g, &desc, Face::R, dpx, inner, 32);
    let mut h = ts.p(24.0) + tl as f32 * tlh;
    if dl > 0 {
        h += ts.p(3.0) + dl as f32 * dlh;
    }
    Row {
        kind: RowKind::Toggle { key, title, desc, on, disabled },
        h,
    }
}

/// Widths for a row of pills that fit exactly in `avail`: wider labels get
/// more room, and leftover space is shared so every label stays readable.
fn fit_pill_widths(
    g: &Gfx,
    options: &[(String, String, bool)],
    px: f32,
    avail: f32,
    gap: f32,
    pad: f32,
) -> Vec<f32> {
    let n = options.len();
    if n == 0 {
        return Vec::new();
    }
    let room = (avail - gap * (n as f32 - 1.0)).max(1.0);
    let wants: Vec<f32> = options
        .iter()
        .map(|(label, _, _)| (g.measure(label, Face::SB, px) + pad * 2.0).max(1.0))
        .collect();
    let total: f32 = wants.iter().sum();
    if total <= 0.0 {
        return vec![room / n as f32; n];
    }
    if total <= room + 0.5 {
        let extra = (room - total) / n as f32;
        wants.iter().map(|w| w + extra).collect()
    } else {
        wants.iter().map(|w| (w * room / total).max(1.0)).collect()
    }
}

fn beacon_row(
    g: &Gfx,
    ts: TS,
    cw: f32,
    title: String,
    desc: String,
    on: bool,
    options: Vec<(String, String, bool)>,
) -> Row {
    let inner = cw - ts.p(28.0);
    let tpx = ts.f(14.0);
    let tlh = tpx * 1.3;
    let dpx = ts.f(12.5);
    let dlh = dpx * 1.42;
    let tl = wrap_lines(g, &title, Face::SB, tpx, inner - ts.p(46.0),32);
    let dl = wrap_lines(g, &desc, Face::R, dpx, inner, 32);
    let mut h = ts.p(24.0) + tl as f32 * tlh;
    if dl > 0 {
        h += ts.p(3.0) + dl as f32 * dlh;
    }
    h += ts.p(12.0) + ts.p(12.0) + ts.f(12.0) * 1.45;
    Row {
        kind: RowKind::Beacon { title, desc, on, options },
        h,
    }
}

fn pills_row(
    g: &Gfx,
    ts: TS,
    cw: f32,
    title: String,
    desc: String,
    group: &'static str,
    options: Vec<(String, String, bool)>,
    placement: bool,
) -> Row {
    let inner = cw - ts.p(28.0);
    let tpx = ts.f(14.0);
    let tlh = tpx * 1.3;
    let dpx = ts.f(12.5);
    let dlh = dpx * 1.42;
    let tl = wrap_lines(g, &title, Face::SB, tpx, inner,32);
    let dl = wrap_lines(g, &desc, Face::R, dpx, inner, 32);
    let mut h = ts.p(24.0) + tl as f32 * tlh;
    if dl > 0 {
        h += ts.p(3.0) + dl as f32 * dlh;
    }
    h += ts.p(12.0);
    if placement {
        h += ts.p(38.0);
    } else {
        h += ts.p(12.0) + ts.f(12.0) * 1.45;
    }
    Row {
        kind: RowKind::Pills { title, desc, group, options, placement },
        h,
    }
}

fn slider_row(
    g: &Gfx,
    ts: TS,
    cw: f32,
    id: SliderId,
    title: String,
    desc: String,
    value_text: String,
    frac: f32,
    labels: Vec<(String, &'static str, bool)>,
    disabled: bool,
) -> Row {
    let inner = cw - ts.p(28.0);
    let tpx = ts.f(14.0);
    let tlh = tpx * 1.3;
    let dpx = ts.f(12.5);
    let dlh = dpx * 1.42;
    let badge_w = g.measure(&value_text, Face::SB, ts.f(11.0)) + ts.p(16.0);
    let tl = wrap_lines(g, &title, Face::SB, tpx, inner - badge_w - ts.p(8.0),32);
    let dl = wrap_lines(g, &desc, Face::R, dpx, inner, 32);
    let mut h = ts.p(24.0) + tl as f32 * tlh;
    if dl > 0 {
        h += ts.p(3.0) + dl as f32 * dlh;
    }
    h += ts.p(12.0) + ts.p(28.0) + ts.p(6.0) + ts.f(10.5) * 1.3;
    Row {
        kind: RowKind::Slider { id, title, desc, value_text, frac, labels, disabled },
        h,
    }
}

fn dropdown_row(g: &Gfx, ts: TS, cw: f32, title: String, desc: String, value: String) -> Row {
    let inner = cw - ts.p(28.0);
    let tpx = ts.f(14.0);
    let tlh = tpx * 1.3;
    let dpx = ts.f(12.5);
    let dlh = dpx * 1.42;
    let tl = wrap_lines(g, &title, Face::SB, tpx, inner,32);
    let dl = wrap_lines(g, &desc, Face::R, dpx, inner, 32);
    let mut h = ts.p(24.0) + tl as f32 * tlh;
    if dl > 0 {
        h += ts.p(3.0) + dl as f32 * dlh;
    }
    h += ts.p(12.0) + ts.p(36.0);
    Row {
        kind: RowKind::Dropdown { title, desc, value },
        h,
    }
}

fn build_groups(app: &App, g: &Gfx, ts: TS, cw: f32) -> Vec<Group> {
    let t = |k: &str| app.i18n.t(k);
    let mut groups: Vec<Group> = Vec::new();
    {
        {
            // Position card (moved in from the old Position tab).
            let pos = app.settings.stick_position.as_str();
            let ph = app.settings.panel_height;
            let mut pos_rows = vec![pills_row(
                g, ts, cw,
                t("position.edgePlacementTitle"),
                t("position.edgePlacementDesc"),
                "pos",
                vec![
                    (t("position.leftEdge"), "left".into(), pos == "left"),
                    (t("position.topEdge"), "top".into(), pos == "top"),
                    (t("position.rightEdge"), "right".into(), pos == "right"),
                ],
                true,
            )];
            if !app.is_top() {
                pos_rows.push(slider_row(
                    g, ts, cw,
                    SliderId::VerticalOffset,
                    t("position.verticalPositionTitle"),
                    t("position.verticalPositionDesc"),
                    format!("{}%", (app.settings.vertical_offset * 100.0).round() as i32),
                    app.settings.vertical_offset as f32,
                    vec![
                        ("0%".to_string(), "0", app.settings.vertical_offset <= 0.005),
                        (t("position.center"), "0.5", (app.settings.vertical_offset - 0.5).abs() < 0.005),
                        ("100%".to_string(), "1", app.settings.vertical_offset >= 0.995),
                    ],
                    false,
                ));
                pos_rows.push(pills_row(
                    g, ts, cw,
                    t("position.panelHeightTitle"),
                    t("position.panelHeightDesc"),
                    "panelHeight",
                    vec![
                        (t("appearance.small"), "0.5".into(), (ph - 0.5).abs() < 0.06),
                        (t("position.medium"), "0.65".into(), (ph - 0.65).abs() < 0.06),
                        (t("appearance.large"), "0.8".into(), (ph - 0.8).abs() < 0.06),
                    ],
                    false,
                ));
            }
            groups.push(Group {
                rows: pos_rows,
            });
        }
        {
            // Settings groups. The former Appearance items live here now.
            let delay = app.settings.hover_open_delay.clamp(0, 1000);
            let lang_val = if app.settings.language == "system" {
                t("behaviour.systemDefault")
            } else {
                LANGS
                    .iter()
                    .find(|l| l.code == app.settings.language)
                    .map(|l| l.name.to_string())
                    .unwrap_or_else(|| t("behaviour.systemDefault"))
            };
            groups.push(Group {
                rows: vec![
                    dropdown_row(
                        g, ts, cw,
                        t("behaviour.languageTitle"),
                        t("behaviour.languageDesc"),
                        lang_val,
                    ),
                    toggle_row(
                        g, ts, cw,
                        "launchAtLogin",
                        t("behaviour.launchAtLoginTitle"),
                        t("behaviour.launchAtLoginDesc"),
                        self_login(&app.settings),
                        false,
                    ),
                ],
            });
            let hover_on = app.settings.hover_activation;
            groups.push(Group {
                rows: vec![
                    toggle_row(
                        g, ts, cw,
                        "hoverActivation",
                        t("behaviour.hoverActivationTitle"),
                        if hover_on {
                            t("behaviour.hoverActivationDescOn")
                        } else {
                            t("behaviour.hoverActivationDescOff")
                        },
                        hover_on,
                        false,
                    ),
                    slider_row(
                        g, ts, cw,
                        SliderId::HoverDelay,
                        t("behaviour.hoverDelayTitle"),
                        t("behaviour.hoverDelayDesc"),
                        if delay == 0 {
                            t("behaviour.hoverDelayInstant")
                        } else {
                            app.i18n.tf("units.ms", &[("n", &delay.to_string())])
                        },
                        delay as f32 / 1000.0,
                        vec![
                            (t("behaviour.hoverDelayInstant"), "0", delay == 0),
                            (app.i18n.tf("units.ms", &[("n", "500")]), "500", delay == 500),
                            (app.i18n.tf("units.ms", &[("n", "1000")]), "1000", delay == 1000),
                        ],
                        !hover_on,
                    ),
                    toggle_row(
                        g, ts, cw,
                        "suppressInFullscreen",
                        t("behaviour.fullscreenProtectionTitle"),
                        t("behaviour.fullscreenProtectionDesc"),
                        if hover_on { app.settings.suppress_in_fullscreen } else { false },
                        !hover_on,
                    ),
                ],
            });
            let fscale = app.settings.font_size_scale;
            let cstyle = app.settings.copy_indicator_style.as_str();
            groups.push(Group {
                rows: vec![beacon_row(
                    g, ts, cw,
                    t("appearance.copyIndicatorTitle"),
                    t("appearance.copyIndicatorDesc"),
                    app.settings.show_copy_indicator,
                    vec![
                        (t("appearance.copyStyle"), "copy".into(), cstyle == "copy"),
                        (t("appearance.tickStyle"), "check".into(), cstyle == "check"),
                    ],
                )],
            });
            if !app.is_top() {
                groups.push(Group {
                    rows: vec![pills_row(
                        g, ts, cw,
                        t("appearance.textSizeTitle"),
                        t("appearance.textSizeDesc"),
                        "fontSize",
                        vec![
                            (t("appearance.small"), "0.85".into(), (fscale - 0.85).abs() < 0.05),
                            (t("appearance.normal"), "1".into(), (fscale - 1.0).abs() < 0.05),
                            (t("appearance.large"), "1.15".into(), (fscale - 1.15).abs() < 0.05),
                        ],
                        false,
                    )],
                });
            }
            groups.push(Group {
                rows: vec![toggle_row(
                    g, ts, cw,
                    "soundEffects",
                    t("behaviour.soundEffectsTitle"),
                    t("behaviour.soundEffectsDesc"),
                    app.settings.sound_effects,
                    false,
                )],
            });
            let limit = app.settings.history_limit;
            let auto = app.settings.auto_delete_hours;
            groups.push(Group {
                rows: vec![
                    toggle_row(
                        g, ts, cw,
                        "movePastedToTop",
                        t("behaviour.movePastedToTopTitle"),
                        t("behaviour.movePastedToTopDesc"),
                        app.settings.move_pasted_to_top,
                        false,
                    ),
                    pills_row(
                        g, ts, cw,
                        t("behaviour.capacityTitle"),
                        t("behaviour.capacityDesc"),
                        "capacity",
                        vec![
                            ("100".into(), "100".into(), limit == 100),
                            ("250".into(), "250".into(), limit == 250),
                            ("500".into(), "500".into(), limit == 500),
                            ("1000".into(), "1000".into(), limit == 1000),
                        ],
                        false,
                    ),
                    pills_row(
                        g, ts, cw,
                        t("behaviour.autoDeleteTitle"),
                        t("behaviour.autoDeleteDesc"),
                        "autoDelete",
                        vec![
                            (t("behaviour.never"), "0".into(), auto == 0),
                            ("1h".into(), "1".into(), auto == 1),
                            ("6h".into(), "6".into(), auto == 6),
                            ("24h".into(), "24".into(), auto == 24),
                            ("7d".into(), "168".into(), auto == 168),
                        ],
                        false,
                    ),
                ],
            });
        }
    }
    groups
}

fn self_login(s: &crate::model::Settings) -> bool {
    s.launch_at_login
}

fn draw_settings(app: &mut App, g: &Gfx, hits: &mut Vec<Hot>) {
    let s = app.scale as f32;
    let fs = app.settings.font_size_scale as f32;
    let ts = TS { s, fs };
    let w = app.blade_w;
    let h = app.blade_h;

    // ---- header -----------------------------------------------------------
    let row_y = ts.p(12.0);
    let row_h = ts.p(32.0);
    let cy = row_y + row_h / 2.0;
    let title = app.i18n.t("header.settings");
    g.text(&title, Face::SB, ts.f(14.0), gfx::white(0.95), 0.0, row_y, w, row_h, 1, 1, true);

    // close (X) button
    let close_act = Act::ToggleSettings;
    let bx = w - ts.p(14.0) - ts.p(32.0);
    let by = cy - ts.p(16.0);
    if is_hover(app, &close_act) {
        g.fill_circle(bx + ts.p(16.0), by + ts.p(16.0), ts.p(16.0), gfx::rgb(C_CARD_HOVER, 1.0));
    }
    let isz = ts.p(16.0);
    g.draw_icon("x", bx + (ts.p(32.0) - isz) / 2.0, by + (ts.p(32.0) - isz) / 2.0, isz, 0xFFFFFF, 0.9);
    hit_rect(hits, bx, by, ts.p(32.0), ts.p(32.0), close_act);
    // ---- content ----------------------------------------------------------
    let content_top = ts.p(54.0);
    let content_bottom = h - ts.p(8.0);
    let view_h = (content_bottom - content_top).max(1.0);
    let cx = ts.p(14.0);
    let cw = w - ts.p(28.0);
    let inner = cw - ts.p(28.0);

    let groups = build_groups(app, g, ts, cw);

    // Total height.
    let mut total: f32 = 0.0;
    for (gi, group) in groups.iter().enumerate() {
        total += if gi == 0 { ts.p(4.0) } else { ts.p(14.0) };
        total += ts.p(6.0) + group.rows.iter().map(|r| r.h).sum::<f32>();
    }
    total += ts.p(18.0) + ts.p(22.0) + ts.p(30.0) + ts.p(14.0);
    total += ts.p(12.0);
    let max_scroll = ((total - view_h).max(0.0)).round() as i32;
    app.settings_max_scroll = max_scroll;
    app.settings_scroll = app.settings_scroll.clamp(0.0, max_scroll as f64);
    app.settings_scroll_vis = app.settings_scroll_vis.clamp(0.0, max_scroll as f64);

    let st = g.save_state();
    g.clip_rect(0.0, content_top, w, view_h);
    let mut y = content_top - app.settings_scroll_vis as f32;

    for (gi, group) in groups.iter().enumerate() {
        y += if gi == 0 { ts.p(4.0) } else { ts.p(14.0) };
        // Card with all its rows, clipped to its rounded shape so nothing
        // can spill outside while scrolling.
        let card_h = ts.p(6.0) + group.rows.iter().map(|r| r.h).sum::<f32>();
        if y < content_bottom && y + card_h > content_top {
            g.fill_round(cx, y, cw, card_h, ts.p(18.0), gfx::rgb(C_SIMPLE, 1.0));
            let cst = g.save_state();
            g.clip_corners(cx, y, cw, card_h, ts.p(18.0), ts.p(18.0), ts.p(18.0), ts.p(18.0));
            let mut ry = y + ts.p(3.0);
            for (ri, row) in group.rows.iter().enumerate() {
                if ri > 0 {
                    g.fill_rect(cx + ts.p(14.0), ry, cw - ts.p(28.0), 1.0 * s, gfx::white(0.06));
                }
                draw_setting_row(app, g, hits, row, cx, ry, cw, inner, ts, content_top, content_bottom);
                ry += row.h;
            }
            g.restore_state(cst);
        }
        y += card_h;
    }

    // ---- footer: version + quit -------------------------------------------
    y += ts.p(18.0);
    {
        let ver = format!("Edge-Drop {}", env!("CARGO_PKG_VERSION"));
        g.text(&ver, Face::M, ts.f(11.5), gfx::white(0.34), cx, y, cw, ts.p(20.0), 1, 1, false);
        y += ts.p(22.0);
        let quit_act = Act::Quit;
        let qh = ts.p(30.0);
        let qhov = is_hover(app, &quit_act);
        let qpx = ts.f(11.5);
        let label = app.i18n.t("tray.quit");
        let lw = g.measure(&label, Face::M, qpx);
        let isz = ts.p(12.0);
        let qw = isz + ts.p(6.0) + lw;
        let qx = cx + (cw - qw) / 2.0;
        let qcol = if qhov { gfx::white(0.85) } else { gfx::white(0.5) };
        g.draw_icon("signOut", qx, y + (qh - isz) / 2.0, isz, 0xFFFFFF, if qhov { 0.85 } else { 0.5 });
        g.text(&label, Face::M, qpx, qcol, qx + isz + ts.p(6.0), y, lw + 4.0, qh, 0, 1, false);
        hit_clipped(hits, qx, y, qw, qh, quit_act, content_top, content_bottom);
    }
    g.restore_state(st);

    // Soft black fades at the scroll edges: content melts into the header and
    // footer instead of cutting off sharply.
    let fade_h = ts.p(22.0);
    let top_f = (app.settings_scroll_vis / 14.0).clamp(0.0, 1.0) as f32;
    let bottom_f = ((app.settings_max_scroll as f64 - app.settings_scroll_vis) / 14.0).clamp(0.0, 1.0) as f32;
    if top_f > 0.001 {
        let fst = g.save_state();
        g.clip_rect(0.0, content_top, w, view_h);
        g.gradient_v(0.0, content_top, w, fade_h, gfx::black(0.98 * top_f), gfx::black(0.0));
        g.restore_state(fst);
    }
    if bottom_f > 0.001 {
        let fst = g.save_state();
        g.clip_rect(0.0, content_top, w, view_h);
        g.gradient_v(0.0, content_bottom - fade_h, w, fade_h, gfx::black(0.0), gfx::black(0.98 * bottom_f));
        g.restore_state(fst);
    }

    // Keep the language anchor valid if the dropdown is open.
    if app.lang_open && (app.lang_anchor.right <= app.lang_anchor.left || app.lang_anchor.bottom < 0) {
        app.lang_open = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_setting_row(
    app: &mut App,
    g: &Gfx,
    hits: &mut Vec<Hot>,
    row: &Row,
    cx: f32,
    ry: f32,
    cw: f32,
    inner: f32,
    ts: TS,
    clip_top: f32,
    clip_bottom: f32,
) {
    let x0 = cx + ts.p(14.0);
    let top = ry + ts.p(12.0);
    let tpx = ts.f(14.0);
    let tlh = tpx * 1.3;
    let dpx = ts.f(12.5);
    let dlh = dpx * 1.42;

    let draw_title = |title: &str, width: f32, color: u32| -> usize {
        let lines = g.wrap(title, Face::SB, tpx, width.max(ts.p(20.0)), 32);
        for (i, line) in lines.iter().enumerate() {
            g.text(line, Face::SB, tpx, color, x0, top + i as f32 * tlh, width, tlh, 0, 1, false);
        }
        lines.len().max(1)
    };
    let draw_desc = |desc: &str, y: f32, color: u32| {
        if desc.is_empty() {
            return;
        }
        let lines = g.wrap(desc, Face::R, dpx, inner, 32);
        for (i, line) in lines.iter().enumerate() {
            g.text(line, Face::R, dpx, color, x0, y + i as f32 * dlh, inner, dlh, 0, 1, false);
        }
    };

    match &row.kind {
        RowKind::Toggle { key, title, desc, on, disabled } => {
            let dis = *disabled;
            let tcol = if dis { gfx::white(0.5) } else { gfx::white(1.0) };
            let tl = draw_title(title, inner - ts.p(46.0), tcol);
            let dy = top + tl as f32 * tlh + ts.p(3.0);
            draw_desc(desc, dy, if dis { gfx::white(0.35) } else { gfx::white(0.58) });
            let act = Act::Toggle(key);
            let tw = ts.p(36.0);
            let th = ts.p(20.0);
            let tx = x0 + inner - tw;
            let ty = top + (tlh - th) / 2.0;
            draw_switch(g, app, ts, key, *on, dis, is_hover(app, &act), tx, ty, tw, th);
            if !dis {
                hit_clipped(hits, cx, ry, cw, row.h, act, clip_top, clip_bottom);
            }
        }
        RowKind::Dropdown { title, desc, value } => {
            let tl = draw_title(title, inner, gfx::white(1.0));
            let dy = top + tl as f32 * tlh + ts.p(3.0);
            draw_desc(desc, dy, gfx::white(0.58));
            let dlines = if desc.is_empty() { 0 } else { wrap_lines(g, desc, Face::R, dpx, inner, 32) };
            let mut by = dy + dlines as f32 * dlh + ts.p(12.0);
            if desc.is_empty() {
                by = top + tl as f32 * tlh + ts.p(12.0);
            }
            let bw = inner;
            let bh = ts.p(36.0);
            let act = Act::LanguageMenu;
            let hov = is_hover(app, &act);
            let open = app.lang_open;
            let bg = if open {
                gfx::white(0.08)
            } else if hov {
                gfx::white(0.07)
            } else {
                gfx::white(0.05)
            };
            g.fill_round(x0, by, bw, bh, ts.p(10.0), bg);
            g.stroke_round(x0, by, bw, bh, ts.p(10.0), gfx::white(if open { 0.22 } else { 0.12 }), 1.0 * ts.s);
            let vpx = ts.f(12.5);
            g.text(value, Face::M, vpx, gfx::white(1.0), x0 + ts.p(12.0), by, bw - ts.p(36.0), bh, 0, 1, true);
            let isz = ts.p(12.0);
            g.draw_icon("caretDown", x0 + bw - ts.p(10.0) - isz, by + (bh - isz) / 2.0, isz, 0xFFFFFF, 0.6);
            app.lang_anchor = RECT {
                left: x0.round() as i32,
                top: by.round() as i32,
                right: (x0 + bw).round() as i32,
                bottom: (by + bh).round() as i32,
            };
            hit_clipped(hits, x0, by, bw, bh, act, clip_top, clip_bottom);
        }
        RowKind::Slider { id, title, desc, value_text, frac, labels, disabled } => {
            let dis = *disabled;
            let badge_px = ts.f(11.0);
            let btw = g.measure(value_text, Face::SB, badge_px);
            let badge_w = btw + ts.p(16.0);
            let badge_h = ts.p(20.0);
            let tl = draw_title(title, inner - badge_w - ts.p(8.0), if dis { gfx::white(0.5) } else { gfx::white(1.0) });
            // value badge
            let bx = x0 + inner - badge_w;
            let by_ = top + (tlh - badge_h) / 2.0;
            g.fill_round(bx, by_, badge_w, badge_h, badge_h / 2.0, gfx::white(if dis { 0.04 } else { 0.08 }));
            g.text(value_text, Face::SB, badge_px, gfx::white(if dis { 0.45 } else { 0.95 }), bx, by_, badge_w, badge_h, 1, 1, false);
            let dy = top + tl as f32 * tlh + ts.p(3.0);
            draw_desc(desc, dy, if dis { gfx::white(0.35) } else { gfx::white(0.58) });
            let dlines = if desc.is_empty() { 0 } else { wrap_lines(g, desc, Face::R, dpx, inner, 32) };
            let mut cy = dy + dlines as f32 * dlh + ts.p(12.0);
            if desc.is_empty() {
                cy = top + tl as f32 * tlh + ts.p(12.0);
            }
            // bars: a liquid wake that follows the spring-driven head.
            let bars = 28usize;
            let bar_area_h = ts.p(28.0);
            let gap = ts.p(3.0);
            let bar_w = ((inner - gap * (bars as f32 - 1.0)) / bars as f32).max(1.0);
            let (head, spd) = if dis {
                (frac.clamp(0.0, 1.0), 0.0f32)
            } else {
                app.sliders
                    .get(&(*id as u8))
                    .map(|sa| (sa.head.x.clamp(0.0, 1.0) as f32, (sa.speed.x as f32).abs()))
                    .unwrap_or((frac.clamp(0.0, 1.0), 0.0))
            };
            let active_count = ((head * (bars as f32 - 1.0)).round() as usize) + 1;
            let reach = 1.5 + 6.0 * (spd / 1.2).min(1.0);
            let amp = (spd * 2.6).min(7.0);
            let head_pos = head * (bars as f32 - 1.0);
            for i in 0..bars {
                let bx = x0 + i as f32 * (bar_w + gap);
                let active = i < active_count;
                let dist = (i as f32 - head_pos).abs();
                let lift = if dist < reach {
                    let c = (std::f32::consts::PI * dist / (2.0 * reach)).cos();
                    amp * c * c
                } else {
                    0.0
                };
                let base_h = if active { bar_area_h } else { bar_area_h * 0.28 };
                let bh = (base_h + lift * ts.s).min(bar_area_h * 1.35);
                let col = if active {
                    gfx::white(if dis { 0.35 } else { 0.95 })
                } else {
                    gfx::white(if dis { 0.06 } else { 0.12 + 0.06 * (lift / 7.0) })
                };
                g.fill_round(bx, cy + bar_area_h - bh, bar_w, bh, (bar_w / 2.0).min(4.0 * ts.s), col);
            }
            let act = Act::Slider(*id);
            if !dis {
                hit_clipped(hits, x0, cy, inner, bar_area_h, act, clip_top, clip_bottom);
            }
            // labels under the bars
            let ly = cy + bar_area_h + ts.p(5.0);
            let lpx = ts.f(10.5);
            let lh = lpx * 1.3;
            let n = labels.len().max(1);
            for (i, (label, value, active)) in labels.iter().enumerate() {
                let seg_w = inner / n as f32;
                // First label left, last label right, any middle ones centred.
                let align = if n <= 1 {
                    1u8
                } else if i == 0 {
                    0
                } else if i + 1 == n {
                    2
                } else {
                    1
                };
                let lx = x0 + i as f32 * seg_w;
                let lw_ = seg_w;
                let col = if *active {
                    gfx::white(if dis { 0.45 } else { 0.95 })
                } else {
                    gfx::white(if dis { 0.2 } else { 0.45 })
                };
                let face = if *active { Face::B } else { Face::M };
                g.text(label, face, lpx, col, lx, ly, lw_, lh, align, 1, true);
                if !dis {
                    hit_clipped(
                        hits,
                        lx,
                        ly - ts.p(2.0),
                        lw_,
                        lh + ts.p(4.0),
                        Act::SliderPreset(*id, value),
                        clip_top,
                        clip_bottom,
                    );
                }
            }
        }
        RowKind::Pills { title, desc, group, options, placement } => {
            let tl = draw_title(title, inner, gfx::white(1.0));
            let dy = top + tl as f32 * tlh + ts.p(3.0);
            draw_desc(desc, dy, gfx::white(0.58));
            let dlines = if desc.is_empty() { 0 } else { wrap_lines(g, desc, Face::R, dpx, inner, 32) };
            let mut cy = dy + dlines as f32 * dlh + ts.p(12.0);
            if desc.is_empty() {
                cy = top + tl as f32 * tlh + ts.p(12.0);
            }
            if *placement {
                cy += ts.p(4.0);
                let bh = ts.p(32.0);
                let gap = ts.p(8.0);
                let ppx = ts.f(12.0);
                let widths = fit_pill_widths(g, options, ppx, inner, gap, ts.p(12.0));
                let total_w: f32 = widths.iter().sum::<f32>()
                    + gap * options.len().saturating_sub(1) as f32;
                let mut px_ = x0 + (inner - total_w) / 2.0;
                for (i, (label, value, active)) in options.iter().enumerate() {
                    let pw = widths[i];
                    let act = Act::Pill(group, value.clone());
                    let hov = is_hover(app, &act);
                    let bg = if *active {
                        gfx::white(0.97)
                    } else if hov {
                        gfx::white(0.10)
                    } else {
                        gfx::white(0.06)
                    };
                    g.fill_round(px_, cy, pw, bh, bh / 2.0, bg);
                    let col = if *active {
                        gfx::rgb(0, 1.0)
                    } else if hov {
                        gfx::white(0.95)
                    } else {
                        gfx::white(0.72)
                    };
                    let face = if *active { Face::SB } else { Face::M };
                    g.text(label, face, ppx, col, px_ + ts.p(4.0), cy, pw - ts.p(8.0), bh, 1, 1, true);
                    hit_clipped(hits, px_, cy, pw, bh, act, clip_top, clip_bottom);
                    px_ += pw + gap;
                }
            } else {
                let ppx = ts.f(12.0);
                let ph = ts.p(12.0) + ppx * 1.45;
                draw_pill_options(
                    app, g, hits, ts, group, options, x0, cy, inner, ph, ppx, ph / 2.0,
                    clip_top, clip_bottom,
                );
            }
        }
        RowKind::Beacon { title, desc, on, options } => {
            let tl = draw_title(title, inner - ts.p(46.0), gfx::white(1.0));
            let dy = top + tl as f32 * tlh + ts.p(3.0);
            draw_desc(desc, dy, gfx::white(0.58));
            let dlines = if desc.is_empty() {
                0
            } else {
                wrap_lines(g, desc, Face::R, dpx, inner, 32)
            };
            let key = "showCopyIndicator";
            let act = Act::Toggle(key);
            let tw = ts.p(36.0);
            let th = ts.p(20.0);
            let tx = x0 + inner - tw;
            let ty = top + (tlh - th) / 2.0;
            draw_switch(g, app, ts, key, *on, false, is_hover(app, &act), tx, ty, tw, th);
            hit_clipped(hits, cx, ry, cw, row.h, act, clip_top, clip_bottom);
            let ppx = ts.f(12.0);
            let ph = ts.p(12.0) + ppx * 1.45;
            let cy = dy + dlines as f32 * dlh + ts.p(12.0);
            draw_pill_options(
                app, g, hits, ts, "copyStyle", options, x0, cy, inner, ph, ppx, ph / 2.0,
                clip_top, clip_bottom,
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Preview flyout
// ---------------------------------------------------------------------------

fn push_extra(app: &mut App, x: f32, y: f32, w: f32, h: f32, r: i32) {
    let wx = (x + app.hit_dx as f32).round() as i32;
    let wy = (y + app.hit_dy as f32).round() as i32;
    app.extra_regions.push((
        RECT {
            left: wx,
            top: wy,
            right: wx + w.round() as i32,
            bottom: wy + h.round() as i32,
        },
        r,
        r,
        r,
        r,
    ));
}

/// Title shown in the preview header: file name with its extension, the
/// count for a stack, or a short label for other item kinds.
fn preview_title(app: &App, it: &Item) -> String {
    let style = app.card_style_of(it);
    match &it.data {
        Kind::Files { paths } => {
            if paths.len() == 1 {
                mediainfo::file_name_of(&paths[0])
            } else {
                plural(app, "count.files", paths.len())
            }
        }
        Kind::Image { .. } => {
            mediainfo::image_display_name(
                &format!("{}.png", it.id),
                it.captured_at,
                true,
                &app.i18n,
            )
        }
        Kind::Text { text, .. } => match style {
            CardStyle::Link => mediainfo::parse_url_info(text).domain,
            CardStyle::Color => app.color_format(text, 0),
            CardStyle::Code => app.i18n.t("badge.code"),
            _ => app.i18n.t("badge.text"),
        },
    }
}

/// Everything `draw_preview_body` needs for one frame.
#[derive(Clone, Copy)]
struct PreviewBody<'a> {
    id: &'a str,
    it: &'a Item,
    style: CardStyle,
    is_color: bool,
    x: f32,
    w: f32,
    ix: f32,
    iw: f32,
    ts: TS,
    view_top: f32,
    view_bottom: f32,
    sy: f32,
    content_h: f32,
    paths: &'a [String],
    single_thumb: &'a Option<Rc<Thumb>>,
    text_lines: &'a Rc<Vec<String>>,
    file_cards: &'a [(usize, f32, f32, f32, f32)],
    /// When set, only this file card is drawn (live overlay on the cache).
    only_file: Option<usize>,
    /// When true, hover highlight is left out (used for the cached body; the
    /// hovered card is drawn live on top instead).
    no_hover: bool,
}

/// FNV-1a hash of the item data the preview body depends on.
fn preview_data_hash(it: &Item) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |s: &str| {
        for b in s.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    };
    match &it.data {
        Kind::Text { text, .. } => mix(text.as_ref()),
        Kind::Image { image_id, .. } => mix(image_id.as_ref()),
        Kind::Files { paths } => {
            for p in paths {
                mix(p.as_str());
            }
        }
    }
    mix(it.id.as_str());
    h
}

/// Cache key of the extended view's cached body bitmap.
fn pbody_key(
    app: &App,
    id: &str,
    it: &Item,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    content_h: f32,
    view_top: f32,
    view_h: f32,
) -> crate::app::PreviewCacheKey {
    crate::app::PreviewCacheKey {
        id: id.to_string(),
        data: preview_data_hash(it),
        scale: (app.scale as f32).to_bits(),
        fs: (app.settings.font_size_scale as f32).to_bits(),
        x: x.to_bits(),
        y: y.to_bits(),
        w: w.to_bits(),
        h: h.to_bits(),
        content_h: content_h.to_bits(),
        view_top: view_top.to_bits(),
        view_h: view_h.to_bits(),
        thumb_gen: app.thumb_gen,
        top: app.is_top(),
        right: app.is_right(),
        reduce: app.settings.reduce_motion,
    }
}

/// File index whose card inside the open view plays its copy animation right
/// now, or None. During that second the copy card is left out of the cached
/// body and drawn live over the cache, so frames stay cheap.
fn copying_sub_of(app: &App, id: &str, now: f64) -> Option<usize> {
    if app.copied_id.as_deref() != Some(id) || app.copied_at <= 0.0 {
        return None;
    }
    let e = now - app.copied_at;
    if e < 0.0 || e >= crate::app::COPY_ANIM_SECS {
        return None;
    }
    app.copied_sub
}

/// Renders the whole scroll body once into a transparent layer bitmap of
/// `cw` x `ch` pixels (top-left = blade-local `(b.x, b.view_top)`).
fn build_pbody_cache(
    app: &mut App,
    b: &PreviewBody,
    cw: i32,
    ch: i32,
    key: crate::app::PreviewCacheKey,
) {
    app.pbody.clear();
    let n = (cw as usize).saturating_mul(ch as usize);
    if n == 0 || n > 4_000_000 {
        return;
    }
    let mut pixels: Vec<u32> = vec![0u32; n];
    let Some((g, bmp)) = Gfx::new_layer(pixels.as_mut_ptr() as *mut std::ffi::c_void, cw, ch) else {
        return;
    };
    g.clear(0);
    g.set_base(-b.x, -b.view_top);
    let cb = PreviewBody {
        sy: b.view_top + b.ts.p(14.0),
        view_bottom: b.view_top + ch as f32,
        ..*b
    };
    let mut scratch: Vec<Hot> = Vec::new();
    draw_preview_body(app, &g, &mut scratch, &cb);
    drop(g);
    app.pbody.pixels = pixels;
    app.pbody.bmp = bmp;
    app.pbody.w = cw;
    app.pbody.h = ch;
    app.pbody.key = Some(key);
}

/// Hit boxes of the multi-file body when it is drawn from the cache.
#[allow(clippy::too_many_arguments)]
fn preview_body_hits_cached(
    app: &App,
    hits: &mut Vec<Hot>,
    id: &str,
    paths: &[String],
    file_cards: &[(usize, f32, f32, f32, f32)],
    x: f32,
    w: f32,
    ix: f32,
    ts: TS,
    sy: f32,
    view_top: f32,
    view_bottom: f32,
) {
    if paths.len() < 2 {
        return;
    }
    for &(i, rx_, ry_, rw_, rh_) in file_cards {
        let cx_ = ix + rx_;
        let cy_ = sy + ry_;
        if cy_ > view_bottom + ts.p(24.0) || cy_ + rh_ < view_top - ts.p(24.0) {
            continue;
        }
        let file_act = Act::PreviewFile(id.to_string(), i);
        let copy_act = Act::PreviewCopy(id.to_string(), i);
        hit_box(hits, cx_, cy_, rw_, rh_, file_act.clone(), x, view_top, x + w, view_bottom);
        if is_hover(app, &file_act) || is_hover(app, &copy_act) {
            let cbtn = ts.p(24.0);
            let bx = cx_ + rw_ - ts.p(8.0) - cbtn;
            let by2 = cy_ + ts.p(8.0);
            hit_box(hits, bx, by2, cbtn, cbtn, copy_act, x, view_top, x + w, view_bottom);
        }
    }
}

fn draw_preview_flyout(app: &mut App, g: &Gfx, hits: &mut Vec<Hot>) {
    draw_preview_flyout_ex(app, g, hits, false);
}

fn draw_preview_flyout_ex(app: &mut App, g: &Gfx, hits: &mut Vec<Hot>, fast: bool) {
    let Some(id) = app.preview_id.clone() else {
        // The flyout is gone: release its cached body bitmap and text layout.
        app.pbody.clear();
        app.preview_text_cache.borrow_mut().clear();
        return;
    };
    let Some(it) = get_item(app, &id) else { return };
    let s = app.scale as f32;
    let ts = TS {
        s,
        fs: app.settings.font_size_scale as f32,
    };
    let closing = app.preview_closing;
    let reduce = app.settings.reduce_motion;
    let now = anim::now();
    let o = if reduce {
        1.0f32
    } else {
        anim::preview_spring(((now - app.preview_in_at) / 0.50).clamp(0.0, 1.0))
    };
    let c = if closing {
        if reduce {
            1.0
        } else {
            anim::ease_in(((now - app.preview_out_at) / 0.17).clamp(0.0, 1.0)) as f32
        }
    } else {
        0.0
    };
    if closing && reduce {
        return;
    }
    if closing && c >= 0.999 {
        return;
    }
    let gap = ts.p(12.0);
    let top = app.is_top();
    let right = app.is_right();
    // Top dock: a 440 flyout sits under the card like the original, not
    // across the whole dock. Side docks keep the 440 flyout beside the blade.
    let w = if top {
        (440.0 * s).min(app.blade_w - ts.p(24.0)).max(ts.p(200.0))
    } else {
        440.0 * s
    };
    let style = app.card_style_of(&it);
    let is_color = style == CardStyle::Color;

    // ---- measure the body so the panel fits its content -------------------
    let pad_x = ts.p(20.0);
    let ix_off = pad_x;
    let iw = (w - 2.0 * pad_x).max(10.0);
    let head_top = ts.p(14.0);
    let head_h = ts.p(30.0);
    // Same rhythm as the original flyout: 14 px above the body, 20 px below.
    let body_pad = ts.p(14.0);
    let bottom_pad = ts.p(20.0);
    let max_h = if top {
        ts.p(460.0)
    } else {
        (app.blade_h - ts.p(8.0)).max(ts.p(150.0))
    };

    // Pre-computed pieces for text / files bodies.
    let mut text_lines: Rc<Vec<String>> = Rc::new(Vec::new());
    let mut paths: &[String] = &[];
    let mut single_thumb: Option<Rc<Thumb>> = None;
    let mut content_h = 0.0f32;
    // Multi-file cards: (file index, x, y, width, height) from the body origin.
    let mut file_cards: Vec<(usize, f32, f32, f32, f32)> = Vec::new();

    if let Kind::Text { text, .. } = &it.data {
        if is_color {
            content_h = ts.p(132.0) + ts.p(12.0) + 3.0 * (ts.p(38.0) - ts.p(4.0)) + 2.0 * ts.p(4.0);
        } else {
            // Text and links show only the copied text, wrapped as it is.
            let face = if style == CardStyle::Code { Face::Mono } else { Face::R };
            let px = ts.f(13.5);
            let bucket = (
                (iw * 100.0).round() as i32,
                (px * 100.0).round() as i32,
                matches!(face, Face::Mono),
            );
            let cached = app
                .preview_text_cache
                .borrow()
                .get(&bucket)
                .and_then(|m| m.get(id.as_str()))
                .cloned();
            text_lines = match cached {
                Some(lines) => lines,
                None => {
                    let lines = Rc::new(g.wrap(text.trim(), face, px, iw, 200));
                    let mut c = app.preview_text_cache.borrow_mut();
                    if c.len() >= 64 {
                        c.clear();
                    }
                    let m = c.entry(bucket).or_default();
                    if m.len() >= 16 {
                        m.clear();
                    }
                    m.insert(id.clone(), lines.clone());
                    lines
                }
            };
            content_h = text_lines.len().max(1) as f32 * (px * 1.5) + ts.p(4.0);
        }
    }
    if let Kind::Image { image_id, .. } = &it.data {
        let image_id = image_id.clone();
        app.ensure_thumb(&id, &image_id);
        content_h = match app.thumbs.get(&id) {
            Some(th) if th.w > 0 => (iw * th.h as f32 / th.w as f32).max(ts.p(60.0)),
            _ => ts.p(200.0),
        };
    }
    if let Kind::Files { paths: all } = &it.data {
        paths = all.as_slice();
        if paths.len() == 1 {
            let pth = &paths[0];
            if app.file_meta(pth).is_image {
                single_thumb = app.ensure_file_thumb(pth);
            }
            if let Some(th) = &single_thumb {
                content_h = (iw * th.h as f32 / th.w.max(1) as f32).max(ts.p(80.0));
            } else {
                content_h = ts.p(104.0);
            }
        } else {
            // Cards like the original flyout: image files in one column,
            // other files in a two-column grid. Art, name, kind + size.
            let gap = ts.p(10.0);
            let any_img = paths.iter().any(|p_| app.file_meta(p_).is_image);
            let cols = if any_img { 1 } else { 2 };
            let card_w = if cols == 1 { iw } else { (iw - gap) / 2.0 };
            let mut hs: Vec<f32> = Vec::with_capacity(paths.len());
            for pth in paths {
                let is_img = app.file_meta(pth).is_image;
                let ch_ = if is_img {
                    ts.p(12.0) + if cols == 1 { ts.p(220.0) } else { ts.p(110.0) } + ts.p(8.0) + ts.p(30.0)
                } else {
                    let name = mediainfo::file_name_of(pth);
                    let npx = ts.f(13.0);
                    let nlh = npx * 1.35;
                    let nlines = g.wrap(&name, Face::M, npx, card_w - ts.p(24.0), 2).len().max(1);
                    ts.p(16.0) + ts.p(88.0) + ts.p(8.0) + nlines as f32 * nlh + ts.p(6.0) + ts.p(30.0)
                };
                hs.push(ch_);
            }
            let mut ry = 0.0f32;
            let mut i = 0usize;
            while i < paths.len() {
                if cols == 1 {
                    file_cards.push((i, 0.0, ry, card_w, hs[i]));
                    ry += hs[i] + gap;
                    i += 1;
                } else {
                    let row_h = if i + 1 < paths.len() { hs[i].max(hs[i + 1]) } else { hs[i] };
                    file_cards.push((i, 0.0, ry, card_w, row_h));
                    if i + 1 < paths.len() {
                        file_cards.push((i + 1, card_w + gap, ry, card_w, row_h));
                    }
                    ry += row_h + gap;
                    i += 2;
                }
            }
            content_h = (ry - gap).max(ts.p(60.0));
        }
    }

    let natural_h = head_top + head_h + body_pad + content_h + bottom_pad;
    let h = natural_h.clamp(ts.p(150.0), max_h);
    // Card centre of the previewed item (from the last frame's hits): places
    // the top-dock flyout under its card and sets the open scale origin.
    let mut card_c: Option<(f32, f32)> = None;
    for hh in app.hot.iter() {
        let mine = match &hh.act {
            Act::Card(i) | Act::PinBtn(i) | Act::DeleteBtn(i) | Act::PreviewBtn(i) => i == &id,
            _ => false,
        };
        if mine {
            card_c = Some((
                (hh.rect.left + hh.rect.right) as f32 * 0.5,
                (hh.rect.top + hh.rect.bottom) as f32 * 0.5,
            ));
            break;
        }
    }
    let x = if top {
        let cx = card_c.map(|(c, _)| c).unwrap_or(app.blade_w * 0.5);
        (cx - w / 2.0).clamp(ts.p(12.0), (app.blade_w - w - ts.p(12.0)).max(ts.p(12.0)))
    } else if right {
        -gap - w
    } else {
        app.blade_w + gap
    };
    let y = if top {
        app.blade_h + gap
    } else {
        ((app.blade_h - h) * 0.5).max(ts.p(4.0))
    };

    // Motion: grows out of the card that opened it. Opening uses the spring
    // (scale 0.94 -> 1 and a short slide toward the blade), closing a quick
    // ease-in to scale 0.97 and a small slide, both with an opacity fade.
    let scale = if closing { 1.0 - 0.03 * c } else { 0.94 + 0.06 * o };
    let slide_px = if closing {
        8.0 * c
    } else if top {
        12.0 * (1.0 - o)
    } else {
        14.0 * (1.0 - o)
    };
    let (shift_x, shift_y) = if top {
        (0.0, -slide_px * s)
    } else if right {
        (slide_px * s, 0.0)
    } else {
        (-slide_px * s, 0.0)
    };
    let fade = if closing {
        1.0 - c
    } else if reduce {
        1.0
    } else {
        anim::ease_out(((now - app.preview_in_at) / 0.18).clamp(0.0, 1.0)) as f32
    };
    // Scale origin sits on the card's side of the panel (card x for the top
    // dock, card y for the side docks), like the original inline origin.
    let ox = if top {
        card_c.map(|(cx, _)| (cx - x).clamp(0.0, w)).unwrap_or(w * 0.5)
    } else if right {
        w
    } else {
        0.0
    };
    let oy = if top {
        0.0
    } else {
        card_c.map(|(_, cy)| (cy - y).clamp(0.0, h)).unwrap_or(h * 0.5)
    };
    let rx = x + ox * (1.0 - scale) + shift_x;
    let ry = y + oy * (1.0 - scale) + shift_y;
    let rw = w * scale;
    let rh = h * scale;

    // Draw straight to the backbuffer with a world transform. No offscreen
    // bitmap and no scaled blit: the fade is a single dark overlay instead.
    let rad = ts.p(20.0);
    let fading = !reduce && fade < 0.999;
    let zooming = !reduce && (scale < 0.9999 || shift_x.abs() + shift_y.abs() > 0.01);
    let zoom_st = if zooming {
        let st = g.save_state();
        g.translate((x + ox) * (1.0 - scale) + shift_x, (y + oy) * (1.0 - scale) + shift_y);
        g.scale_world(scale);
        Some(st)
    } else {
        None
    };

    // True black rounded panel, no square shadow halo.
    push_extra(app, rx, ry, rw, rh, (rad * scale).round() as i32);
    let wx = (rx + app.hit_dx as f32).round() as i32;
    let wy = (ry + app.hit_dy as f32).round() as i32;
    app.preview_screen_rect = RECT {
        left: app.win_rect.left + wx,
        top: app.win_rect.top + wy,
        right: app.win_rect.left + wx + rw.round() as i32,
        bottom: app.win_rect.top + wy + rh.round() as i32,
    };
    g.fill_round(x, y, w, h, rad, gfx::rgb(0, 1.0));
    let st = g.save_state();
    g.clip_corners(x, y, w, h, rad, rad, rad, rad);
    g.gradient_v(x, y, w, ts.p(72.0), gfx::white(0.035), gfx::white(0.0));

    let ix = x + ix_off;

    // ---- body viewport and scroll state ------------------------------------
    // The scroll viewport runs from the header bottom to the panel bottom,
    // like `.pf-scroll` in the original CSS (its padding is inside the
    // scroll area). The top and bottom black fades sit on these two edges.
    let view_top = y + head_top + head_h;
    let view_bottom = y + h;
    let view_h = (view_bottom - view_top).max(ts.p(20.0));
    let body_top = view_top + body_pad;
    let max_scroll = ((body_pad + content_h + bottom_pad - view_h).max(0.0)).ceil() as i32;
    app.preview_max_scroll = max_scroll;
    app.preview_scroll = app.preview_scroll.clamp(0.0, max_scroll as f64);
    app.preview_scroll_vis = app.preview_scroll_vis.clamp(0.0, max_scroll as f64);
    let scroll_vis = if app.settings.reduce_motion {
        app.preview_scroll
    } else {
        app.preview_scroll_vis
    } as f32;
    let swap_p = if reduce || app.preview_swap_at <= 0.0 {
        1.0
    } else {
        anim::ease_out(((now - app.preview_swap_at) / 0.22).clamp(0.0, 1.0)) as f32
    };
    let swap_dy = if closing { 0.0 } else { 4.0 * s * (1.0 - swap_p) };
    let sy = body_top - scroll_vis + swap_dy;

    // Fast frames (scroll, open / close zoom, swap) copy the body from a
    // cached transparent bitmap rendered once, instead of redrawing every
    // card, photo and text line. Full frames draw it live.
    let copying_sub = copying_sub_of(app, &id, now);
    // File card under the pointer: the cached body has no hover highlights,
    // so that one card is drawn live on top. Hover changes therefore never
    // rebuild the cached body.
    let hover_sub = match &app.hover_act {
        Some(Act::PreviewFile(hid, i)) | Some(Act::PreviewCopy(hid, i)) if hid == &id => Some(*i),
        _ => None,
    };
    let mut drew_cached = false;
    if fast && !is_color && swap_p >= 0.999 {
        let cw = w.ceil() as i32 + 1;
        let ch = (body_pad + content_h).ceil() as i32 + 1;
        if cw > 8 && ch > 8 && (cw as i64) * (ch as i64) <= 3_000_000 {
            let key = pbody_key(app, &id, &it, x, y, w, h, content_h, view_top, view_h);
            if app.pbody.key.as_ref() != Some(&key) {
                let b = PreviewBody {
                    id: &id,
                    it: &it,
                    style,
                    is_color,
                    x,
                    w,
                    ix,
                    iw,
                    ts,
                    view_top,
                    view_bottom,
                    sy: body_top,
                    content_h,
                    paths,
                    single_thumb: &single_thumb,
                    text_lines: &text_lines,
                    file_cards: &file_cards,
                    only_file: None,
                    no_hover: true,
                };
                build_pbody_cache(app, &b, cw, ch, key);
            }
            if !app.pbody.bmp.is_null() && app.pbody.w == cw && app.pbody.h == ch {
                let dx = if zooming { x } else { x.round() };
                // The cache's top-left is the viewport top, so the body lines
                // up with the live body at every scroll offset.
                let dy = view_top - scroll_vis;
                let dy = if zooming { dy } else { dy.round() };
                // Draw only the part of the cached body inside the scroll
                // viewport. The clip is applied through the source rectangle,
                // so the taller bitmap can never paint over the header.
                g.draw_cached_clipped(
                    app.pbody.bmp,
                    cw,
                    ch,
                    dx,
                    dy,
                    (x, view_top, w, view_h),
                    zooming,
                );
                preview_body_hits_cached(
                    app,
                    hits,
                    &id,
                    paths,
                    &file_cards,
                    x,
                    w,
                    ix,
                    ts,
                    sy,
                    view_top,
                    view_bottom,
                );
                // Live card overlays: the hovered card and the card playing
                // its copy animation. The cached body stays untouched, so a
                // copy animation never rebuilds it.
                for idx in [hover_sub.filter(|i| Some(*i) != copying_sub), copying_sub]
                    .into_iter()
                    .flatten()
                {
                    let Some(&(_, rx_, ry_, rw_, rh_)) = file_cards.iter().find(|c| c.0 == idx)
                    else {
                        continue;
                    };
                    let cx_ = ix + rx_;
                    let cy_ = sy + ry_;
                    if cy_ > view_bottom + ts.p(24.0) || cy_ + rh_ < view_top - ts.p(24.0) {
                        continue;
                    }
                    let ob = PreviewBody {
                        id: &id,
                        it: &it,
                        style,
                        is_color,
                        x,
                        w,
                        ix,
                        iw,
                        ts,
                        view_top,
                        view_bottom,
                        sy,
                        content_h,
                        paths,
                        single_thumb: &single_thumb,
                        text_lines: &text_lines,
                        file_cards: &file_cards,
                        only_file: Some(idx),
                        no_hover: false,
                    };
                    let mut scratch: Vec<Hot> = Vec::new();
                    let bst = g.save_state();
                    g.clip_rect(x, view_top, w, view_h);
                    if Some(idx) == copying_sub {
                        // Clear the cached card first: the press animation
                        // shrinks the live card and the gap must show the
                        // panel background.
                        g.fill_round(cx_, cy_, rw_, rh_, ts.p(16.0), gfx::rgb(0, 1.0));
                    }
                    draw_preview_body(app, g, &mut scratch, &ob);
                    g.restore_state(bst);
                }
                drew_cached = true;
            }
        }
    }
    if !drew_cached {
        let b = PreviewBody {
            id: &id,
            it: &it,
            style,
            is_color,
            x,
            w,
            ix,
            iw,
            ts,
            view_top,
            view_bottom,
            sy,
            content_h,
            paths,
            single_thumb: &single_thumb,
            text_lines: &text_lines,
            file_cards: &file_cards,
            only_file: None,
            no_hover: false,
        };
        let bst = g.save_state();
        g.clip_rect(x, view_top, w, view_h);
        draw_preview_body(app, g, hits, &b);
        g.restore_state(bst);
    }
    // Soft fades at the header bottom and the panel bottom + slim scrollbar.
    let fade_h = ts.p(18.0).min(view_h * 0.35);
    let top_f = (app.preview_scroll_vis / 12.0).clamp(0.0, 1.0) as f32;
    let bot_f = ((max_scroll as f64 - app.preview_scroll_vis) / 12.0).clamp(0.0, 1.0) as f32;
    if top_f > 0.001 || bot_f > 0.001 {
        let fst = g.save_state();
        g.clip_rect(x, view_top, w, view_h);
        if top_f > 0.001 {
            g.gradient_v(x, view_top, w, fade_h, gfx::black(0.98 * top_f), gfx::black(0.0));
        }
        if bot_f > 0.001 {
            g.gradient_v(x, view_bottom - fade_h, w, fade_h, gfx::black(0.0), gfx::black(0.98 * bot_f));
        }
        g.restore_state(fst);
    }
    // Content swap: the new item's body fades in while settling up by 4 px.
    if swap_p < 0.999 {
        let cst = g.save_state();
        g.clip_rect(x, view_top, w, view_h);
        g.fill_rect(x, view_top, w, view_h, gfx::black(1.0 - swap_p));
        g.restore_state(cst);
    }
    if max_scroll > 0 {
        let track_x = x + w - ts.p(7.0);
        let track_y = view_top + ts.p(4.0);
        let track_h = (view_h - ts.p(8.0)).max(1.0);
        let frac = (view_h / content_h.max(1.0)).clamp(0.15, 1.0);
        let thumb_h = (track_h * frac).max(ts.p(18.0)).min(track_h);
        let prog = (scroll_vis / max_scroll as f32).clamp(0.0, 1.0);
        let ty = track_y + (track_h - thumb_h) * prog;
        g.fill_round(track_x, ty, ts.p(3.0), thumb_h, ts.p(1.5), gfx::white(0.24));
    }

    // ---- header: kind icon, title and X -----------------------------------
    // Drawn last so the title and close button can never be covered by the
    // scrolling body, whatever happens inside the scroll viewport.
    let hicon = match &it.data {
        Kind::Text { .. } => match style {
            CardStyle::Link => "link",
            CardStyle::Color => "palette",
            _ => "textT",
        },
        Kind::Image { .. } => "image",
        Kind::Files { .. } => "files",
    };
    let hisz = ts.p(14.0);
    g.draw_icon(
        hicon,
        ix,
        y + head_top + (head_h - hisz) / 2.0,
        hisz,
        0xFFFFFF,
        0.72,
    );
    let htx = ix + hisz + ts.p(8.0);
    let title = preview_title(app, &it);
    g.text(
        &title,
        Face::SB,
        ts.f(13.5),
        gfx::white(0.94),
        htx,
        y + head_top,
        (iw - hisz - ts.p(8.0) - ts.p(40.0)).max(ts.p(20.0)),
        head_h,
        0,
        1,
        true,
    );
    let close_act = Act::PreviewClose;
    let cb = ts.p(30.0);
    let cbx = x + w - ts.p(12.0) - cb;
    let cby = y + head_top + (head_h - cb) / 2.0;
    if is_hover(app, &close_act) {
        g.fill_circle(cbx + cb / 2.0, cby + cb / 2.0, cb / 2.0, gfx::white(0.12));
    }
    let xisz = ts.p(13.0);
    g.draw_icon("x", cbx + (cb - xisz) / 2.0, cby + (cb - xisz) / 2.0, xisz, 0xFFFFFF, 0.82);
    hit_rect(hits, cbx, cby, cb, cb, close_act);

    g.restore_state(st);
    if fading {
        g.fill_round(x, y, w, h, rad, gfx::black(1.0 - fade));
    }
    if let Some(zst) = zoom_st {
        g.restore_state(zst);
    }
}

/// Paints the scrollable body of the extended view (colour swatches, text,
/// image, file cards) with the body origin at `sy` and the scroll viewport
/// between `view_top` and `view_bottom`.
fn draw_preview_body(app: &mut App, g: &Gfx, hits: &mut Vec<Hot>, b: &PreviewBody) {
    let PreviewBody {
        id,
        it,
        style,
        is_color,
        x,
        w,
        ix,
        iw,
        ts,
        view_top,
        view_bottom,
        sy,
        content_h,
        paths,
        single_thumb,
        text_lines,
        file_cards,
        only_file,
        no_hover,
    } = *b;
    let _ = (is_color, iw, content_h);
    match &it.data {
        Kind::Text { text, .. } if is_color => {
            if let Some(ci) = mediainfo::parse_color(text) {
                let sw_h = ts.p(132.0);
                g.fill_round(ix, sy, iw, sw_h, ts.p(14.0), gfx::rgba(ci.r, ci.g, ci.b, ci.a));
                g.stroke_round(ix, sy, iw, sw_h, ts.p(14.0), gfx::white(0.10), 1.0 * ts.s);
                let sw_val = app.color_format(text, 0);
                let sw_col = if ci.is_light {
                    gfx::rgb(0x111827, 1.0)
                } else {
                    gfx::white(0.97)
                };
                g.text(
                    &sw_val,
                    Face::MonoB,
                    ts.f(22.0),
                    sw_col,
                    ix + ts.p(16.0),
                    sy,
                    iw - ts.p(32.0),
                    sw_h,
                    1,
                    1,
                    true,
                );
                let mut ry = sy + sw_h + ts.p(12.0);
                let row_h = ts.p(38.0);
                let formats: [(&str, u8); 3] = [("HEX", 0), ("RGB", 1), ("HSL", 2)];
                for (name, which) in formats {
                    let act = Act::PreviewFormat(which);
                    let hov = is_hover(app, &act);
                    g.fill_round(ix, ry, iw, row_h - ts.p(4.0), ts.p(10.0), gfx::white(if hov { 0.10 } else { 0.055 }));
                    g.text(name, Face::SB, ts.f(11.0), gfx::white(0.45), ix + ts.p(12.0), ry, ts.p(50.0), row_h - ts.p(4.0), 0, 1, false);
                    let val = app.color_format(text, which);
                    g.text(&val, Face::MonoB, ts.f(12.0), gfx::white(0.95), ix + ts.p(54.0), ry, iw - ts.p(54.0) - ts.p(40.0), row_h - ts.p(4.0), 0, 1, true);
                    let done = app.copied_id.as_deref() == Some(id) && app.copied_fmt == Some(which);
                    g.draw_icon(
                        if done { "check" } else { "copy" },
                        ix + iw - ts.p(32.0),
                        ry + (row_h - ts.p(4.0) - ts.p(14.0)) / 2.0,
                        ts.p(14.0),
                        if done { C_GREEN } else { 0xFFFFFF },
                        if done || hov { 1.0 } else { 0.6 },
                    );
                    hit_box(hits, ix, ry, iw, row_h - ts.p(4.0), act, x, view_top, x + w, view_bottom);
                    ry += row_h;
                }
            }
        }
        Kind::Text { .. } => {
            let face = if style == CardStyle::Code { Face::Mono } else { Face::R };
            let px = ts.f(13.5);
            let lh = px * 1.5;
            let mut ty = sy;
            for line in text_lines.iter() {
                g.text(line, face, px, gfx::white(0.92), ix, ty, iw, lh, 0, 1, false);
                ty += lh;
            }
        }
        Kind::Image { .. } => {
            if let Some(th) = app.thumbs.get(id).cloned() {
                let dh = content_h;
                let k = (iw / th.w.max(1) as f32).min(dh / th.h.max(1) as f32);
                let dw = th.w as f32 * k;
                let dhh = th.h as f32 * k;
                g.draw_bitmap_round(
                    th.bmp,
                    th.w,
                    th.h,
                    ix + (iw - dw) / 2.0,
                    sy + (dh - dhh) / 2.0,
                    dw,
                    dhh,
                    ts.p(12.0),
                );
            }
        }
        Kind::Files { .. } if paths.len() == 1 => {
            let pth = &paths[0];
            let meta = app.file_meta(pth);
            let (is_dir, kind) = (meta.is_dir, meta.kind);
            let ccx = x + w / 2.0;
            if let Some(th) = &single_thumb {
                let dh = content_h;
                let k = (iw / th.w.max(1) as f32).min(dh / th.h.max(1) as f32);
                let dw = th.w as f32 * k;
                let dhh = th.h as f32 * k;
                g.draw_bitmap_round(
                    th.bmp,
                    th.w,
                    th.h,
                    ix + (iw - dw) / 2.0,
                    sy + (dh - dhh) / 2.0,
                    dw,
                    dhh,
                    ts.p(12.0),
                );
            } else {
                let isz = ts.p(104.0);
                let art = file_art_for(kind.kind, is_dir);
                g.draw_asset(art, ccx - isz / 2.0, sy + (content_h - isz) / 2.0, isz, isz);
            }
        }
        Kind::Files { .. } => {
            for &(i, rx_, ry_, rw_, rh_) in file_cards {
                if let Some(only) = only_file {
                    if i != only {
                        continue;
                    }
                }
                let pth = &paths[i];
                let cx_ = ix + rx_;
                let cy_ = sy + ry_;
                if cy_ > view_bottom + ts.p(24.0) || cy_ + rh_ < view_top - ts.p(24.0) {
                    continue;
                }
                let file_act = Act::PreviewFile(it.id.clone(), i);
                let copy_act = Act::PreviewCopy(it.id.clone(), i);
                let copy_el = copied_elapsed(app, &it.id, Some(i));
                let hov = !no_hover && copy_el.is_none() && (is_hover(app, &file_act) || is_hover(app, &copy_act));
                let wst = if let Some(el) = copy_el {
                    let k = copy_press_scale(el);
                    if k < 0.9995 {
                        let st = g.save_state();
                        let ccx = cx_ + rw_ / 2.0;
                        let ccy = cy_ + rh_ / 2.0;
                        g.set_scale_about(ccx, ccy, k);
                        Some(st)
                    } else {
                        None
                    }
                } else {
                    None
                };
                g.fill_round(cx_, cy_, rw_, rh_, ts.p(16.0), gfx::rgb(if hov { C_SIMPLE_HOVER } else { C_SIMPLE }, 1.0));
                if hov {
                    g.stroke_round(cx_, cy_, rw_, rh_, ts.p(16.0), gfx::white(0.10), 1.0 * ts.s);
                }
                let meta = app.file_meta(pth);
                let (bytes, is_dir, kind, is_img) = (meta.bytes, meta.is_dir, meta.kind, meta.is_image);
                let footer_h = ts.p(30.0);
                if is_img {
                    let pad = ts.p(6.0);
                    let tw_ = (rw_ - 2.0 * pad).max(8.0);
                    let th_ = (rh_ - ts.p(12.0) - ts.p(8.0) - footer_h).max(ts.p(20.0));
                    if let Some(th) = app.ensure_file_thumb(pth) {
                        g.fill_round(cx_ + pad, cy_ + pad, tw_, th_, ts.p(11.0), gfx::rgb(0x222222, 1.0));
                        g.draw_bitmap_cover_round(th.bmp, th.w, th.h, cx_ + pad, cy_ + pad, tw_, th_, ts.p(11.0));
                    } else {
                        let isz = ts.p(72.0);
                        g.draw_asset("file_image", cx_ + (rw_ - isz) / 2.0, cy_ + pad + (th_ - isz) / 2.0, isz, isz);
                    }
                } else {
                    let isz = ts.p(88.0);
                    let art = file_art_for(kind.kind, is_dir);
                    g.draw_asset(art, cx_ + (rw_ - isz) / 2.0, cy_ + ts.p(16.0), isz, isz);
                    let name = mediainfo::file_name_of(pth);
                    let npx = ts.f(13.0);
                    let nlh = npx * 1.35;
                    let nlines = g.wrap(&name, Face::M, npx, rw_ - ts.p(24.0), 2);
                    let mut ny = cy_ + ts.p(16.0) + isz + ts.p(8.0);
                    for line in nlines.iter().take(2) {
                        g.text(line, Face::M, npx, gfx::white(0.94), cx_ + ts.p(12.0), ny, rw_ - ts.p(24.0), nlh, 1, 1, true);
                        ny += nlh;
                    }
                }
                let fpx = ts.f(11.0);
                let flh = fpx * 1.3;
                let fy_ = cy_ + rh_ - footer_h + (footer_h - flh) / 2.0;
                let lab = if is_img {
                    app.i18n.t("badge.image")
                } else {
                    mediainfo::kind_badge(&app.i18n, kind.kind)
                };
                g.text(&lab, Face::SB, fpx, gfx::rgb(kind.color, 1.0), cx_ + ts.p(14.0), fy_, rw_ - ts.p(70.0), flh, 0, 1, true);
                if bytes > 0 && !is_dir {
                    let sz = mediainfo::fmt_bytes(&app.i18n, bytes);
                    g.text(&sz, Face::M, fpx, gfx::white(0.45), cx_ + rw_ - ts.p(74.0), fy_, ts.p(60.0), flh, 2, 1, true);
                }
                hit_box(hits, cx_, cy_, rw_, rh_, file_act.clone(), x, view_top, x + w, view_bottom);
                if let Some(st) = wst {
                    g.restore_state(st);
                }
                if hov {
                    let cbtn = ts.p(24.0);
                    let bx = cx_ + rw_ - ts.p(8.0) - cbtn;
                    let by2 = cy_ + ts.p(8.0);
                    let ah = is_hover(app, &copy_act);
                    g.fill_circle(bx + cbtn / 2.0, by2 + cbtn / 2.0, cbtn / 2.0, if ah { gfx::white(0.30) } else { gfx::black(0.60) });
                    let cisz = ts.p(12.0);
                    g.draw_icon("copy", bx + (cbtn - cisz) / 2.0, by2 + (cbtn - cisz) / 2.0, cisz, 0xFFFFFF, 0.92);
                    hit_box(hits, bx, by2, cbtn, cbtn, copy_act, x, view_top, x + w, view_bottom);
                }
                if let Some(el) = copy_el {
                    draw_copy_anim(g, cx_ + rw_ / 2.0, cy_ + rh_ / 2.0, (rw_.min(rh_) * 0.5).clamp(ts.p(36.0), ts.p(56.0)), el);
                }
            }
        }
    }
}


fn ellipsize(g: &Gfx, text: &str, face: Face, px: f32, maxw: f32) -> String {
    if g.measure(text, face, px) <= maxw {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let cand: String = chars[..mid].iter().collect::<String>() + "…";
        if g.measure(&cand, face, px) <= maxw {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let cand: String = chars[..lo].iter().collect::<String>() + "…";
    if g.measure(&cand, face, px) <= maxw {
        return cand;
    }
    "…".to_string()
}

fn draw_toasts(app: &App, g: &Gfx, hits: &mut Vec<Hot>) {
    if app.toasts.is_empty() {
        return;
    }
    let ts = TS {
        s: app.scale as f32,
        fs: app.settings.font_size_scale as f32,
    };
    let now = anim::now();
    let w = app.blade_w;
    let mut y = app.blade_h - ts.p(12.0) - ts.p(28.0) - ts.p(12.0);
    let px = ts.f(11.5);
    for (i, t) in app.toasts.iter().enumerate().rev() {
        let age = now - t.at;
        let dur = if t.error { 3.4 } else { 2.6 };
        if age < 0.0 || age > dur {
            continue;
        }
        let a_in = anim::ease_out((age / 0.18).min(1.0)) as f32;
        let a_out = if age > dur - 0.25 {
            ((dur - age) / 0.25).clamp(0.0, 1.0) as f32
        } else {
            1.0
        };
        let a = a_in.min(a_out).clamp(0.0, 1.0);
        let maxw = w - ts.p(36.0);
        let text = ellipsize(g, &t.text, Face::M, px, maxw - ts.p(24.0));
        let tw = g.measure(&text, Face::M, px);
        let bw = (tw + ts.p(24.0)).min(maxw);
        let bh = ts.p(32.0);
        let bx = (w - bw) / 2.0;
        let by = y - bh + (1.0 - a_in) * ts.p(8.0);
        let bg = if t.error {
            gfx::rgba(127, 29, 29, 0.96 * a)
        } else {
            gfx::rgba(30, 30, 32, 0.96 * a)
        };
        g.fill_round(bx, by, bw, bh, bh / 2.0, bg);
        g.stroke_round(bx, by, bw, bh, bh / 2.0, gfx::white(0.10 * a), 1.0 * ts.s);
        let col = if t.error {
            gfx::rgba(254, 202, 202, a)
        } else {
            gfx::white(0.95 * a)
        };
        g.text(&text, Face::M, px, col, bx, by, bw, bh, 1, 1, false);
        hit_rect(hits, bx, by, bw, bh, Act::DismissToast(i));
        y -= bh + ts.p(6.0);
    }
}

// ---------------------------------------------------------------------------
// Horizontal top dock (stick to top edge)
// ---------------------------------------------------------------------------

/// Width of a top-dock card: 210 px.
fn dock_card_width(ts: TS) -> f32 {
    ts.p(210.0)
}

fn draw_top_dock(app: &mut App, g: &Gfx, hits: &mut Vec<Hot>) {
    let s = app.scale as f32;
    let fs = app.settings.font_size_scale as f32;
    let ts = TS { s, fs };
    let w = app.blade_w;
    let visible_idx = app.visible_indices();
    // Header row: 40 px tall (filters left, search center, gear right).
    let row_y = ts.p(4.0);
    let row_h = ts.p(32.0);
    let filters: [(&str, &str); 5] = [
        ("all", "clockCounterClockwise"),
        ("text", "textT"),
        ("links", "link"),
        ("images", "image"),
        ("files", "files"),
    ];
    let sel = filters.iter().position(|(k, _)| *k == app.filter).unwrap_or(0);
    let track_x = ts.p(16.0);
    let track_w = ts.p(134.0);
    g.fill_round(track_x, row_y, track_w, row_h, row_h / 2.0, gfx::rgb(C_TRACK, 1.0));
    {
        let size = ts.p(26.0);
        let thumb_idx = if app.settings.reduce_motion {
            sel as f32
        } else {
            app.seg_thumb.x.clamp(0.0, 4.0) as f32
        };
        let held = app.seg_held == Some(sel);
        let grow = if held && !app.settings.reduce_motion { ts.p(1.6) } else { 0.0 };
        let tx = track_x + ts.p(3.0) + thumb_idx * ts.p(26.0);
        let ty = row_y + ts.p(3.0);
        g.fill_round(tx - grow, ty - grow, size + 2.0 * grow, size + 2.0 * grow, size / 2.0 + grow, gfx::white(1.0));
    }
    for (i, (key, icon)) in filters.iter().enumerate() {
        let sx = track_x + ts.p(3.0) + i as f32 * ts.p(26.0);
        let sy = row_y + ts.p(3.0);
        let size = ts.p(26.0);
        let act = Act::Filter((*key).to_string());
        let active = i == sel;
        let hov = is_hover(app, &act);
        let col = if active { gfx::rgb(0, 1.0) } else { gfx::white(if hov { 1.0 } else { 0.72 }) };
        let isz = ts.p(14.0);
        g.draw_icon(icon, sx + (size - isz) / 2.0, sy + (size - isz) / 2.0, isz, col & 0xFFFFFF, 1.0);
        hit_rect(hits, sx, sy, size, size, act);
    }
    // gear at the right
    let gear = Act::ToggleSettings;
    let gsize = ts.p(32.0);
    let gx = w - ts.p(16.0) - gsize;
    let gy = row_y;
    if is_hover(app, &gear) {
        g.fill_circle(gx + gsize / 2.0, gy + gsize / 2.0, gsize / 2.0, gfx::rgb(C_CARD_HOVER, 1.0));
    }
    let gisz = ts.p(16.0);
    g.draw_icon("gearSix", gx + (gsize - gisz) / 2.0, gy + (gsize - gisz) / 2.0, gisz, 0xFFFFFF, 1.0);
    hit_rect(hits, gx, gy, gsize, gsize, gear);
    // Delete-all pill left of the gear (same behaviour as the side footer).
    let clearable = visible_idx
        .iter()
        .filter(|&&ix| !app.store.items[ix].pinned)
        .count();
    let cl_w = clear_pill_width(app, g, ts, clearable);
    draw_clear_pill(
        app,
        g,
        hits,
        ts,
        gx - ts.p(8.0) - cl_w,
        gy + (gsize - ts.p(28.0)) / 2.0,
        clearable,
    );
    // search, centered (300 CSS px)
    let sw = ts.p(300.0).min(w - ts.p(380.0)).max(ts.p(140.0));
    let sx = (w - sw) / 2.0;
    let sy = row_y;
    let sh = ts.p(32.0);
    let focus_act = Act::FocusSearch;
    let focus_hover = is_hover(app, &focus_act);
    let search_bg = if app.search_active {
        0x222222
    } else if focus_hover {
        C_CARD_HOVER
    } else {
        C_CARD
    };
    g.fill_round(sx, sy, sw, sh, sh / 2.0, gfx::rgb(search_bg, 1.0));
    let focus = app.search_active || !app.query.is_empty();
    let isz = ts.p(14.0);
    g.draw_icon("magnifyingGlass", sx + ts.p(12.0), sy + (sh - isz) / 2.0, isz, 0xFFFFFF, if focus { 0.85 } else { 0.48 });
    let text_x = sx + ts.p(34.0);
    let text_w = sw - ts.p(68.0);
    let tpx = ts.f(13.0);
    let (shift, caret_off) = search_layout(app, g, tpx, text_w);
    record_search_geom(app, g, tpx, text_x, text_w, shift);
    if app.query.is_empty() {
        let pst = g.save_state();
        g.clip_rect(text_x, sy, text_w, sh);
        g.text_typo(&app.i18n.t("header.searchPlaceholder"), Face::R, tpx, gfx::white(0.48), text_x, sy, text_w, sh, 1);
        g.restore_state(pst);
    } else if shift > 0.0 {
        let st = g.save_state();
        g.clip_rect(text_x, sy, text_w, sh);
        g.text_typo(&app.query, Face::M, tpx, gfx::white(1.0), text_x - shift, sy, text_w + shift + ts.p(6.0), sh, 1);
        g.restore_state(st);
    } else {
        g.text_typo(&app.query, Face::M, tpx, gfx::white(1.0), text_x, sy, text_w, sh, 1);
    }
    if app.search_active && app.caret_on {
        let cx = text_x + caret_off - shift;
        let ch = ts.p(16.0);
        let st = g.save_state();
        g.clip_rect(text_x, sy, text_w, sh);
        g.fill_rect(cx, sy + (sh - ch) / 2.0, (1.5 * s).max(1.0), ch, gfx::white(0.9));
        g.restore_state(st);
    }
    hit_rect(hits, sx, sy, sw, sh, focus_act);
    if !app.query.is_empty() {
        let ca = Act::ClearQuery;
        let hov = is_hover(app, &ca);
        let cr = ts.p(9.0);
        let ccx = sx + sw - ts.p(10.0) - cr;
        let ccy = sy + sh / 2.0;
        g.fill_circle(ccx, ccy, cr, gfx::white(if hov { 0.5 } else { 0.3 }));
        let xsz = ts.p(10.0);
        g.draw_icon("x", ccx - xsz / 2.0, ccy - xsz / 2.0, xsz, 0x141414, 1.0);
        hit_rect(hits, ccx - ts.p(13.0), ccy - ts.p(13.0), ts.p(26.0), ts.p(26.0), ca);
    }

    // List row: 146 px cards, 6 px below the 40 px header (210 px blade).
    let list_top = ts.p(46.0);
    let ch = ts.p(146.0);
    let list_bottom = list_top + ch;
    app.list_top = list_top.round() as i32;
    app.list_bottom = list_bottom.round() as i32;
    let mut pinned_idx: Vec<usize> = Vec::new();
    let mut recent_idx: Vec<usize> = Vec::new();
    for &ix in &visible_idx {
        if app.store.items[ix].pinned {
            pinned_idx.push(ix);
        } else {
            recent_idx.push(ix);
        }
    }
    let has_pinned = !pinned_idx.is_empty();
    let has_recent = !recent_idx.is_empty();
    let gap = ts.p(10.0);
    let pin_ws: Vec<f32> = pinned_idx
        .iter()
        .map(|_| dock_card_width(ts))
        .collect();
    let rec_ws: Vec<f32> = recent_idx
        .iter()
        .map(|_| dock_card_width(ts))
        .collect();
    let span = |ws: &[f32]| -> f32 { ws.iter().sum::<f32>() + gap * ws.len().saturating_sub(1) as f32 };
    let acc_full = span(&pin_ws);
    let recent_w = span(&rec_ws);
    // Pinned lives in a collapsible left section: the cards open first, then
    // the pill handle; recent cards follow it.
    let pin_open = app.pinned_s.x.clamp(0.0, 1.0) as f32;
    let pill_w = ts.p(26.0);
    let pill_h = ts.p(59.0);
    let accordion_w = if has_pinned { acc_full * pin_open } else { 0.0 };
    let acc_margin = if has_pinned { gap * pin_open } else { 0.0 };
    let pinned_span = if has_pinned { accordion_w + acc_margin + pill_w } else { 0.0 };
    let mut content_w = ts.p(14.0) + ts.p(14.0) + pinned_span;
    if has_pinned && has_recent {
        content_w += gap;
    }
    if has_recent {
        content_w += recent_w;
    }
    let max_scroll = ((content_w - w).max(0.0)).round() as i32;
    app.max_scroll = max_scroll;
    app.scroll = app.scroll.clamp(0.0, max_scroll as f64);
    app.scroll_vis = app.scroll_vis.clamp(0.0, max_scroll as f64);
    let scroll = app.scroll_vis.clamp(0.0, max_scroll as f64) as f32;
    let scrolled = scroll;
    // Decode image thumbnails only for cards that are inside the viewport.
    let x0 = ts.p(14.0) - scrolled;
    let mut jobs: Vec<(String, String)> = Vec::new();
    if has_pinned && accordion_w > 1.0 {
        let mut px = x0;
        for (i, &ix) in pinned_idx.iter().enumerate() {
            let wi = pin_ws[i];
            if px + wi > 0.0 && px < w {
                if let Kind::Image { image_id, .. } = &app.store.items[ix].data {
                    jobs.push((app.store.items[ix].id.clone(), image_id.clone()));
                }
            }
            px += wi + gap;
        }
    }
    if has_recent {
        let mut rx = x0 + pinned_span + if has_pinned && has_recent { gap } else { 0.0 };
        for (i, &ix) in recent_idx.iter().enumerate() {
            let wi = rec_ws[i];
            if rx + wi > 0.0 && rx < w {
                if let Kind::Image { image_id, .. } = &app.store.items[ix].data {
                    jobs.push((app.store.items[ix].id.clone(), image_id.clone()));
                }
            }
            rx += wi + gap;
        }
    }
    for (id, image_id) in jobs {
        app.ensure_thumb(&id, &image_id);
    }
    if !has_pinned && !has_recent {
        draw_empty_state(app, g, w, list_top, ch);
    } else {
        let clip_l = 0.0;
        let clip_r = w;
        let st = g.save_state();
        g.clip_rect(clip_l, list_top - ts.p(2.0), (clip_r - clip_l).max(1.0), ch + ts.p(4.0));
        if has_pinned {
            if accordion_w > 1.0 {
                let h0 = hits.len();
                let ast = g.save_state();
                g.clip_rect(x0, list_top, accordion_w, ch);
                let mut xx = x0;
                for (i, &ix) in pinned_idx.iter().enumerate() {
                    let w_i = pin_ws[i];
                    if xx + w_i > clip_l - ts.p(2.0) && xx < clip_r + ts.p(2.0) {
                        let id = app.store.items[ix].id.clone();
                        draw_card(app, g, hits, &id, xx, list_top, w_i, ch);
                    }
                    xx += w_i + gap;
                }
                g.restore_state(ast);
                clamp_hits(hits, h0, x0.max(clip_l), list_top, (x0 + accordion_w).min(clip_r), list_bottom);
            }
            let pill_x = x0 + accordion_w + acc_margin;
            let pill_y = list_top + (ch - pill_h) / 2.0;
            draw_pinned_pill_vertical(app, g, pill_x, pill_y, pill_w, pill_h, pinned_idx.len(), pin_open > 0.5, ts);
            hit_box(hits, pill_x, pill_y, pill_w, pill_h, Act::TogglePinned, clip_l, list_top, clip_r, list_bottom);
        }
        let mut x = x0 + pinned_span;
        if has_pinned && has_recent {
            x += gap;
        }
        if has_recent {
            let h0 = hits.len();
            let mut xx = x;
            for (i, &ix) in recent_idx.iter().enumerate() {
                let w_i = rec_ws[i];
                if xx + w_i > clip_l - ts.p(2.0) && xx < clip_r + ts.p(2.0) {
                    let id = app.store.items[ix].id.clone();
                    draw_card(app, g, hits, &id, xx, list_top, w_i, ch);
                }
                xx += w_i + gap;
            }
            clamp_hits(hits, h0, clip_l, list_top, clip_r, list_bottom);
        }
        g.restore_state(st);
        // Dark, thick fades at the left and right scroll edges.
        let fade_w = ts.p(36.0);
        let max_scroll_f = max_scroll as f64;
        let left_f = (app.scroll_vis / 14.0).clamp(0.0, 1.0) as f32;
        let right_f = ((max_scroll_f - app.scroll_vis) / 14.0).clamp(0.0, 1.0) as f32;
        if left_f > 0.001 || right_f > 0.001 {
            let fst = g.save_state();
            g.clip_rect(0.0, list_top - ts.p(2.0), w, ch + ts.p(4.0));
            edge_fade_h(g, 0.0, list_top - ts.p(2.0), fade_w, ch + ts.p(4.0), left_f, true);
            edge_fade_h(g, w - fade_w, list_top - ts.p(2.0), fade_w, ch + ts.p(4.0), right_f, false);
            g.restore_state(fst);
        }
    }
}

/// Vertical pill that toggles the pinned accordion section in the top dock:
/// pin icon, count and a chevron that turns with the section.
#[allow(clippy::too_many_arguments)]
fn draw_pinned_pill_vertical(app: &App, g: &Gfx, x: f32, y: f32, w: f32, h: f32, count: usize, open: bool, ts: TS) {
    let act = Act::TogglePinned;
    let hov = is_hover(app, &act);
    g.fill_round(
        x,
        y,
        w,
        h,
        w / 2.0,
        gfx::rgb(if hov { C_CARD_HOVER } else { C_CARD }, 1.0),
    );
    let cx = x + w / 2.0;
    let isz = ts.p(11.0);
    g.draw_icon("pushPin_fill", cx - isz / 2.0, y + ts.p(8.0), isz, 0xFFFFFF, 0.92);
    let cpx = ts.f(11.0);
    let txt = count.to_string();
    g.text(&txt, Face::SB, cpx, gfx::white(0.92), x, y + ts.p(8.0) + isz + ts.p(4.0), w, ts.p(12.0), 1, 1, false);
    let csz = ts.p(11.0);
    let st = g.save_state();
    g.set_local(cx, y + h - ts.p(8.0) - csz / 2.0, if open { 90.0 } else { -90.0 }, 1.0);
    g.draw_icon("caretDown", -csz / 2.0, -csz / 2.0, csz, 0xFFFFFF, if hov { 0.9 } else { 0.6 });
    g.restore_state(st);
}

// ---------------------------------------------------------------------------
// Horizontal top-dock settings: one row of setting cards inside the same
// 210 px blade (the header swaps filters + search for the title and tabs).
// ---------------------------------------------------------------------------

fn row_title_desc(row: &Row) -> (String, String) {
    match &row.kind {
        RowKind::Toggle { title, desc, .. } => (title.clone(), desc.clone()),
        RowKind::Dropdown { title, desc, .. } => (title.clone(), desc.clone()),
        RowKind::Slider { title, desc, .. } => (title.clone(), desc.clone()),
        RowKind::Pills { title, desc, .. } => (title.clone(), desc.clone()),
        RowKind::Beacon { title, desc, .. } => (title.clone(), desc.clone()),
    }
}

struct HCard<'a> {
    cols: Vec<Vec<&'a Row>>,
    col_w: Vec<f32>,
    w: f32,
}

fn draw_top_settings(app: &mut App, g: &Gfx, hits: &mut Vec<Hot>) {
    let s = app.scale as f32;
    let ts = TS { s, fs: app.settings.font_size_scale as f32 };
    let w = app.blade_w;
    let row_y = ts.p(4.0);
    let row_h = ts.p(32.0);

    // Header: one centred "Settings" title, no tabs.
    let title = app.i18n.t("header.settings");
    g.text(&title, Face::SB, ts.f(13.5), gfx::white(0.95), 0.0, row_y, w, row_h, 1, 1, true);
    // Close (X) at the right.
    let close_act = Act::ToggleSettings;
    let gsize = ts.p(32.0);
    let gx = w - ts.p(16.0) - gsize;
    let gy = row_y;
    if is_hover(app, &close_act) {
        g.fill_circle(gx + gsize / 2.0, gy + gsize / 2.0, gsize / 2.0, gfx::rgb(C_CARD_HOVER, 1.0));
    }
    let gisz = ts.p(16.0);
    g.draw_icon("x", gx + (gsize - gisz) / 2.0, gy + (gsize - gisz) / 2.0, gisz, 0xFFFFFF, 0.92);
    hit_rect(hits, gx, gy, gsize, gsize, close_act);

    // One row of 160 px cards, 8 px below the header.
    let track_top = ts.p(44.0);
    let card_h = ts.p(160.0);
    let track_bottom = track_top + card_h;
    let gap = ts.p(10.0);
    let pad_x = ts.p(18.0);
    let groups = build_groups(app, g, ts, ts.p(280.0));

    let mut cards: Vec<HCard> = Vec::new();
    for group in &groups {
        let mut cols: Vec<Vec<&Row>> = Vec::new();
        let mut i = 0usize;
        while i < group.rows.len() {
            let wide = !matches!(group.rows[i].kind, RowKind::Toggle { .. });
            if !wide && i + 1 < group.rows.len() && matches!(group.rows[i + 1].kind, RowKind::Toggle { .. }) {
                cols.push(vec![&group.rows[i], &group.rows[i + 1]]);
                i += 2;
            } else {
                cols.push(vec![&group.rows[i]]);
                i += 1;
            }
        }
        let mut col_w: Vec<f32> = Vec::new();
        let multi = cols.len() > 1;
        for col in &cols {
            let mut need: f32 = 0.0;
            for row in col {
                let (title, desc) = row_title_desc(row);
                let extra = match &row.kind {
                    RowKind::Toggle { .. } | RowKind::Beacon { .. } => ts.p(44.0),
                    RowKind::Slider { value_text, .. } => g.measure(value_text, Face::SB, ts.f(11.0)) + ts.p(30.0),
                    RowKind::Dropdown { value, .. } => g.measure(value, Face::M, ts.f(12.0)) + ts.p(44.0),
                    _ => 0.0,
                };
                let mut tw = g.measure(&title, Face::SB, ts.f(13.5)) + extra;
                let dw = g.measure(&desc, Face::R, ts.f(11.5)).min(ts.p(220.0));
                if let RowKind::Pills { options, .. } | RowKind::Beacon { options, .. } = &row.kind {
                    let pp = ts.f(11.5);
                    let gaps = ts.p(4.0) * options.len().saturating_sub(1) as f32;
                    let want: f32 = options
                        .iter()
                        .map(|(l, _, _)| g.measure(l, Face::SB, pp) + ts.p(16.0))
                        .sum::<f32>()
                        + gaps;
                    tw = tw.max(want);
                }
                need = need.max(tw).max(dw);
            }
            let min_w = (need + if multi { ts.p(32.0) } else { 0.0 })
                .max(ts.p(252.0))
                .min(ts.p(420.0));
            col_w.push(min_w);
        }
        // Every column width already includes its inner padding, and the
        // drawing cursor advances by the full column width. The card needs
        // 14 px on each side plus the sum of the columns; subtracting a gap
        // here made multi-column cards 18 px too narrow and clipped the last
        // column's controls at the card edge.
        let card_w = ts.p(28.0) + col_w.iter().sum::<f32>();
        cards.push(HCard {
            cols,
            col_w,
            w: card_w,
        });
    }
    let quit_w = ts.p(168.0);
    let total_w: f32 = pad_x * 2.0 + cards.iter().map(|c| c.w + gap).sum::<f32>() + quit_w;
    let max_scroll = ((total_w - w).max(0.0)).round() as i32;
    app.settings_max_scroll = max_scroll;
    app.settings_scroll = app.settings_scroll.clamp(0.0, max_scroll as f64);
    app.settings_scroll_vis = app.settings_scroll_vis.clamp(0.0, max_scroll as f64);
    // Linear scroll: the drawn offset matches the scroll position exactly, so
    // the last cards do not slow down or stick near the end of the track.
    let scrolled = app.settings_scroll_vis.clamp(0.0, max_scroll as f64) as f32;

    let st = g.save_state();
    g.clip_rect(0.0, ts.p(40.0), w, (app.blade_h - ts.p(40.0)).max(1.0));
    let mut x = pad_x - scrolled;
    for card in &cards {
        let h0 = hits.len();
        if x + card.w > 0.0 && x < w {
            let cy = track_top;
            g.fill_round(x, cy, card.w, card_h, ts.p(18.0), gfx::rgb(C_SIMPLE, 1.0));
            // Keep every setting inside its card, even with long text.
            let cst = g.save_state();
            g.clip_corners(x, cy, card.w, card_h, ts.p(18.0), ts.p(18.0), ts.p(18.0), ts.p(18.0));
            let area_top = cy + ts.p(10.0);
            let area_h = card_h - ts.p(20.0);
            let ncols = card.cols.len();
            let mut cx_ = x + ts.p(14.0);
            for (ci, col) in card.cols.iter().enumerate() {
                let cwid = card.col_w[ci];
                if ci > 0 {
                    g.fill_rect(cx_.round(), area_top, (1.0 * s).max(1.0), area_h, gfx::white(0.06));
                }
                let left_pad = if ci == 0 { 0.0 } else { ts.p(16.0) };
                let right_pad = if ci + 1 == ncols { 0.0 } else { ts.p(16.0) };
                let ix = cx_ + left_pad;
                let iw = (cwid - left_pad - right_pad).max(1.0);
                let pair = col.len() > 1;
                let rh = area_h / col.len() as f32;
                for (ri, row) in col.iter().enumerate() {
                    let ry = area_top + ri as f32 * rh;
                    if pair && ri > 0 {
                        g.fill_rect(ix.round(), ry.round(), iw, 1.0 * s, gfx::white(0.06));
                    }
                    draw_top_setting_row(app, g, hits, row, ix, ry, iw, rh, ts, pair, track_top, track_bottom);
                }
                cx_ += cwid;
            }
            g.restore_state(cst);
        }
        clamp_hits(hits, h0, 0.0, track_top, w, track_bottom);
        x += card.w + gap;
    }
    // Closing card: version + Quit.
    {
        let h0 = hits.len();
        if x + quit_w > 0.0 && x < w {
            let cy = track_top;
            g.fill_round(x, cy, quit_w, card_h, ts.p(18.0), gfx::rgb(C_SIMPLE, 1.0));
            let cst = g.save_state();
            g.clip_corners(x, cy, quit_w, card_h, ts.p(18.0), ts.p(18.0), ts.p(18.0), ts.p(18.0));
            let ver = format!("Edge-Drop {}", env!("CARGO_PKG_VERSION"));
            g.text(&ver, Face::M, ts.f(11.5), gfx::white(0.42), x + ts.p(12.0), cy + ts.p(50.0), quit_w - ts.p(24.0), ts.p(20.0), 1, 1, false);
            let quit_act = Act::Quit;
            let qh = ts.p(32.0);
            let qw = quit_w - ts.p(28.0);
            let qx = x + ts.p(14.0);
            let qy = cy + ts.p(80.0);
            let qhov = is_hover(app, &quit_act);
            g.fill_round(qx, qy, qw, qh, qh / 2.0, gfx::white(if qhov { 0.14 } else { 0.07 }));
            let label_q = app.i18n.t("tray.quit");
            let qpx = ts.f(12.0);
            let qlw = g.measure(&label_q, Face::M, qpx);
            let qisz = ts.p(13.0);
            let block_w = qisz + ts.p(6.0) + qlw;
            let sx_ = qx + (qw - block_w) / 2.0;
            let qcol = if qhov { gfx::white(0.95) } else { gfx::white(0.7) };
            g.draw_icon("signOut", sx_, qy + (qh - qisz) / 2.0, qisz, 0xFFFFFF, if qhov { 0.95 } else { 0.7 });
            g.text(&label_q, Face::M, qpx, qcol, sx_ + qisz + ts.p(6.0), qy, qlw + ts.p(8.0), qh, 0, 1, false);
            hit_rect(hits, qx, qy, qw, qh, quit_act);
            g.restore_state(cst);
        }
        clamp_hits(hits, h0, 0.0, track_top, w, track_bottom);
    }
    g.restore_state(st);

    // Dark, thick fades at the left and right scroll edges.
    let fade_w = ts.p(36.0);
    let top_f = (app.settings_scroll_vis / 14.0).clamp(0.0, 1.0) as f32;
    let bottom_f = ((app.settings_max_scroll as f64 - app.settings_scroll_vis) / 14.0).clamp(0.0, 1.0) as f32;
    if top_f > 0.001 || bottom_f > 0.001 {
        let fst = g.save_state();
        g.clip_rect(0.0, track_top, w, card_h);
        edge_fade_h(g, 0.0, track_top, fade_w, card_h, top_f, true);
        edge_fade_h(g, w - fade_w, track_top, fade_w, card_h, bottom_f, false);
        g.restore_state(fst);
    }
}

/// One setting inside a top-dock card column: title and description up top,
/// the control (toggle, pills, slider) docked to the bottom.
#[allow(clippy::too_many_arguments)]
fn draw_top_setting_row(
    app: &mut App,
    g: &Gfx,
    hits: &mut Vec<Hot>,
    row: &Row,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    ts: TS,
    pair: bool,
    clip_top: f32,
    clip_bottom: f32,
) {
    let (title, desc) = row_title_desc(row);
    let top = y + ts.p(if pair { 3.0 } else { 8.0 });
    let bottom = y + h - if pair { ts.p(3.0) } else { ts.p(8.0) };
    let tpx = ts.f(13.5);
    let tlh = tpx * 1.28;
    let dpx = ts.f(if pair { 11.0 } else { 11.5 });
    let dlh = dpx * 1.34;
    // Wrap the full description below the title; no ellipsis cutoff.
    let desc_lines = |max: usize| -> Vec<String> { g.wrap(&desc, Face::R, dpx, w, max) };
    match &row.kind {
        RowKind::Toggle { key, on, disabled, .. } => {
            let dis = *disabled;
            let tcol = if dis { gfx::white(0.5) } else { gfx::white(1.0) };
            let act = Act::Toggle(key);
            let tw = ts.p(34.0);
            let th = ts.p(19.0);
            let tx = x + w - tw;
            let ty = top + (tlh - th) / 2.0;
            draw_switch(g, app, ts, key, *on, dis, is_hover(app, &act), tx, ty, tw, th);
            g.text(&title, Face::SB, tpx, tcol, x, top, (w - tw - ts.p(8.0)).max(ts.p(20.0)), tlh, 0, 1, true);
            let lines = desc_lines(32);
            for (i, line) in lines.iter().enumerate() {
                g.text(line, Face::R, dpx, if dis { gfx::white(0.35) } else { gfx::white(0.58) }, x, top + tlh + ts.p(2.0) + i as f32 * dlh, w, dlh, 0, 1, false);
            }
            if !dis {
                hit_clipped(hits, x, y, w, h, act, clip_top, clip_bottom);
            }
        }
        RowKind::Pills { title: _, desc: _, group, options, .. } => {
            g.text(&title, Face::SB, tpx, gfx::white(1.0), x, top, w, tlh, 0, 1, true);
            let lines = desc_lines(32);
            for (i, line) in lines.iter().enumerate() {
                g.text(line, Face::R, dpx, gfx::white(0.58), x, top + tlh + ts.p(2.0) + i as f32 * dlh, w, dlh, 0, 1, false);
            }
            let ph = ts.p(28.0);
            let py = bottom - ph;
            draw_pill_options(
                app, g, hits, ts, group, options, x, py, w, ph, ts.f(11.5), ts.p(9.0),
                clip_top, clip_bottom,
            );
        }
        RowKind::Beacon { on, options, .. } => {
            let act = Act::Toggle("showCopyIndicator");
            let tw = ts.p(34.0);
            let th = ts.p(19.0);
            let tx = x + w - tw;
            let ty = top + (tlh - th) / 2.0;
            draw_switch(g, app, ts, "showCopyIndicator", *on, false, is_hover(app, &act), tx, ty, tw, th);
            g.text(&title, Face::SB, tpx, gfx::white(1.0), x, top, (w - tw - ts.p(8.0)).max(ts.p(20.0)), tlh, 0, 1, true);
            let lines = desc_lines(32);
            for (i, line) in lines.iter().enumerate() {
                g.text(line, Face::R, dpx, gfx::white(0.58), x, top + tlh + ts.p(2.0) + i as f32 * dlh, w, dlh, 0, 1, false);
            }
            hit_clipped(hits, x, y, w, h, act, clip_top, clip_bottom);
            let ph = ts.p(28.0);
            let py = bottom - ph;
            draw_pill_options(
                app, g, hits, ts, "copyStyle", options, x, py, w, ph, ts.f(11.5), ts.p(9.0),
                clip_top, clip_bottom,
            );
        }
        RowKind::Slider { id, title: _, desc: _, value_text, frac, labels, disabled } => {
            let dis = *disabled;
            let badge_px = ts.f(10.5);
            let btw = g.measure(value_text, Face::SB, badge_px);
            let badge_w = btw + ts.p(14.0);
            let badge_h = ts.p(18.0);
            let bx = x + w - badge_w;
            let by_ = top + (tlh - badge_h) / 2.0;
            g.fill_round(bx, by_, badge_w, badge_h, badge_h / 2.0, gfx::white(if dis { 0.04 } else { 0.08 }));
            g.text(value_text, Face::SB, badge_px, gfx::white(if dis { 0.45 } else { 0.95 }), bx, by_, badge_w, badge_h, 1, 1, false);
            g.text(&title, Face::SB, tpx, if dis { gfx::white(0.5) } else { gfx::white(1.0) }, x, top, (w - badge_w - ts.p(8.0)).max(ts.p(20.0)), tlh, 0, 1, true);
            let lines = desc_lines(32);
            for (i, line) in lines.iter().enumerate() {
                g.text(line, Face::R, dpx, if dis { gfx::white(0.35) } else { gfx::white(0.58) }, x, top + tlh + ts.p(2.0) + i as f32 * dlh, w, dlh, 0, 1, false);
            }
            let lpx = ts.f(10.0);
            let lh = lpx * 1.3;
            let label_y = bottom - lh;
            let bar_area_h = ts.p(22.0);
            let bar_y = label_y - ts.p(3.0) - bar_area_h;
            let bars = 28usize;
            let bgap = ts.p(3.0);
            let bar_w = ((w - bgap * (bars as f32 - 1.0)) / bars as f32).max(1.0);
            let (head, spd) = if dis {
                (frac.clamp(0.0, 1.0), 0.0f32)
            } else {
                app.sliders
                    .get(&(*id as u8))
                    .map(|sa| (sa.head.x.clamp(0.0, 1.0) as f32, (sa.speed.x as f32).abs()))
                    .unwrap_or((frac.clamp(0.0, 1.0), 0.0))
            };
            let active_count = ((head * (bars as f32 - 1.0)).round() as usize) + 1;
            let reach = 1.5 + 6.0 * (spd / 1.2).min(1.0);
            let amp = (spd * 2.6).min(7.0);
            let head_pos = head * (bars as f32 - 1.0);
            for i in 0..bars {
                let bx = x + i as f32 * (bar_w + bgap);
                let active = i < active_count;
                let dist = (i as f32 - head_pos).abs();
                let lift = if dist < reach {
                    let c = (std::f32::consts::PI * dist / (2.0 * reach)).cos();
                    amp * c * c
                } else {
                    0.0
                };
                let base_h = if active { bar_area_h } else { bar_area_h * 0.28 };
                let bh = (base_h + lift * ts.s).min(bar_area_h * 1.35);
                let col = if active {
                    gfx::white(if dis { 0.35 } else { 0.95 })
                } else {
                    gfx::white(if dis { 0.06 } else { 0.12 + 0.06 * (lift / 7.0) })
                };
                g.fill_round(bx, bar_y + bar_area_h - bh, bar_w, bh, (bar_w / 2.0).min(4.0 * ts.s), col);
            }
            let act = Act::Slider(*id);
            if !dis {
                hit_clipped(hits, x, bar_y, w, bar_area_h, act, clip_top, clip_bottom);
            }
            let n = labels.len().max(1);
            let seg_w = w / n as f32;
            for (i, (label, value, active)) in labels.iter().enumerate() {
                let lx = x + i as f32 * seg_w;
                let align = if n <= 1 {
                    1u8
                } else if i == 0 {
                    0
                } else if i + 1 == n {
                    2
                } else {
                    1
                };
                let col = if *active {
                    gfx::white(if dis { 0.45 } else { 0.95 })
                } else {
                    gfx::white(if dis { 0.2 } else { 0.45 })
                };
                let face = if *active { Face::B } else { Face::M };
                g.text(label, face, lpx, col, lx, label_y, seg_w, lh, align, 1, true);
                if !dis {
                    hit_clipped(hits, lx, label_y - ts.p(2.0), seg_w, lh + ts.p(4.0), Act::SliderPreset(*id, value), clip_top, clip_bottom);
                }
            }
        }
        RowKind::Dropdown { value, .. } => {
            g.text(&title, Face::SB, tpx, gfx::white(1.0), x, top, w, tlh, 0, 1, true);
            let lines = desc_lines(32);
            for (i, line) in lines.iter().enumerate() {
                g.text(line, Face::R, dpx, gfx::white(0.58), x, top + tlh + ts.p(2.0) + i as f32 * dlh, w, dlh, 0, 1, false);
            }
            let bh = ts.p(28.0);
            let by = bottom - bh;
            let act = Act::LanguageMenu;
            let hov = is_hover(app, &act);
            let open = app.lang_open;
            let bg = if open {
                gfx::white(0.10)
            } else if hov {
                gfx::white(0.08)
            } else {
                gfx::white(0.05)
            };
            g.fill_round(x, by, w, bh, ts.p(9.0), bg);
            g.stroke_round(x, by, w, bh, ts.p(9.0), gfx::white(if open { 0.22 } else { 0.12 }), 1.0 * ts.s);
            let vpx = ts.f(12.0);
            g.text(value, Face::M, vpx, gfx::white(1.0), x + ts.p(10.0), by, (w - ts.p(34.0)).max(ts.p(20.0)), bh, 0, 1, true);
            let isz = ts.p(12.0);
            g.draw_icon("caretDown", x + w - ts.p(10.0) - isz, by + (bh - isz) / 2.0, isz, 0xFFFFFF, 0.6);
            app.lang_anchor = RECT {
                left: x.round() as i32,
                top: by.round() as i32,
                right: (x + w).round() as i32,
                bottom: (by + bh).round() as i32,
            };
            hit_clipped(hits, x, by, w, bh, act, clip_top, clip_bottom);
        }
    }
}

fn dashed_round_rect(g: &Gfx, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32, lw: f32) {
    if w <= 1.0 || h <= 1.0 {
        return;
    }
    let dash = (lw * 4.0).max(5.0);
    let gap = (lw * 5.0).max(5.0);
    g.stroke_dashed_round(x, y, w, h, r, color, lw, dash, gap);
}

/// Deterministic pseudo-random value in 0..1 (same look every frame).
fn hash01(i: u32, k: u32) -> f32 {
    let mut x = i
        .wrapping_mul(0x9E37_79B1)
        .wrapping_add(k.wrapping_mul(0x85EB_CA6B));
    x ^= x >> 15;
    x = x.wrapping_mul(0x2C1B_3C6D);
    x ^= x >> 12;
    (x & 0xffff) as f32 / 65535.0
}

/// Cloud puff thrown up when a card merges into a stack. It pops out at
/// once as a full white cloud, opens a hole into a ring, then breaks into
/// separate blobs and small droplets that drift apart and fade.
pub fn draw_puffs(app: &App, g: &Gfx) {
    use std::f32::consts::TAU;
    let Some(pf) = &app.puff else { return };
    let now = anim::now();
    let t = ((now - pf.at) / PUFF_SECS).clamp(0.0, 1.0) as f32;
    if t >= 1.0 {
        return;
    }
    let size = pf.size.max(60.0);
    // No swell: the cloud pops out at full size on the first frame, then the
    // hole opens, the lobes drift apart and the droplets fly out.
    let burst = anim::ease_out((t / 0.75).min(1.0) as f64) as f32;
    let hole = anim::smoothstep((t / 0.32).min(1.0) as f64) as f32;
    let break_up = anim::smoothstep(((t - 0.16) / 0.55).clamp(0.0, 1.0) as f64) as f32;
    let fade = 1.0 - anim::smoothstep(((t - 0.58) / 0.42).clamp(0.0, 1.0) as f64) as f32;
    // Soft cool heart so the white cloud reads on the dark card.
    g.radial_glow(
        pf.x,
        pf.y,
        size * (0.38 + 0.46 * burst),
        size * (0.30 + 0.38 * burst),
        0x7db7ff,
        0.30 * fade,
    );
    // One billow: a pale blue-grey underside with the white puff on top.
    let billow = |cx: f32, cy: f32, r: f32, a: f32| {
        if r <= 0.4 || a <= 0.004 {
            return;
        }
        let a = a.clamp(0.0, 1.0);
        g.fill_circle(
            cx,
            cy + r * 0.16,
            r * 1.02,
            gfx::rgba(0xb6, 0xd2, 0xf0, 0.52 * a),
        );
        g.fill_circle(cx, cy, r * 0.90, gfx::white(0.97 * a));
    };
    // Ring of billowy lobes that forms the body of the cloud at full size.
    let n = 13u32;
    let shrink = 1.0 - 0.60 * break_up;
    let spread = 0.62 + 1.10 * burst;
    for i in 0..n {
        let r1 = hash01(i, 1);
        let r2 = hash01(i, 2);
        let r3 = hash01(i, 3);
        let ang = i as f32 / n as f32 * TAU + (r1 - 0.5) * 0.55;
        let dist = size * (0.20 + 0.14 * r2) * 0.92 * spread;
        let cx = pf.x + ang.cos() * dist;
        let cy = pf.y + ang.sin() * dist - size * 0.04 * burst;
        let rad = size * (0.15 + 0.07 * r3) * shrink;
        billow(cx, cy, rad, fade);
        // Two smaller lobes welded to the main one give the lumpy edge.
        for k in 0..2u32 {
            let sa = ang + k as f32 * 2.2 + r1 * 3.0;
            let sd = rad * 0.62;
            billow(
                cx + sa.cos() * sd,
                cy + sa.sin() * sd,
                rad * (0.52 - 0.08 * k as f32),
                fade,
            );
        }
    }
    // Dense core that seals the middle, then fades as the hole opens.
    let core = 1.0 - hole;
    if core > 0.01 {
        for i in 0..4u32 {
            let a = hash01(i, 11) * TAU;
            let d = size * 0.07 * hash01(i, 12);
            let cr = size * (0.17 + 0.06 * hash01(i, 13)) * core;
            billow(pf.x + a.cos() * d, pf.y + a.sin() * d, cr, fade);
        }
    }
    // Small droplets: appear as the cloud breaks up and fly outward.
    let drop_in = anim::smoothstep(((t - 0.14) / 0.16).clamp(0.0, 1.0) as f64) as f32;
    if drop_in > 0.01 {
        let n2 = 26u32;
        let drop_out = 1.0 - 0.55 * anim::smoothstep(((t - 0.72) / 0.28).clamp(0.0, 1.0) as f64) as f32;
        for i in 0..n2 {
            let ang = i as f32 / n2 as f32 * TAU + (hash01(i, 21) - 0.5) * 0.55;
            let rr = 0.18 + 0.55 * hash01(i, 22);
            let d = size * rr * (0.35 + 0.75 * burst + 0.10 * hash01(i, 23));
            let dr = size * (0.018 + 0.030 * hash01(i, 24)) * drop_in * drop_out;
            let cx = pf.x + ang.cos() * d;
            let cy = pf.y + ang.sin() * d - size * 0.04 * burst;
            g.fill_circle(cx, cy, dr, gfx::white(0.92 * fade));
        }
    }
}

/// Full-panel drop zone shown while another app drags something toward or
/// into the shelf: a solid black veil (fades in/out) and a dashed rounded
/// well with the tray icon. Top dock: the well is a row (icon left of text).
fn draw_drop_overlay(app: &App, g: &Gfx) {
    if !app.open {
        return;
    }
    let now = anim::now();
    let w = app.blade_w;
    let h = app.blade_h;
    if w <= 2.0 || h <= 2.0 {
        return;
    }
    let ts = TS { s: app.scale as f32, fs: app.settings.font_size_scale as f32 };
    let rm = app.settings.reduce_motion;
    let alpha: f32;
    let mut well_scale: f32 = 1.0;
    let mut accepted = false;
    if app.drop_accept_at > 0.0 {
        accepted = true;
        let t = ((now - app.drop_accept_at) / 0.28).clamp(0.0, 1.0) as f32;
        alpha = 1.0 - t;
        let u = if rm { 1.0 } else { ((now - app.drop_accept_at) / 0.20).clamp(0.0, 1.0) as f32 };
        well_scale = 1.0 - 0.03 * u;
    } else if app.drag_opened {
        // Opened by the drag: the zone is already solid with the shelf (no
        // fade-in, so the cards never show through); only the well eases in.
        alpha = 1.0;
        let u = if rm { 1.0 } else { ((now - app.drag_open_at) / 0.30).clamp(0.0, 1.0) as f32 };
        well_scale = 0.94 + 0.06 * anim::ease_out(u as f64) as f32;
    } else if app.ext_drag {
        alpha = ((now - app.ext_drag_at) / 0.14).clamp(0.0, 1.0) as f32;
        well_scale = 0.94 + 0.06 * alpha;
    } else if app.drag_hold_until > 0.0 {
        let t = ((now - app.drag_hold_until) / 0.22).clamp(0.0, 1.0) as f32;
        alpha = 1.0 - t;
    } else {
        return;
    }
    if alpha <= 0.004 {
        return;
    }
    let over = app.drag_over && app.ext_drag && !accepted;
    let top = app.is_top();
    let st = g.save_state();
    // Solid black veil over the whole shelf: nothing shows through.
    g.fill_rect(0.0, 0.0, w, h, gfx::black(alpha.min(1.0)));
    // Soft blue radial glow at the bottom centre; it grows when a drag
    // hovers over the shelf.
    let glow_t = if rm {
        if over { 1.0 } else { 0.0 }
    } else {
        app.drag_glow_s.x.clamp(0.0, 1.0) as f32
    };
    let glow_peak = 0.34 * (0.70 + 0.30 * glow_t) * alpha.min(1.0);
    if glow_peak > 0.001 {
        g.radial_glow(w / 2.0, h, w * 0.75, h * 0.30, 0x0A84FF, glow_peak);
    }
    // Dashed well: 12 px padding (10 px at the top for the top dock).
    let pad_x = ts.p(12.0);
    let pad_top = ts.p(if top { 10.0 } else { 12.0 });
    let pad_bottom = ts.p(12.0);
    let bw = (w - 2.0 * pad_x).max(0.0);
    let bh = (h - pad_top - pad_bottom).max(0.0);
    let cx0 = w / 2.0;
    let cy0 = pad_top + bh / 2.0;
    let ww = bw * well_scale;
    let wh = bh * well_scale;
    let wx = cx0 - ww / 2.0;
    let wy = cy0 - wh / 2.0;
    let wr = ts.p(16.0);
    let dash_a = (if accepted { 0.9 } else if over { 0.78 } else { 0.55 }) * alpha.min(1.0);
    let inset = ts.p(1.0);
    dashed_round_rect(
        g,
        wx + inset,
        wy + inset,
        (ww - 2.0 * inset).max(0.0),
        (wh - 2.0 * inset).max(0.0),
        (wr - inset).max(1.0),
        gfx::white(dash_a),
        2.0 * ts.s,
    );
    // Tray icon + title + hint.
    let isz = ts.p(30.0);
    let tpx = ts.f(14.0);
    let tlh = tpx * 1.3;
    let spx = ts.f(12.0);
    let slh = spx * 1.4;
    let title = app.i18n.t("item.dropToSave");
    let sub = app.i18n.t("item.dropToSaveDesc");
    let a = alpha.min(1.0);
    let title_a = (if accepted { 0.5 } else { 0.95 }) * a;
    let icon_a = if accepted { 0.0 } else { (if over { 1.0 } else { 0.92 }) * a };
    let sink = if accepted { ts.p(4.0) } else if over { ts.p(1.5) } else { 0.0 };
    if top {
        // Horizontal well: icon left, text left-aligned beside it.
        let gap_i = ts.p(14.0);
        let text_max = (ww - isz - gap_i - ts.p(32.0)).max(ts.p(40.0));
        let text_w = g
            .measure(&title, Face::SB, tpx)
            .max(g.measure(&sub, Face::R, spx))
            .min(text_max)
            .max(ts.p(40.0));
        let text_h = tlh + ts.p(3.0) + slh;
        let block_h = isz.max(text_h);
        let row_w = isz + gap_i + text_w;
        let rx0 = wx + (ww - row_w) / 2.0;
        let ry0 = wy + (wh - block_h) / 2.0;
        g.draw_icon("downloadSimple", rx0, ry0 + (block_h - isz) / 2.0 + sink, isz, 0xFFFFFF, icon_a);
        let tx = rx0 + isz + gap_i;
        let ty = ry0 + (block_h - text_h) / 2.0;
        g.text(&title, Face::SB, tpx, gfx::white(title_a), tx, ty, text_w, tlh, 0, 1, true);
        g.text(&sub, Face::R, spx, gfx::white(0.5 * a), tx, ty + tlh + ts.p(3.0), text_w, slh, 0, 1, true);
    } else {
        // Side docks: icon above centred text.
        let block_h = isz + ts.p(12.0) + tlh + ts.p(3.0) + slh;
        let bx = wx + ww / 2.0;
        let mut by = wy + wh / 2.0 - block_h / 2.0;
        g.draw_icon("downloadSimple", bx - isz / 2.0, by + sink, isz, 0xFFFFFF, icon_a);
        by += isz + ts.p(12.0);
        let iw = (ww - ts.p(24.0)).max(1.0);
        g.text(&title, Face::SB, tpx, gfx::white(title_a), wx + ts.p(12.0), by, iw, tlh, 1, 1, true);
        by += tlh + ts.p(3.0);
        g.text(&sub, Face::R, spx, gfx::white(0.5 * a), wx + ts.p(12.0), by, iw, slh, 1, 1, true);
    }
    g.restore_state(st);
}


/// Redraws only the preview flyout into the client-space rect `clip` (the
/// part of the window outside the shelf blade). Used for scroll frames so
/// the static shelf behind the flyout is not repainted.
pub fn draw_preview_only(app: &mut App, clip: RECT) {
    draw_preview_only_mode(app, clip, false);
}

/// Fast frame variant of `draw_preview_only`: the flyout body comes from the
/// cached body bitmap instead of being redrawn card by card. Used for scroll
/// and open / close frames.
pub fn draw_preview_only_fast(app: &mut App, clip: RECT) {
    draw_preview_only_mode(app, clip, true);
}

fn draw_preview_only_mode(app: &mut App, clip: RECT, fast: bool) {
    if !app.open || app.preview_id.is_none() {
        return;
    }
    let g = Gfx::new(app.bb_dc);
    let cw = (clip.right - clip.left).max(1) as f32;
    let ch = (clip.bottom - clip.top).max(1) as f32;
    g.fill_rect(clip.left as f32, clip.top as f32, cw, ch, gfx::black(1.0));
    g.clip_rect(clip.left as f32, clip.top as f32, cw, ch);
    g.set_base(app.hit_dx as f32, app.hit_dy as f32);
    app.extra_regions.clear();
    let mut hits: Vec<Hot> = Vec::new();
    draw_preview_flyout_ex(app, &g, &mut hits, fast);
    // Replace the old flyout hits; shelf hits (inside the blade) stay.
    let cl = RECT {
        left: clip.left - app.hit_dx,
        top: clip.top - app.hit_dy,
        right: clip.right - app.hit_dx,
        bottom: clip.bottom - app.hit_dy,
    };
    let old = std::mem::take(&mut app.hot);
    app.hot = old
        .into_iter()
        .filter(|h| {
            let r = &h.rect;
            !(r.left < cl.right && r.right > cl.left && r.top < cl.bottom && r.bottom > cl.top)
        })
        .collect();
    app.hot.extend(hits);
}
