# Edge-Drop Native (Rust + Win32)

Native Windows build of Edge-Drop. Win32 API + GDI+ only, with no browser engine.

For the feature list, language selection and architecture diagram, see the [main README](../README.md).

## Build

```powershell
cargo build --release --manifest-path native/Cargo.toml
```

Output: `native/target/release/EdgeDrop.exe`. GitHub Actions (`.github/workflows/build.yml`) builds it on `windows-latest` and uploads `dist/EdgeDrop.exe` as the `EdgeDrop-Windows` artifact.

## Known limits

- Drag files in from Explorer works; drag-out to other apps is not implemented.
- Only plain text is captured (no HTML/rich text payloads).
- Search input uses `WM_CHAR`, so IME composition is not supported.

## Layout

| File | Purpose |
| :--- | :--- |
| `src/main.rs` | Entry point, single instance, message loop |
| `src/app.rs` | Window procedure, hover, hotkey, tray, clipboard, drag-in, actions |
| `src/ui.rs` | Drawing of shelf, top dock, cards, settings, flyouts and overlays |
| `src/gfx.rs` | GDI+ wrapper, caches, text layout |
| `src/anim.rs` | Springs and easing |
| `src/model.rs` | Items, settings, DPAPI store |
| `src/clipboard.rs` | Clipboard read/write, image decoding |
| `src/mediainfo.rs` | File kinds, link previews, colors |
| `src/i18n.rs` | Language table; embeds `../resources/langs` (en, es, fr) |
| `src/onboarding.rs` | First-run tour |
| `src/sound.rs` | Synthesized sounds |
| `src/updater.rs` | Update check |
| `src/util.rs` | UTF-16 and bitmap helpers |
| `assets/` | Embedded fonts, icons, art and grain texture |
