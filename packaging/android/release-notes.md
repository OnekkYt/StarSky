**StarSky✨ v0.9.1: built-in Mag Book (native Rust rewrite of OnekkYt/mag-book) integrated into the launcher & in-game, plus ViaVersion (`1.20.2 – 26.3`), villager trade fix, Fullbright toggle, and Macros.**

## Install / Update

- **Already have StarSky✨ v0.9.0:** download **`StarSky-0.9.1-arm64-v8a.apk`** below and open it — it installs right over `v0.9.0` without losing your worlds or settings.
- **Other devices:** older 32-bit phones take `armeabi-v7a`; x86 tablets and emulators take `x86_64` or `x86`.

## What's New in v0.9.1

### Built-In Mag Book (Manga & PDF Reader, Toggleable)
Native Rust rewrite of [OnekkYt/mag-book](https://github.com/OnekkYt/mag-book) built directly into **StarSky✨**:
- **Launcher Mag Book tab:**
  - Pick `.cbz`, `.zip`, `.pdf` (rendered natively via Android's `PdfRenderer`), or image files directly from your phone into `mangabook/import/` and convert them in the background.
  - Conversion options: **RTL / LTR**, **2-Page / 1-Page**, smart **Webtoon tall-strip gutter splitting**, **2-page spread splitting**, and **margin trimming**.
  - Library with cover thumbnails, **Cloud Sync**, **Delete**, and a built-in **HD Reader** (1-Page / 2-Page spread, RTL/LTR, Dark & Parchment Book themes, Zoom, tap-to-turn, and Android Back support).
- **In-game HD Reader & Multiplayer:**
  - Right-clicking any `[Mag Book]` / `[MangaBook]` Written Book opens the full-resolution HD Reader automatically (hold **Shift + Right-click** or tap **Vanilla** for the Unicode Braille view).
  - Zero-plugin multiplayer writing to hotbar Book & Quills (17×13 Floyd-Steinberg dithered Braille, Paper/Spigot rate-limit safe) with automatic Cloud Backend HD page syncing.
  - Speaks the `mangabook:*` Fabric & Paper companion plugin protocol (`server_hello`, `open_book`, chunked page transfer).
  - Client chat commands: `/magbook` (`/mb`) `library | read <name> | give <name> | create <path> | import | backend [url|on|off] | enable | disable`.
- **Toggleable in Settings:** turn **Enable Mag Book** or **Mag Book Cloud Sync** off anytime under **Launcher → Settings → Experimental Stuff** (hides the launcher tab and disables all in-game Mag Book hooks).

## Also Included from StarSky✨ v0.9.0
- **Integrated Bidirectional ViaVersion (`1.20.2 – 26.3`)** — global `viaMode`, per-server `viaProtocol`, and LAN ViaBackwards (`viaAcceptOlderClients`).
- **Cross-Version Villager Trade Fix (`MERCHANT_OFFERS` / `NetCost`)**.
- **Toggleable Fullbright Everywhere** — Control Hub, Video Settings, `/fullbright` (`/fb`), `@fullbright`, or custom HUD button (`action:starling.fullbright`).
- **Persistent Macros System (`horizon-macros.json`)** — Control Hub Macros tab, 1-tap draggable HUD buttons, repeat intervals, and `/macro` commands.
- **Starling 0.9.0 & Horizon 26.3 Base** — Android launcher with profiles & Modrinth/Horizon catalog, on-device 26.3 setup, custom touch controls, Iris/OptiFine shader packs + bundled `StarlingVisuals.zip`, custom GPU drivers, and Diagnostics export.

## Report a bug

Open an [issue on OnekkYt/StarSky](https://github.com/OnekkYt/StarSky/issues/new/choose) and attach a diagnostic ZIP (**Options → Diagnostics → Export**, or long-press the app icon → **Diagnostics**).

---

StarSky✨ is unofficial: not an official Minecraft product, and not approved by or associated with Mojang or Microsoft. Built by [@OnekkYt](https://github.com/OnekkYt) on top of [Starling](https://github.com/starling-client/starling) ([@JuanLuci](https://github.com/JuanLuci) & [@Vasysik](https://github.com/Vasysik)) and [Horizon](https://github.com/ludovic111/horizon) ([@ludovic111](https://github.com/ludovic111)). MIT licensed.
