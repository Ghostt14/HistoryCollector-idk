//! Display helpers that mirror the Electron app: file kinds and colours,
//! colour-code parsing, link previews, text previews, byte sizes and relative
//! times.

use crate::i18n::I18n;
use crate::model::{now_ms, Item, Kind};
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CardStyle {
    Folder,
    Text,
    Link,
    Color,
    Code,
}

/// Decides which card layout an item uses, mirroring the original item view.
pub fn card_style(it: &Item) -> CardStyle {
    match &it.data {
        Kind::Image { .. } | Kind::Files { .. } => CardStyle::Folder,
        Kind::Text { text, is_url, is_color } => {
            let trimmed = text.trim();
            let looks_color = parse_color(trimmed).is_some()
                && trimmed.chars().count() <= 64
                && !trimmed.contains('\n')
                && !trimmed.contains("://");
            if looks_color {
                CardStyle::Color
            } else if *is_url || crate::model::is_link(text) {
                CardStyle::Link
            } else if looks_like_code(text) {
                CardStyle::Code
            } else {
                let _ = is_color;
                CardStyle::Text
            }
        }
    }
}

// ---------------------------------------------------------------------------
// File kinds (same categories, labels and colours as src/lib/fileKind.ts)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileKind {
    pub kind: &'static str,
    pub color: u32, // 0xRRGGBB
}

pub fn kind_info(kind: &str) -> FileKind {
    match kind {
        "pdf" => FileKind { kind: "pdf", color: 0xEF4444 },
        "word" => FileKind { kind: "word", color: 0x3B9CFF },
        "excel" => FileKind { kind: "excel", color: 0x10B981 },
        "powerpoint" => FileKind { kind: "powerpoint", color: 0xFF6B35 },
        "archive" => FileKind { kind: "archive", color: 0xF59E0B },
        "text" => FileKind { kind: "text", color: 0x94A3B8 },
        "code" => FileKind { kind: "code", color: 0x818CF8 },
        "audio" => FileKind { kind: "audio", color: 0xF43F5E },
        "video" => FileKind { kind: "video", color: 0xA855F7 },
        "image" => FileKind { kind: "image", color: 0x06B6D4 },
        "executable" => FileKind { kind: "executable", color: 0xF59E0B },
        "folder" => FileKind { kind: "folder", color: 0xFFDA44 },
        _ => FileKind { kind: "file", color: 0xCBD5E1 },
    }
}

pub fn ext_of(path: &str) -> String {
    Path::new(path)
        .extension()
        .map(|e| e.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

pub fn file_kind_of(path: &str, is_dir: bool) -> FileKind {
    if is_dir {
        return kind_info("folder");
    }
    let ext = ext_of(path);
    let kind = match ext.as_str() {
        "pdf" => "pdf",
        "doc" | "docx" | "docm" | "odt" | "rtf" | "pages" => "word",
        "xls" | "xlsx" | "xlsm" | "csv" | "ods" | "numbers" => "excel",
        "ppt" | "pptx" | "pptm" | "odp" | "key" => "powerpoint",
        "zip" | "rar" | "7z" | "tar" | "gz" | "bz2" | "xz" | "iso" => "archive",
        "txt" | "md" | "markdown" | "log" | "rtf2" => "text",
        "js" | "ts" | "jsx" | "tsx" | "json" | "html" | "css" | "scss" | "py" | "java" | "c"
        | "cpp" | "cs" | "go" | "rs" | "rb" | "php" | "sh" | "yml" | "yaml" | "xml" | "sql"
        | "vue" | "svelte" => "code",
        "mp3" | "wav" | "flac" | "aac" | "ogg" | "m4a" | "wma" => "audio",
        "mp4" | "mkv" | "avi" | "mov" | "wmv" | "flv" | "webm" | "m4v" => "video",
        "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "svg" | "avif" | "ico" | "tif"
        | "tiff" | "jfif" | "pjpeg" | "pjp" => "image",
        "exe" | "msi" | "bat" | "cmd" | "ps1" | "apk" | "app" | "dll" | "dmg" | "pkg" | "deb"
        | "rpm" | "appx" | "msix" | "appinstaller" => "executable",
        "folder" => "folder",
        _ => "file",
    };
    kind_info(kind)
}

/// Short badge text for a file kind (the lower-case tag shown on the card).
pub fn kind_badge(i18n: &I18n, kind: &str) -> String {
    i18n.t(&format!("badge.{}", kind))
}

// ---------------------------------------------------------------------------
// Colour codes
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct ColorInfo {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: f32,
    pub is_light: bool,
    pub display: String,
}

fn clamp_f(v: f64, lo: f64, hi: f64) -> f64 {
    v.max(lo).min(hi)
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> (u8, u8, u8) {
    let h = (((h % 360.0) + 360.0) % 360.0) / 360.0;
    let s = clamp_f(s, 0.0, 100.0) / 100.0;
    let l = clamp_f(l, 0.0, 100.0) / 100.0;
    if s == 0.0 {
        let v = (l * 255.0).round() as u8;
        return (v, v, v);
    }
    let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
    let p = 2.0 * l - q;
    let hue = |mut t: f64| -> f64 {
        if t < 0.0 {
            t += 1.0;
        }
        if t > 1.0 {
            t -= 1.0;
        }
        if t < 1.0 / 6.0 {
            p + (q - p) * 6.0 * t
        } else if t < 0.5 {
            q
        } else if t < 2.0 / 3.0 {
            p + (q - p) * (2.0 / 3.0 - t) * 6.0
        } else {
            p
        }
    };
    (
        (hue(h + 1.0 / 3.0) * 255.0).round() as u8,
        (hue(h) * 255.0).round() as u8,
        (hue(h - 1.0 / 3.0) * 255.0).round() as u8,
    )
}

/// Parses hex, rgb/rgba and hsl/hsla colour codes, like the original card.
pub fn parse_color(raw: &str) -> Option<ColorInfo> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let finish = |r: u8, g: u8, b: u8, a: f32, display: &str| -> ColorInfo {
        let perceived = (r as f64 * 299.0 + g as f64 * 587.0 + b as f64 * 114.0) / 1000.0;
        let eff = perceived * a as f64 + 20.0 * (1.0 - a as f64);
        ColorInfo {
            r,
            g,
            b,
            a,
            is_light: eff >= 140.0,
            display: display.to_string(),
        }
    };
    if let Some(body) = s.strip_prefix('#') {
        if !body.chars().all(|c| c.is_ascii_hexdigit()) {
            return None;
        }
        let bytes: Vec<u8> = body
            .chars()
            .map(|c| c.to_digit(16).unwrap_or(0) as u8)
            .collect();
        let (r, g, b, a) = match body.len() {
            3 => (bytes[0] * 17, bytes[1] * 17, bytes[2] * 17, 1.0),
            4 => (bytes[0] * 17, bytes[1] * 17, bytes[2] * 17, (bytes[3] * 17) as f32 / 255.0),
            6 => (bytes[0] * 16 + bytes[1], bytes[2] * 16 + bytes[3], bytes[4] * 16 + bytes[5], 1.0),
            8 => (
                bytes[0] * 16 + bytes[1],
                bytes[2] * 16 + bytes[3],
                bytes[4] * 16 + bytes[5],
                (bytes[6] * 16 + bytes[7]) as f32 / 255.0,
            ),
            _ => return None,
        };
        return Some(finish(r, g, b, a, s));
    }
    let lower = s.to_ascii_lowercase();
    for prefix in ["rgba(", "rgb(", "hsla(", "hsl("] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            let inner = rest.strip_suffix(')')?;
            let is_hsl = prefix.starts_with("hsl");
            let parts: Vec<&str> = inner
                .split(|c| c == ',' || c == '/' || c == ' ')
                .filter(|p| !p.is_empty())
                .collect();
            if parts.len() < 3 {
                return None;
            }
            let a = if parts.len() >= 4 {
                let p = parts[3];
                if let Some(pct) = p.strip_suffix('%') {
                    clamp_f(pct.parse::<f64>().ok()? / 100.0, 0.0, 1.0) as f32
                } else {
                    clamp_f(p.parse::<f64>().ok()?, 0.0, 1.0) as f32
                }
            } else {
                1.0
            };
            if is_hsl {
                let h = parts[0].trim_end_matches("deg").parse::<f64>().ok()?;
                let sat = parts[1].trim_end_matches('%').parse::<f64>().ok()?;
                let l = parts[2].trim_end_matches('%').parse::<f64>().ok()?;
                let (r, g, b) = hsl_to_rgb(h, sat, l);
                return Some(finish(r, g, b, a, s));
            }
            let r = clamp_f(parts[0].parse::<f64>().ok()?.round(), 0.0, 255.0) as u8;
            let g = clamp_f(parts[1].parse::<f64>().ok()?.round(), 0.0, 255.0) as u8;
            let b = clamp_f(parts[2].parse::<f64>().ok()?.round(), 0.0, 255.0) as u8;
            return Some(finish(r, g, b, a, s));
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Text previews and sizes
// ---------------------------------------------------------------------------

/// Collapse whitespace and trim the text for the card preview (max 160 chars).
pub fn preview_text(text: &str) -> String {
    let head: String = text.chars().take(640).collect();
    let single = head.split_whitespace().collect::<Vec<_>>().join(" ");
    if single.chars().count() <= 160 {
        return single;
    }
    let mut out: String = single.chars().take(159).collect();
    out.push('…');
    out
}

pub fn is_internal_image_name(name: &str) -> bool {
    let base = name.to_ascii_lowercase();
    let looks_hash = match base.rfind('.') {
        Some(dot) => {
            let stem = &base[..dot];
            let ext = &base[dot + 1..];
            let mut parts = stem.split('-');
            match (parts.next(), parts.next(), parts.next()) {
                (Some(a), Some(b), None) => {
                    (6..=12).contains(&a.len())
                        && (6..=12).contains(&b.len())
                        && a.chars().all(|c| c.is_ascii_alphanumeric())
                        && b.chars().all(|c| c.is_ascii_alphanumeric())
                        && !ext.is_empty()
                }
                _ => false,
            }
        }
        None => false,
    };
    looks_hash
}

/// Display name for an image/file entry. Internal screenshot files become a
/// readable "Screenshot Dec 21, 05:12" style title.
pub fn image_display_name(path: &str, captured_at: u64, source_screenshot: bool, i18n: &I18n) -> String {
    let base = file_name_of(path);
    if is_internal_image_name(&base) {
        let label = if source_screenshot {
            i18n.t("item.screenshot")
        } else {
            i18n.t("item.imageItem")
        };
        let date = short_date_time(captured_at);
        return i18n.tf("item.imageNameAt", &[("label", &label), ("date", &date.0), ("time", &date.1)]);
    }
    if base.is_empty() {
        path.to_string()
    } else {
        base
    }
}

pub fn file_name_of(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

pub fn short_date_time(ts_ms: u64) -> (String, String) {
    // Small civil-time conversion (UTC based; close enough for the label).
    let secs = ts_ms / 1000;
    let days = secs / 86400;
    let rem = secs % 86400;
    let hour = rem / 3600;
    let minute = (rem % 3600) / 60;
    let h12 = if hour % 12 == 0 { 12 } else { hour % 12 };
    let ampm = if hour < 12 { "AM" } else { "PM" };
    (format!("{} {}", month_name(days), day_of_month(days)), format!("{}:{:02} {}", h12, minute, ampm))
}

fn month_name(days_since_epoch: u64) -> &'static str {
    let (_, m, _) = civil_from_days(days_since_epoch as i64);
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"]
        .get((m as usize).saturating_sub(1))
        .copied()
        .unwrap_or("Jan")
}

fn day_of_month(days_since_epoch: u64) -> u32 {
    civil_from_days(days_since_epoch as i64).2
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

#[allow(dead_code)]
pub fn size_number(n: f64) -> String {
    format!("{:.1}", n)
}

#[allow(dead_code)]
pub fn fmt_bytes(i18n: &I18n, bytes: u64) -> String {
    let b = bytes.to_string();
    if bytes < 1024 {
        i18n.tf("units.bytes", &[("n", &b)])
    } else if bytes < 1024 * 1024 {
        let n = size_number(bytes as f64 / 1024.0);
        i18n.tf("units.kb", &[("n", &n)])
    } else {
        let n = size_number(bytes as f64 / 1_048_576.0);
        i18n.tf("units.mb", &[("n", &n)])
    }
}

/// Relative time, close to Intl.RelativeTimeFormat narrow output in English
/// ("5m ago"), using the translated "ago" word for other languages.
pub fn rel_time(i18n: &I18n, ts_ms: u64) -> String {
    let now = now_ms();
    let diff = now.saturating_sub(ts_ms) / 1000;
    if diff < 5 {
        return i18n.t("item.justNow");
    }
    let ago = i18n.t("item.ago");
    let fmt = |n: u64, unit: &str| -> String {
        let base = format!("{}{} {}", n, unit, ago);
        base.trim().to_string()
    };
    if diff < 60 {
        return fmt(diff, "s");
    }
    if diff < 3600 {
        return fmt((diff as f64 / 60.0).round() as u64, "m");
    }
    if diff < 86400 {
        return fmt((diff as f64 / 3600.0).round() as u64, "h");
    }
    if diff < 604800 {
        return fmt((diff as f64 / 86400.0).round() as u64, "d");
    }
    let secs = ts_ms / 1000;
    let days = secs / 86400;
    let (y, m, d) = civil_from_days(days as i64);
    format!("{}/{}/{}", m, d, y)
}

// ---------------------------------------------------------------------------
// Link previews (offline, simplified from src/lib/urlPreview.ts)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct UrlInfo {
    pub domain: String,
    pub top: String,
    pub body: String,
}

fn brand(host: &str) -> Option<&'static str> {
    let h = host.strip_prefix("www.").unwrap_or(host);
    let known: &[(&str, &str)] = &[
        ("github.com", "GitHub"), ("gist.github.com", "GitHub Gist"), ("gitlab.com", "GitLab"),
        ("stackoverflow.com", "Stack Overflow"), ("youtube.com", "YouTube"), ("youtu.be", "YouTube"),
        ("music.youtube.com", "YouTube Music"), ("x.com", "X"), ("twitter.com", "X"),
        ("reddit.com", "Reddit"), ("redd.it", "Reddit"), ("wikipedia.org", "Wikipedia"),
        ("google.com", "Google"), ("docs.google.com", "Google Docs"), ("drive.google.com", "Google Drive"),
        ("mail.google.com", "Gmail"), ("maps.google.com", "Google Maps"), ("gemini.google.com", "Google Gemini"),
        ("microsoft.com", "Microsoft"), ("learn.microsoft.com", "Microsoft Learn"), ("github.io", "GitHub Pages"),
        ("openai.com", "OpenAI"), ("chatgpt.com", "ChatGPT"), ("chat.openai.com", "ChatGPT"),
        ("claude.ai", "Claude"), ("anthropic.com", "Anthropic"), ("figma.com", "Figma"),
        ("notion.so", "Notion"), ("notion.site", "Notion"), ("linear.app", "Linear"), ("vercel.com", "Vercel"),
        ("netlify.app", "Netlify"), ("netlify.com", "Netlify"), ("npmjs.com", "npm"), ("pypi.org", "PyPI"),
        ("crates.io", "crates.io"), ("discord.com", "Discord"), ("discord.gg", "Discord"),
        ("t.me", "Telegram"), ("telegram.org", "Telegram"), ("whatsapp.com", "WhatsApp"), ("wa.me", "WhatsApp"),
        ("instagram.com", "Instagram"), ("facebook.com", "Facebook"), ("tiktok.com", "TikTok"),
        ("linkedin.com", "LinkedIn"), ("medium.com", "Medium"), ("substack.com", "Substack"),
        ("dev.to", "DEV Community"), ("news.ycombinator.com", "Hacker News"), ("twitch.tv", "Twitch"),
        ("vimeo.com", "Vimeo"), ("spotify.com", "Spotify"), ("open.spotify.com", "Spotify"),
        ("amazon.com", "Amazon"), ("amzn.to", "Amazon"), ("amazon.in", "Amazon"), ("flipkart.com", "Flipkart"),
        ("netflix.com", "Netflix"), ("imdb.com", "IMDb"), ("pinterest.com", "Pinterest"),
        ("bit.ly", "Bitly"), ("tinyurl.com", "TinyURL"), ("t.co", "X"), ("duckduckgo.com", "DuckDuckGo"),
        ("bing.com", "Bing"), ("yahoo.com", "Yahoo"), ("apple.com", "Apple"), ("icloud.com", "iCloud"),
        ("dropbox.com", "Dropbox"), ("canva.com", "Canva"), ("dribbble.com", "Dribbble"), ("behance.net", "Behance"),
        ("unsplash.com", "Unsplash"), ("leetcode.com", "LeetCode"), ("rust-lang.org", "Rust"), ("python.org", "Python"),
        ("docs.python.org", "Python Docs"), ("nodejs.org", "Node.js"), ("react.dev", "React"), ("tailwindcss.com", "Tailwind CSS"),
        ("huggingface.co", "Hugging Face"), ("kaggle.com", "Kaggle"), ("arxiv.org", "arXiv"),
        ("nytimes.com", "The New York Times"), ("bbc.com", "BBC"), ("bbc.co.uk", "BBC"), ("theguardian.com", "The Guardian"),
        ("reuters.com", "Reuters"), ("bloomberg.com", "Bloomberg"), ("stackexchange.com", "Stack Exchange"),
    ];
    let bare = h;
    if let Some((_, name)) = known.iter().find(|(d, _)| *d == bare) {
        return Some(name);
    }
    // Subdomains of well-known sites keep the brand (docs.github.com -> GitHub).
    for (d, name) in known {
        if !matches!(*d, "github.io" | "netlify.app" | "vercel.app" | "notion.site" | "substack.com" | "blogspot.com" | "medium.com") {
            if bare.ends_with(&format!(".{}", d)) || bare == *d {
                return Some(name);
            }
        }
    }
    None
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let hex = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push((h << 4) | l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn slug_title(seg: &str) -> String {
    let clean = seg
        .trim_end_matches(|c: char| c == '/' || c.is_ascii_digit() && false)
        .rsplit('-')
        .filter(|p| !p.is_empty() && !p.chars().all(|c| c.is_ascii_digit()) && p.len() <= 24)
        .take(12)
        .collect::<Vec<_>>();
    let joined = clean.join(" ");
    let mut chars = joined.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

pub fn parse_url_info(raw: &str) -> UrlInfo {
    let mut url = raw.trim().to_string();
    if url.is_empty() {
        return UrlInfo::default();
    }
    let lower = url.to_ascii_lowercase();
    if !lower.contains("://") && !lower.starts_with("mailto:") {
        url = format!("https://{}", url.trim_start_matches("www."));
    }
    let scheme_free = url.split_once("://").map(|(_, r)| r).unwrap_or(&url);
    let no_hash = scheme_free.split('#').next().unwrap_or(scheme_free);
    let (host_path, _query) = no_hash.split_once('?').unwrap_or((no_hash, ""));
    let (host_raw, path) = match host_path.find('/') {
        Some(i) => (&host_path[..i], &host_path[i..]),
        None => (host_path, ""),
    };
    let domain = host_raw.strip_prefix("www.").unwrap_or(host_raw).to_ascii_lowercase();
    let segments: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let service = brand(&domain).map(|s| s.to_string()).unwrap_or_else(|| {
        let base = domain.split('.').next().unwrap_or(&domain);
        let mut chars = base.chars();
        match chars.next() {
            Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
            None => domain.clone(),
        }
    });
    let mut subtitle = String::new();
    let mut title = String::new();
    let host = domain.as_str();
    if host.ends_with("github.com") && segments.len() >= 2 {
        title = if segments[1] == "issues" || segments[1] == "pull" {
            subtitle = if segments[1] == "pull" { "Pull Request".into() } else { "Issue".into() };
            slug_title(segments[0])
        } else {
            format!("{} / {}", segments[0], segments[1].trim_end_matches(".git"))
        };
    } else if (host == "youtube.com" || host == "music.youtube.com") && segments.first() == Some(&"watch") {
        subtitle = "Video".into();
        title = slug_title(scheme_free).to_string();
    } else if host == "youtu.be" && !segments.is_empty() {
        subtitle = "Video".into();
    } else if host == "x.com" && segments.len() >= 2 && segments[1] == "status" {
        subtitle = "Post".into();
        title = format!("@{}", segments[0]);
    } else if host.ends_with("reddit.com") && segments.len() >= 3 && segments[0] == "r" {
        subtitle = "Post".into();
        title = format!("r/{}", segments[1]);
    } else if host == "wikipedia.org" || host.ends_with(".wikipedia.org") {
        subtitle = "Article".into();
        if let Some(s) = segments.last() {
            title = slug_title(s);
        }
    } else if host.ends_with("google.com") && segments.first() == Some(&"search") {
        subtitle = "Search".into();
    } else if let Some(last) = segments.last() {
        let t = slug_title(last.split('.').next().unwrap_or(last));
        if !t.is_empty() && t.len() > 2 {
            title = t;
        }
    }
    let decoded_path = percent_decode(path);
    let display_url = format!("{}{}", domain, decoded_path).trim_end_matches('/').to_string();
    let top = if subtitle.is_empty() {
        service.clone()
    } else {
        format!("{} · {}", service, subtitle)
    };
    let has_title = {
        let c = title.trim().to_ascii_lowercase();
        !c.is_empty()
            && c != display_url.to_ascii_lowercase()
            && c != domain
            && c != service.to_ascii_lowercase()
    };
    let body = if has_title { title.clone() } else { display_url.clone() };
    UrlInfo { domain, top, body }
}

// ---------------------------------------------------------------------------
// Tiny code detection (for the code card preview)
// ---------------------------------------------------------------------------

pub fn looks_like_code(text: &str) -> bool {
    let t = text.trim();
    if t.is_empty() || t.len() > 20000 {
        return false;
    }
    let lines: Vec<&str> = t.lines().collect();
    if lines.len() < 2 {
        // One-liners only when they are clearly code.
        return (t.contains("=>") || t.contains("();") || t.contains(" = function"))
            && !t.contains("http://")
            && !t.contains("https://");
    }
    let mut score = 0;
    let joined = t;
    if joined.contains("```") {
        score += 3;
    }
    if joined.contains('{') && joined.contains('}') {
        score += 1;
    }
    if joined.contains(';') && lines.iter().filter(|l| l.trim_end().ends_with(';')).count() >= 2 {
        score += 2;
    }
    let kw = [
        "function ", "const ", "let ", "var ", "def ", "class ", "import ", "from ", "return ",
        "export ", "public ", "private ", "void ", "fn ", "impl ", "struct ", "SELECT ", "CREATE TABLE",
        "#include", "package ", "print(", "console.log", "=>",
    ];
    if kw.iter().any(|k| joined.contains(k)) {
        score += 2;
    }
    if joined.contains("</") && joined.contains('>') {
        score += 2;
    }
    if joined.contains(":\n") && lines.iter().any(|l| l.starts_with("  ")) {
        score += 1;
    }
    // Plain prose with a colon shouldn't count.
    if joined.contains("://") && lines.len() < 3 {
        score -= 1;
    }
    score >= 3
}

pub fn bytes_or_zero(path: &str) -> (u64, bool) {
    match std::fs::metadata(path) {
        Ok(m) => (m.len(), m.is_dir()),
        Err(_) => (0, false),
    }
}
