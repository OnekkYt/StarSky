**Star sky✨️ v0.9.3: fixes preparation freeze on Android FUSE, fixes missing letters & golden ✨ sparkle color in setup UI, plus fast single-file persistent Minecraft backup (`StarSky/.resources.pack`), new Star sky✨️ icon & rebrand, and Mag Book v2.1.1.**

## Install / Update

- Download **`StarSky-0.9.3-arm64-v8a.apk`** below and install it on modern 64-bit Android phones.
- **Other devices:** older 32-bit phones take `armeabi-v7a`; x86 tablets and emulators take `x86_64` or `x86`.

## What's Fixed & New in v0.9.3

### Fixed Setup Freeze After `Sound assets ready` + Instant Persistent Updates
- Fixed first-time preparation stalling after `"Sound assets ready"` on Android 11–15 FUSE storage by keeping active game resources on fast internal storage (instant 0.001s activation & 10× faster game loading) while streaming a single sequential uncompressed backup file (**`StarSky/.resources.pack`**) to shared storage in ~2–4 seconds in the background.
- On future updates, reinstalls, or switching between Release/Preview/Dev builds, allowing file access automatically restores `StarSky/.resources.pack` in ~2–4 seconds with live MB progress — **zero Mojang re-download, zero Java preparation**.
- Automatically cleans up any leftover loose `StarSky/.resources` staging folder from `v0.9.2`.

### Fixed Missing Letters & Golden `✨` Sparkle Color
- Fixed `ui_theme` atlas overflow permanently hiding glyphs with zero left bearing (`m`, `S`, `G`, `h`) during setup.
- Fixed the `✨` sparkle glyph color encoding in `Star sky✨️` so it renders warm gold (`#FFD84D`) instead of cyan/blue.

### Also Included from v0.9.2
- **New `Star sky✨️` Icon & Full Rebrand** across Android app icons, launcher header, splash/boot screens, restart screen, dialogs, notifications, and translations.
- **Mag Book v2.1.1 (Toggleable in Settings):** 2400px high-DPI PDF rendering + margin trimming, 500% zoom, 24 FPS `MBV2` MP4 video books, syntax-highlighted Code Books + sandboxed live PHP/HTML/CSS/JS execution with `mc_player()`/`mc_pos()`/`mc_dimension()`, and v2/v1 storage & wire protocol.
- **Bidirectional ViaVersion (`1.20.2 – 26.3`), Villager Trade Fix, Toggleable Fullbright Everywhere, and Persistent Macros (`horizon-macros.json`).**

## Report a bug

Open an [issue on OnekkYt/StarSky](https://github.com/OnekkYt/StarSky/issues/new/choose) and attach a diagnostic ZIP (**Options → Diagnostics → Export**, or long-press the app icon → **Diagnostics**).

---

Star sky✨️ is unofficial: not an official Minecraft product, and not approved by or associated with Mojang or Microsoft. Maintained by [@OnekkYt](https://github.com/OnekkYt), built on top of [Horizon](https://github.com/ludovic111/horizon) ([@ludovic111](https://github.com/ludovic111)) and upstream Android port work by [@JuanLuci](https://github.com/JuanLuci) & [@Vasysik](https://github.com/Vasysik). MIT licensed.
