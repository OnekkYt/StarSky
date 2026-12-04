**Star sky✨️ v0.9.2: new Star sky✨️ icon & full rebrand, Mag Book v2.1.1 (2400px high-DPI PDF, 500% zoom, 24 FPS MP4 video books & live PHP/HTML/CSS/JS sandboxed Code Books), and persistent Mojang resources across updates.**

## Install / Update

- Download **`StarSky-0.9.2-arm64-v8a.apk`** below and install it on modern 64-bit Android phones.
- **Other devices:** older 32-bit phones take `armeabi-v7a`; x86 tablets and emulators take `x86_64` or `x86`.
- **No more re-downloading Mojang files after updates:** once you allow access to the `StarSky` folder, prepared Minecraft 26.3 resources are stored persistently in `StarSky/.resources` (shared across Release, Preview, and Dev builds). Existing installs automatically mirror their prepared resources in the background so future updates and reinstalls skip the Mojang download completely.

## What's New in v0.9.2

### New `Star sky✨️` Icon & Full Rebrand
- Brand-new cropped golden voxel-star icon across the Android app icon, launcher header, splash/boot screens, and restart screen.
- Every user-facing launcher title, dialog, notification, and translation now uses **`Star sky✨️`** with crisp golden `✨` rendering.

### Persistent Mojang Game Files Across Updates
- Prepared Minecraft 26.3 resources now persist in shared storage (`StarSky/.resources`, hidden from Android Gallery via `.nomedia`), with atomic cross-device staging and non-blocking background migration from existing installs.

### Mag Book v2.1.1 Upgrade (Toggleable in Settings)
Native Rust rewrite of [OnekkYt/mag-book](https://github.com/OnekkYt/mag-book) **v2.1.1** integrated into both the **Star sky✨️** Launcher and in-game:
- **Crisp High-DPI PDFs & Manga (500% Zoom):** 2400px native Android `PdfRenderer` rendering + automatic whitespace margin trimming, RTL/LTR, 2-Page/1-Page, smart tall-strip webtoon splitting, 2-page spread splitting, and up to **500% zoom**.
- **24 FPS MP4 Video Books (`MBV2`):** upload `.mp4` videos through the Mag Book v2 Cloud Backend (20 MB normal / 250 MB VIP limits) and play them smoothly inside books with off-thread prefetch (`Play/Pause`, `Restart`, `Loop`, clickable seekbar).
- **Code Books & Live PHP / HTML / CSS / JavaScript Sandbox:** syntax-highlighted code books (PHP, HTML, JS, Java, Python, CSS, SQL, JSON, C++) with 1-tap **Run Live** execution, interactive `<button onclick="...">` JavaScript, live `mc_player()` / `mc_pos()` / `mc_dimension()` bindings, strict sandbox safety caps, and a 1-tap **PHP Demo** button.
- **Full v2 & Legacy v1 Compatibility + Job Cancellation:** reads both `books_v2/` and legacy `books/`, speaks v2 (`*_v2`) and v1 companion channels, uses a 2.6s multi-volume signing cooldown, and adds `/magbook code` and `/magbook cancel`.
- **Toggleable anytime:** disable or enable Mag Book and Cloud Sync under **Launcher → Settings → Experimental Stuff** (or `/magbook disable` / `/magbook enable`).

## Also Included
- **Integrated Bidirectional ViaVersion (`1.20.2 – 26.3`)** — global `viaMode`, per-server `viaProtocol`, and LAN ViaBackwards (`viaAcceptOlderClients`).
- **Cross-Version Villager Trade Fix (`MERCHANT_OFFERS` / `NetCost`)**.
- **Toggleable Fullbright Everywhere** — Control Hub, Video Settings, `/fullbright` (`/fb`), `@fullbright`, or custom HUD button (`action:starling.fullbright`).
- **Persistent Macros System (`horizon-macros.json`)** — Control Hub Macros tab, 1-tap draggable HUD buttons, repeat intervals, and `/macro` commands.

## Report a bug

Open an [issue on OnekkYt/StarSky](https://github.com/OnekkYt/StarSky/issues/new/choose) and attach a diagnostic ZIP (**Options → Diagnostics → Export**, or long-press the app icon → **Diagnostics**).

---

Star sky✨️ is unofficial: not an official Minecraft product, and not approved by or associated with Mojang or Microsoft. Maintained by [@OnekkYt](https://github.com/OnekkYt), built on top of [Horizon](https://github.com/ludovic111/horizon) ([@ludovic111](https://github.com/ludovic111)) and upstream Android port work by [@JuanLuci](https://github.com/JuanLuci) & [@Vasysik](https://github.com/Vasysik). MIT licensed.
