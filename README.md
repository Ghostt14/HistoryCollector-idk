# Edge-Drop (Native Windows)

A clipboard shelf that lives on the edge of your screen. It stays as a slim black bar on the left, right or top edge. Hover the edge and the shelf slides out with your clipboard history, ready to paste.

This is the native rewrite: Rust + Win32 + GDI+. No Electron, no Chromium, no web view. It ships as one small `EdgeDrop.exe`.

## Features

- Clipboard history for text, links, images and files.
- Click a card to copy it and paste it anywhere.
- Search with a full text caret (arrow keys, Home, End, Delete), filter pills, and a pinned section.
- Expand a card to see the image, text, link or color before you paste.
- Drag files onto the shelf to save them ("Drop to save").
- Pin items to keep them safe. Pinned items are never removed by Delete ALL.
- Clear turns into a red **Delete ALL** button: the first click asks for confirmation, the second click removes all history except pinned items. Move the pointer away and it turns back into Clear.
- No right-click menus. All actions are on hover buttons (pin, expand, delete) and the settings page.
- English, Spanish and French languages.
- Reactive synthesized sounds.
- History is encrypted with Windows DPAPI and stored in `%APPDATA%\Edge-Drop`. Nothing is uploaded.
- Smooth scrolling, spring animations and low memory use.

## Language

The app ships three language packs: English (`en`), Spanish (`es`) and French (`fr`). They live in `resources/langs/` and are embedded into the executable at build time, so the `.exe` needs no files next to it.

- On first run the app follows the Windows display language: Spanish and French are detected, everything else falls back to English.
- You can change the language in Settings → Behaviour → Language. The list is System default, English, Español, Français.
- To add or remove a language, edit the `LANGS` table in `native/src/i18n.rs` and add or remove the matching `resources/langs/<code>.json` file.

## Architecture

```mermaid
flowchart LR
  subgraph Shell["Win32 shell — main.rs, app.rs"]
    MSG["Message loop<br/>clipboard · keys · hotkey · tray · drop files"]
    HOOK["Low-level mouse wheel hook"]
    POLL["Hover and external drag poll"]
    STATE["App state<br/>springs · smooth scroll · settings · toasts"]
  end
  subgraph Core["Core modules"]
    CLIP["clipboard.rs<br/>read / write clipboard"]
    MODEL["model.rs<br/>items · settings · DPAPI store"]
    MEDIA["mediainfo.rs<br/>file kinds · links · colors"]
    I18N["i18n.rs<br/>language packs"]
    SND["sound.rs<br/>synthesized sounds"]
    UPD["updater.rs"]
    ONB["onboarding.rs"]
  end
  subgraph Draw["Drawing — ui.rs, gfx.rs"]
    UI["ui.rs<br/>shelf · cards · settings · flyouts · overlays"]
    GFX["gfx.rs<br/>GDI+ backbuffer · cached fonts, icons, bitmaps"]
  end
  WIN["Window<br/>shape region + BitBlt"]
  MSG --> STATE
  HOOK --> STATE
  POLL --> STATE
  CLIP --> STATE
  STATE --> UI
  UI --> GFX
  GFX --> WIN
  STATE --> CLIP
  STATE --> MODEL
  STATE --> SND
  UI --> MEDIA
  UI --> I18N
  STATE --> UPD
  STATE --> ONB
```

| File | Role |
| :--- | :--- |
| `native/src/main.rs` | Entry point, single instance, message loop |
| `native/src/app.rs` | Window procedure, hover, hotkey, tray, clipboard watcher, drag-in, actions |
| `native/src/ui.rs` | Drawing of the shelf, top dock, cards, settings, flyouts and overlays |
| `native/src/gfx.rs` | GDI+ wrapper: fonts, icons, shapes, gradients, text layout and caches |
| `native/src/model.rs` | Items, settings, DPAPI-encrypted store, file helpers |
| `native/src/clipboard.rs` | Clipboard read/write, image decoding, paste key input |
| `native/src/mediainfo.rs` | File kinds, link previews, color parsing, text previews |
| `native/src/i18n.rs` | Language table and lookup; embeds `resources/langs/*.json` |
| `native/src/onboarding.rs` | First-run tour window |
| `native/src/sound.rs` | Synthesized UI sounds |
| `native/src/updater.rs` | Update check and relaunch helper |
| `native/src/anim.rs` | Spring and easing math |
| `native/src/util.rs` | UTF-16 and bitmap helpers |
| `resources/langs/` | Language packs: `en.json`, `es.json`, `fr.json` |

## Build

```powershell
cargo build --release --manifest-path native/Cargo.toml
```

Output: `native/target/release/EdgeDrop.exe`. GitHub Actions (`.github/workflows/build.yml`) builds it on `windows-latest` and uploads `dist/EdgeDrop.exe` as the `EdgeDrop-Windows` artifact.
