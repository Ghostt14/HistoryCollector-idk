//! Data model, settings and the encrypted history store for the native build.
//!
//! Everything here is plain Rust + serde. History is encrypted with Windows
//! DPAPI (the same protection Electron's `safeStorage` uses) and written
//! atomically, so a crash mid-save can never cut the history short.

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_STACK: usize = 10;

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

static ID_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn new_id() -> String {
    let n = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{:x}{:x}{:x}", now_ms(), std::process::id(), n & 0xffff)
}

/// Simple stable 64-bit FNV-1a hash, used to compare image payloads.
pub fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

pub fn data_dir() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("Edge-Drop");
    }
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Edge-Drop-Data")
}

// ---------------------------------------------------------------------------
// Settings (same JSON keys as the Electron app so settings carry over)
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub hot_zone_width: i32,
    pub history_limit: i32,
    pub panel_height: f64,
    pub launch_at_login: bool,
    pub reduce_motion: bool,
    pub clear_unpinned_on_restart: bool,
    pub auto_delete_hours: i32,
    pub stick_position: String,
    pub suppress_in_fullscreen: bool,
    pub vertical_offset: f64,
    pub horizontal_offset: f64,
    pub hover_activation: bool,
    pub hover_open_delay: i32,
    pub move_pasted_to_top: bool,
    pub language: String,
    pub sound_effects: bool,
    pub show_copy_indicator: bool,
    pub tutorial_completed: bool,
    pub onboarding_version: Option<i32>,
    pub last_seen_changelog_version: Option<String>,
    pub skipped_update_version: Option<String>,
    pub update_mode: Option<String>,
    pub font_size_scale: f64,
    pub copy_indicator_style: String,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            hot_zone_width: 3,
            history_limit: 250,
            panel_height: 0.5,
            launch_at_login: true,
            reduce_motion: false,
            clear_unpinned_on_restart: false,
            auto_delete_hours: 0,
            stick_position: "left".into(),
            suppress_in_fullscreen: true,
            vertical_offset: 0.5,
            horizontal_offset: 0.5,
            hover_activation: true,
            hover_open_delay: 0,
            move_pasted_to_top: true,
            language: "system".into(),
            sound_effects: true,
            show_copy_indicator: true,
            tutorial_completed: false,
            onboarding_version: None,
            last_seen_changelog_version: None,
            skipped_update_version: None,
            update_mode: None,
            font_size_scale: 1.0,
            copy_indicator_style: "copy".into(),
        }
    }
}

impl Settings {
    pub fn sanitize(&mut self) {
        self.hot_zone_width = self.hot_zone_width.clamp(1, 7);
        self.history_limit = self.history_limit.clamp(50, 2000);
        self.panel_height = self.panel_height.clamp(0.35, 1.0);
        self.vertical_offset = self.vertical_offset.clamp(0.0, 1.0);
        self.horizontal_offset = self.horizontal_offset.clamp(0.0, 1.0);
        if !self.vertical_offset.is_finite() {
            self.vertical_offset = 0.5;
        }
        if !self.horizontal_offset.is_finite() {
            self.horizontal_offset = 0.5;
        }
        if self.panel_height.is_nan() {
            self.panel_height = 0.5;
        }
        self.hover_open_delay = ((self.hover_open_delay.clamp(0, 1000) as f64 / 50.0).round() as i32) * 50;
        match self.auto_delete_hours {
            0 | 1 | 6 | 24 | 168 => {}
            _ => self.auto_delete_hours = 0,
        }
        if !matches!(self.stick_position.as_str(), "left" | "right" | "top") {
            self.stick_position = "left".into();
        }
        if !(0.85..=1.15).contains(&self.font_size_scale) || self.font_size_scale.is_nan() {
            self.font_size_scale = 1.0;
        }
        if !matches!(self.language.as_str(), "system" | "en" | "es" | "fr") {
            self.language = "system".into();
        }
        if !matches!(self.copy_indicator_style.as_str(), "check" | "copy") {
            self.copy_indicator_style = "copy".into();
        }
        match self.update_mode.as_deref() {
            Some("auto") | Some("notify") | Some("off") | None => {}
            _ => self.update_mode = Some("auto".into()),
        }
    }

    pub fn load(dir: &Path) -> Settings {
        let path = dir.join("settings.json");
        let mut s: Settings = fs::read_to_string(&path)
            .ok()
            .and_then(|txt| serde_json::from_str::<Settings>(&txt).ok())
            .unwrap_or_default();
        s.sanitize();
        s
    }

    pub fn save(&self, dir: &Path) {
        let path = dir.join("settings.json");
        if let Ok(txt) = serde_json::to_string_pretty(self) {
            let tmp = dir.join("settings.json.tmp");
            if fs::write(&tmp, txt.as_bytes()).is_ok() {
                let _ = fs::rename(&tmp, &path);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// History items
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(tag = "kind")]
pub enum Kind {
    #[serde(rename = "text")]
    Text {
        text: String,
        #[serde(default, rename = "isUrl")]
        is_url: bool,
        #[serde(default, rename = "isColor")]
        is_color: bool,
    },
    #[serde(rename = "image")]
    Image {
        #[serde(rename = "imageId")]
        image_id: String,
        width: u32,
        height: u32,
        bytes: u64,
        #[serde(default)]
        hash: u64,
    },
    #[serde(rename = "files")]
    Files { paths: Vec<String> },
}

impl Kind {
    pub fn type_name(&self) -> &'static str {
        match self {
            Kind::Text { is_url: true, .. } => "link",
            Kind::Text { is_color: true, .. } => "color",
            Kind::Text { .. } => "text",
            Kind::Image { .. } => "image",
            Kind::Files { .. } => "files",
        }
    }

    pub fn content_key(&self) -> String {
        match self {
            Kind::Text { text, .. } => format!("text|{}", text),
            Kind::Image { hash, .. } => format!("image|{:x}", hash),
            Kind::Files { paths } => format!("files|{}", paths.join("\n")),
        }
    }

    pub fn matches_filter(&self, filter: &str) -> bool {
        match filter {
            "all" => true,
            "text" => matches!(self, Kind::Text { is_url: false, .. }),
            "links" => matches!(self, Kind::Text { is_url: true, .. }),
            "images" => matches!(self, Kind::Image { .. }),
            "files" => matches!(self, Kind::Files { .. }),
            _ => true,
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Item {
    pub id: String,
    pub data: Kind,
    #[serde(rename = "capturedAt")]
    pub captured_at: u64,
    #[serde(default)]
    pub pinned: bool,
}

pub fn is_link(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.chars().any(|c| c.is_whitespace()) {
        return false;
    }
    let lower = t.to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("www.")
        || lower.starts_with("ftp://")
        || lower.starts_with("mailto:")
}

pub fn is_color(text: &str) -> bool {
    let t = text.trim();
    let lower = t.to_ascii_lowercase();
    if let Some(hex) = lower.strip_prefix('#') {
        return matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit());
    }
    for prefix in ["rgb(", "rgba(", "hsl(", "hsla("] {
        if lower.starts_with(prefix) && lower.ends_with(')') {
            return t[prefix.len()..t.len() - 1]
                .split(|c| c == ',' || c == ' ' || c == '/')
                .filter(|s| !s.is_empty())
                .all(|s| s.trim_end_matches('%').parse::<f64>().is_ok());
        }
    }
    false
}

pub fn is_image_ext(path: &str) -> bool {
    matches!(
        Path::new(path)
            .extension()
            .map(|e| e.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
            .as_str(),
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "ico"
    )
}

// ---------------------------------------------------------------------------
// DPAPI
// ---------------------------------------------------------------------------

#[cfg(windows)]
fn dpapi(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB,
    };
    const UI_FORBIDDEN: u32 = 0x1;
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len() as u32,
        pbData: data.as_ptr() as *mut u8,
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &input,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                UI_FORBIDDEN,
                &mut out,
            )
        }
    };
    if ok == 0 || out.pbData.is_null() {
        return None;
    }
    let v = unsafe { std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec() };
    unsafe {
        LocalFree(out.pbData as *mut core::ffi::c_void);
    }
    Some(v)
}

#[derive(Serialize, Deserialize, Default)]
struct StoreFile {
    #[serde(default)]
    items: Vec<Item>,
}

pub struct Store {
    pub dir: PathBuf,
    pub items: Vec<Item>,
    pub auto_delete_hours: i32,
    pub history_limit: i32,
}

impl Store {
    pub fn load(dir: PathBuf) -> Store {
        let _ = fs::create_dir_all(dir.join("images"));
        let path = dir.join("native-items.dat");
        let mut items: Vec<Item> = Vec::new();
        let mut readable = true;
        if let Ok(raw) = fs::read(&path) {
            if raw.len() > 4 && &raw[..4] == b"EDP1" {
                if let Some(plain) = dpapi(&raw[4..], false) {
                    if let Ok(file) = serde_json::from_slice::<StoreFile>(&plain) {
                        items = file.items;
                    }
                } else {
                    // History cannot be read (other PC / lost keys): set it aside, never overwrite it.
                    let bak = dir.join(format!("native-items.dat.bak-{}", now_ms()));
                    let _ = fs::rename(&path, bak);
                    readable = false;
                }
            }
        }
        let mut store = Store {
            dir,
            items,
            auto_delete_hours: 0,
            history_limit: 250,
        };
        if readable {
            store.cleanup_orphan_images();
        }
        store
    }

    pub fn images_dir(&self) -> PathBuf {
        self.dir.join("images")
    }

    pub fn image_path(&self, image_id: &str) -> PathBuf {
        self.images_dir().join(format!("{}.png", image_id))
    }

    pub fn save(&self) {
        let file = StoreFile {
            items: self.items.clone(),
        };
        let Ok(json) = serde_json::to_vec(&file) else { return };
        let Some(enc) = dpapi(&json, true) else { return };
        let mut blob = Vec::with_capacity(enc.len() + 4);
        blob.extend_from_slice(b"EDP1");
        blob.extend_from_slice(&enc);
        let tmp = self.dir.join("native-items.dat.tmp");
        if fs::write(&tmp, &blob).is_ok() {
            let _ = fs::rename(&tmp, self.dir.join("native-items.dat"));
        }
    }

    fn cleanup_orphan_images(&mut self) {
        let mut keep: Vec<String> = Vec::new();
        for it in &self.items {
            match &it.data {
                Kind::Image { image_id, .. } => keep.push(format!("{}.png", image_id)),
                Kind::Files { paths } => {
                    for p in paths {
                        let path = std::path::Path::new(p);
                        if path.parent() == Some(self.images_dir().as_path()) {
                            if let Some(n) = path.file_name() {
                                keep.push(n.to_string_lossy().into_owned());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        if let Ok(rd) = fs::read_dir(self.images_dir()) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if !keep.iter().any(|k| k == &name) {
                    let _ = fs::remove_file(e.path());
                }
            }
        }
    }

    fn remove_image_for(&self, item: &Item) {
        if let Kind::Image { image_id, .. } = &item.data {
            let still_used = self.items.iter().any(|it| {
                matches!(&it.data, Kind::Image { image_id: id, .. } if id == image_id)
            });
            if !still_used {
                let _ = fs::remove_file(self.image_path(image_id));
            }
        }
    }

    /// Add a fresh capture. Returns true when the visible list changed in a way
    /// that should move it to the top (new item or promoted existing one).
    pub fn add(&mut self, data: Kind, png: Option<Vec<u8>>) -> bool {
        let key = data.content_key();
        let now = now_ms();
        if let Some(idx) = self.items.iter().position(|it| it.data.content_key() == key) {
            let mut existing = self.items.remove(idx);
            existing.captured_at = now;
            self.items.insert(0, existing);
            self.prune();
            self.save();
            return true;
        }
        if let Kind::Image { image_id, .. } = &data {
            if let Some(bytes) = png {
                let path = self.image_path(image_id);
                if fs::write(&path, &bytes).is_err() {
                    return false;
                }
            }
        }
        self.items.insert(
            0,
            Item {
                id: new_id(),
                data,
                captured_at: now,
                pinned: false,
            },
        );
        self.prune();
        self.save();
        true
    }

    /// Drop auto-expired items and trim the unpinned history to capacity.
    pub fn prune(&mut self) {
        self.prune_with(self.auto_delete_hours);
        self.trim_to_limit(self.history_limit);
    }

    pub fn prune_with(&mut self, auto_delete_hours: i32) {
        if auto_delete_hours > 0 {
            let cutoff = now_ms().saturating_sub(auto_delete_hours as u64 * 3_600_000);
            let mut removed: Vec<Item> = Vec::new();
            self.items.retain(|it| {
                let drop = !it.pinned && it.captured_at < cutoff;
                if drop {
                    removed.push(it.clone());
                }
                !drop
            });
            for it in &removed {
                self.remove_image_for(it);
            }
        }
    }

    pub fn trim_to_limit(&mut self, limit: i32) {
        let mut unpinned = 0usize;
        let mut removed: Vec<Item> = Vec::new();
        let limit = limit.max(1) as usize;
        self.items.retain(|it| {
            if it.pinned {
                return true;
            }
            unpinned += 1;
            if unpinned > limit {
                removed.push(it.clone());
                false
            } else {
                true
            }
        });
        for it in &removed {
            self.remove_image_for(it);
        }
    }

    pub fn toggle_pin(&mut self, id: &str) {
        if let Some(it) = self.items.iter_mut().find(|it| it.id == id) {
            it.pinned = !it.pinned;
        }
        self.save();
    }

    pub fn item_paths(&self, kind: &Kind) -> Vec<String> {
        match kind {
            Kind::Image { image_id, .. } => vec![self.image_path(image_id).to_string_lossy().into_owned()],
            Kind::Files { paths } => paths.clone(),
            Kind::Text { .. } => Vec::new(),
        }
    }

    /// Merge the source card into the target card as a stack.
    /// Returns the translation key of the error toast when it cannot merge.
    pub fn merge_into(&mut self, source_id: &str, target_id: &str) -> Result<(), &'static str> {
        if source_id == target_id {
            return Err("toast.mergeIncompatible");
        }
        let Some(src) = self.items.iter().find(|it| it.id == source_id).cloned() else {
            return Err("toast.mergeIncompatible");
        };
        let Some(dst) = self.items.iter().find(|it| it.id == target_id).cloned() else {
            return Err("toast.mergeIncompatible");
        };
        let kinds_ok = |k: &Kind| matches!(k, Kind::Image { .. } | Kind::Files { .. });
        if matches!(src.data, Kind::Text { .. }) && matches!(dst.data, Kind::Text { .. }) {
            return Err("toast.mergeTextLinks");
        }
        if !kinds_ok(&src.data) || !kinds_ok(&dst.data) {
            return Err("toast.mergeIncompatible");
        }
        let mut paths = self.item_paths(&dst.data);
        for p in self.item_paths(&src.data) {
            if !paths.contains(&p) {
                paths.push(p);
            }
        }
        if paths.len() > MAX_STACK {
            let all_images = paths.iter().all(|p| is_image_ext(p));
            return Err(if all_images { "toast.mergeImagesFull" } else { "toast.mergeFilesFull" });
        }
        if let Some(dst_it) = self.items.iter_mut().find(|it| it.id == target_id) {
            dst_it.data = Kind::Files { paths };
            dst_it.captured_at = now_ms();
            dst_it.pinned = dst_it.pinned || src.pinned;
        }
        self.items.retain(|it| it.id != source_id);
        self.save();
        Ok(())
    }

    pub fn delete(&mut self, id: &str) {
        if let Some(idx) = self.items.iter().position(|it| it.id == id) {
            let it = self.items.remove(idx);
            self.remove_image_for(&it);
        }
        self.save();
    }

    pub fn promote(&mut self, id: &str) {
        if let Some(idx) = self.items.iter().position(|it| it.id == id) {
            let mut it = self.items.remove(idx);
            if !it.pinned {
                it.captured_at = now_ms();
                self.items.insert(0, it);
                self.save();
            } else {
                self.items.insert(idx, it);
            }
        }
    }

    /// Remove every item except pinned ones.
    pub fn clear(&mut self) -> usize {
        let mut removed: Vec<Item> = Vec::new();
        self.items.retain(|it| {
            if it.pinned {
                true
            } else {
                removed.push(it.clone());
                false
            }
        });
        for it in &removed {
            self.remove_image_for(it);
        }
        self.save();
        removed.len()
    }

    pub fn clear_unpinned_on_start(&mut self) {
        let _ = self.clear();
    }
}
