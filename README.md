<p align="center">
  <img src="packaging/icons/hicolor/128x128/apps/horizon.png" width="96" height="96" alt="Star sky✨️">
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Minecraft-Java%2026.3%20(Via%201.20.2--26.3)-5D9C3F" alt="Minecraft Java 26.3 (Via 1.20.2-26.3)">
  <img src="https://img.shields.io/badge/Rust-stable-B7410E?logo=rust&logoColor=white" alt="Rust">
  <img src="https://img.shields.io/badge/platform-Android-2A2470?logo=android&logoColor=white" alt="Android">
  <a href="https://github.com/OnekkYt/StarSky/releases"><img src="https://img.shields.io/github/v/release/OnekkYt/StarSky?color=6E56CF&label=release" alt="Latest Release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-3B2F7E" alt="MIT license"></a>
</p>

<p align="center">
  <a href="#whats-unique-in-star-sky"><b>Star sky✨️ Features</b></a> ·
  <a href="#download--install"><b>Download</b></a> ·
  <a href="#macros--client-commands"><b>Macros &amp; Commands</b></a> ·
  <a href="#platform-features"><b>Platform Features</b></a> ·
  <a href="#mods"><b>Mods</b></a> ·
  <a href="#build-from-source"><b>Build from Source</b></a> ·
  <a href="#credits--licence"><b>Credits</b></a>
</p>

# Star sky✨️

**Star sky✨️** is a customized native Rust port of **Minecraft: Java Edition 26.3** (protocol `777`) for Android, maintained by [@OnekkYt](https://github.com/OnekkYt).

Built on top of [Horizon](https://github.com/ludovic111/horizon), **Star sky✨️** runs natively without a JVM or OpenGL translation layer and adds **built-in bidirectional ViaVersion (`1.20.2 – 26.3`)**, a **cross-version villager trade fix**, **toggleable Fullbright everywhere**, **Mag Book v2 (high-DPI PDF/manga, 24 FPS MP4 video, and live PHP/HTML/JS sandboxed code books)**, and a **persistent Macros system with 1-tap HUD buttons** — packaged under its own Android ID (`io.github.onekk.starsky`) so it installs cleanly alongside other clients.

> Not an official Minecraft product. Not approved by or associated with Mojang or Microsoft. Star sky✨️ contains no Minecraft code, assets or data: you need your own legally obtained copy of Minecraft: Java Edition 26.3.

---

## What's unique in Star sky✨️

### 1. Integrated Bidirectional ViaVersion (`1.20.2 – 26.3`)
Connect directly to multiplayer servers running **Minecraft 1.20.2 through 26.3** without external proxies:
- **Global & per-server modes:** switch between `Auto`, `Off`, or a forced protocol version (`1.20.2`, `1.20.3/4`, `1.20.5/6`, `1.21/1.21.1`, `1.21.2/3`, `1.21.4`, `1.21.5`, `1.21.6`, `1.21.7/8`, `1.21.9/10`, `1.21.11`, `26.1.x`, `26.2`, `26.3`).
- **In-game & launcher UI:** configure global ViaVersion from the Multiplayer **`Via:`** screen or the Android Launcher's **Experimental** settings, and override per server via `servers.dat` (`viaProtocol`).
- **LAN ViaBackwards:** optionally accept older clients (`1.20.5 – 26.2`) when hosting a local LAN world (`viaAcceptOlderClients` in `horizon.txt`).
- **Persistent settings:** stored cleanly in `horizon.txt` (`viaMode`, `viaAcceptOlderClients`) with optional `HORIZON_OLDER_SERVERS` environment override.

### 2. Cross-Version Villager Trade Fix
- Fixes `MERCHANT_OFFERS` / `NetCost` serialization and decoding across protocol versions (including `1.21.1`, `1.21.4`, and `26.3`), so villager trading works reliably on ViaVersion servers.

### 3. Toggleable Fullbright Everywhere
- Available in **singleplayer, LAN, and multiplayer** without restrictions.
- Toggle from **Control Hub → Recommended → Fullbright**, **Video Settings**, chat commands `/fullbright` or `/fb`, the `@fullbright` / `@fb` macro directive, or a custom HUD button (`action:starling.fullbright`).

### 4. Persistent Macros System (`horizon-macros.json`)
- **Non-blocking step & repeat runner:** run one-shot scripts or toggleable repeating intervals (`Once`, `250ms`, `500ms`, `1s`, `2s`, `5s`).
- **Control Hub → Macros tab:** create and manage macros right on your phone with **`+ New Macro`**, **`Edit`**, **`+ HUD`** (pins a draggable 1-tap touch button), **`Stop All`**, and native Android keyboard input.
- **Client chat commands:** control macros directly from chat without sending anything to the server.

### 5. Dedicated App Identity & Persistent Storage
- **App label:** `Star sky✨️`
- **Application ID:** `io.github.onekk.starsky` (`io.github.onekk.starsky.dev` / `.preview` for variants)
- **Shared storage folder:** `StarSky` (`StarSkyDev` / `StarSkyPreview` for variants) — installs side-by-side without conflicts.
- **Persistent Mojang game files:** once file access is allowed, prepared Minecraft 26.3 resources are backed up into a single fast sequential archive (`StarSky/.resources.pack`, shared across Release, Preview, and Dev builds), so updating or reinstalling **Star sky✨️** restores in ~2–4 seconds without re-downloading Minecraft from Mojang.
- **APK output:** `StarSky-0.9.5-arm64-v8a.apk`

### 6. Built-In Mag Book v2 (Manga, High-DPI PDF, MP4 Video & Live PHP/HTML/JS Code Books, Toggleable)
Native Rust rewrite of [OnekkYt/mag-book](https://github.com/OnekkYt/mag-book) (**v2.1.1**) integrated directly into the **Star sky✨️ Launcher** and in-game:
- **Crisp High-DPI PDFs & Manga (500% Zoom):** import `.pdf` (2400px high-DPI rendering via Android's `PdfRenderer` + automatic whitespace margin trimming), `.cbz`, `.zip`, or images, batch-convert with RTL/LTR, 2-Page/1-Page, smart tall-strip webtoon splitting, 2-page spread splitting, and up to **500% zoom**.
- **24 FPS MP4 Video Books:** upload `.mp4` videos through the Mag Book v2 Cloud Backend (20 MB normal / 250 MB VIP limits) and watch them smoothly inside books using the off-thread prefetch `MBV2` player (`Play/Pause`, `Restart`, `Loop`, clickable seekbar).
- **Code Books & Live PHP / HTML / CSS / JavaScript Sandbox:** open syntax-highlighted code books (PHP, HTML, JS, Java, Python, CSS, SQL, JSON, C++), tap **Run Live** to execute PHP, HTML/CSS, and interactive `<button onclick="...">` JavaScript directly inside books with live `mc_player()`, `mc_pos()`, and `mc_dimension()` bindings — strictly sandboxed with zero OS/file/network access and infinite-loop protection. Includes a 1-tap **PHP Demo** generator.
- **Full v2 & Legacy v1 Compatibility + Zero-Plugin Multiplayer:** reads both `books_v2/` and legacy `books/`, handles `[Mag Book v2]`, `[Mag Book]`, and `[MangaBook]` Written Books (Shift + Right-click or **Vanilla** for Braille/plain code), uses a 2.6s multi-volume signing cooldown, supports cancelling active jobs, and speaks both v2 (`*_v2`) and v1 Fabric/Paper companion channels.
- **Can be disabled anytime:** toggle **Enable Mag Book** or **Mag Book Cloud Sync** under **Launcher → Settings → Experimental Stuff** (or `/magbook disable` / `/magbook enable` in-game).

### 7. Built-In Xaero's Minimap–Style Waypoints & Minimap (`waypoints.json`, Toggleable)
- **Live Corner Minimap:** top-right terrain minimap with directional clamped waypoint pins and a live coordinate + dimension bar underneath.
- **3D In-World Waypoint Beacons:** vertical colored light beams, crisp initials badges, and live distance/name pills projected directly into the 3D world.
- **Auto Death Waypoints & Nether ↔ Overworld 8:1 Link:** automatically drops a crimson `Latest Death` marker on death and scales Overworld/Nether waypoints 8:1 across dimensions.
- **Per-World / Per-Server Storage & 16 Color Presets:** saved cleanly in `waypoints.json` and managed from **Control Hub → Waypoints**, custom HUD buttons (`action:starling.waypoints`, `action:starling.add_waypoint`, `action:starling.minimap`), or `/wp` chat commands.
- **Toggleable in Launcher & In-Game:** enable or disable the mod, corner minimap, 3D beacons, auto death markers, or Nether 8:1 link from **Launcher → Settings → Experimental Stuff** or **Control Hub → Waypoints**.

---

## Macros & client commands

All client commands below are handled locally by Star sky✨️ before anything is sent to a server.

| Command | Description |
| --- | --- |
| `/fullbright` or `/fb` | Toggle Fullbright on/off |
| `/wp` (`/waypoints`) | Open the in-game Waypoints & Minimap manager |
| `/wp add <name> [x y z] [color]` | Add a waypoint here (or at `x y z`) with an optional color |
| `/wp list` / `/wp del <name>` | List or delete waypoints for the current world/server |
| `/wp toggle <name>` / `/wp color <name> [color]` | Toggle visibility or change a waypoint's color |
| `/wp tp <name>` | Teleport to a saved waypoint (`/tp @s x y z`) |
| `/wp minimap` / `beacons` / `death` / `nether` | Toggle corner minimap, 3D beacons, auto death markers, or 8:1 link |
| `/wp enable` / `disable` | Enable or disable the entire Waypoints & Minimap mod |
| `/magbook` (`/mb`) | Open the in-game Mag Book v2 Library |
| `/magbook read <name>` | Open a manga/PDF, MP4 video, or Code Book |
| `/magbook give <name>` | Write a library book to hotbar Book & Quill(s) (or add Written Book in singleplayer) |
| `/magbook create <path>` | Convert a `.pdf`, `.mp4`, `.cbz`, `.zip`, code file, folder, or image and bind it |
| `/magbook code [lang title \| code]` | Create a live Code Book (or launch the interactive PHP/HTML/JS demo with no args) |
| `/magbook cancel` | Cancel any active conversion, MP4 upload, or multi-volume signing job |
| `/magbook import` | Batch-convert everything in `mangabook/import/` |
| `/magbook backend [url\|on\|off]` | View or configure the Mag Book Cloud Backend URL |
| `/magbook enable` / `disable` | Enable or disable Mag Book integration |
| `/macro list` | List all saved macros and their repeat intervals |
| `/macro run <name>` | Trigger a macro (or toggle a repeating macro) |
| `/macro add <name> <commands>` | Save a new macro (separate multiple steps with `;`) |
| `/macro del <name>` | Delete a saved macro |
| `/macro hud <name>` | Pin or unpin a macro as a 1-tap Android HUD button |
| `/macro stop` | Stop all running repeating macros |

### Supported macro steps
Separate steps with `;` or newlines:
- **Chat or server commands:** e.g. `/spawn`, `/home`, `gg`
- **`@fullbright` / `@fb`:** toggle Fullbright
- **`@slot:1` .. `@slot:9`:** select a hotbar slot
- **`@wait:<ms>`:** non-blocking delay (`10`–`60000` ms)
- **Built-in actions:** `@attack` (`@lmb`), `@use` (`@rmb`), `@jump`, `@sneak` (`@crouch`), `@sprint`, `@swap` (`@offhand`), `@drop`, `@inv` (`@inventory`), `@f1` (`@hud`), `@f3` (`@debug`), `@f5` (`@perspective`), `@pick`
- **Custom input tokens:** `@key:<token>` to trigger any `android_controls` key, mouse, or `action:` binding (such as `@key:action:starling.fullbright`)

---

## Download & install

Download the latest release from **[OnekkYt/StarSky Releases](https://github.com/OnekkYt/StarSky/releases)**.

1. Download **`StarSky-0.9.5-arm64-v8a.apk`** (for most modern 64-bit Android phones; see [Android architectures](docs/android-armv7.md) for `armeabi-v7a`, `x86_64`, and `x86` notes).
2. Open the APK on your phone and allow installing apps from your browser or file manager.
3. Launch **Star sky✨️** and sign in with a Microsoft account that owns Minecraft: Java Edition (or play offline; Ely.by and offline profiles are also supported — see [Android accounts](docs/android-accounts.md)).
4. On first start, Star sky✨️ downloads the official 26.3 files from Mojang and prepares them directly on your phone (no PC required).

**Requirements:** Android 8.0+ (API 26), a compatible Vulkan/OpenGL ES GPU driver, and ~2 GB of free storage.

---

## Platform features

- **Integrated Android launcher:** profiles with isolated worlds, mods, and settings; built-in Horizon & Modrinth catalog; wardrobe for skins and capes; Experimental settings for ViaVersion and rendering.
- **Full Java Edition 26.3 gameplay:** vanilla world generation, mobs, villagers, raids, redstone, commands, recipe book, and vanilla-compatible saves (upgrades worlds from 1.8 through 26.2).
- **Touch & custom controls:** floating/fixed stick or D-pad, tap-to-interact or crosshair aim, F3 chords, gyroscope aiming, Bedrock inventory layout (toggleable), and full custom button editor (MCPE / GoyControl, presets, colors, multi-bindings) — see [Android controls](docs/android-controls.md).
- **Servers & plugins:** online/offline servers and Velocity proxies, server resource packs, custom armor (ItemsAdder, Nexo), animated entity models (ModelEngine, BetterModel), dialogs, and anticheat-friendly movement modes (Free Direction, D-pad, Analog).
- **Shaders & custom GPU drivers:** Iris and OptiFine shader packs (`StarSky/shaderpacks`) including Complementary, MakeUp, BSL, Photon, and Bliss with an Auto mobile profile, bundled visuals pack ([packaging/shaderpacks/starling-visuals](packaging/shaderpacks/starling-visuals)), plus experimental custom GPU drivers (`libadrenotools` on 64-bit ARM).
- **Physical controllers & keyboard:** Android gamepads and native phone keyboard support with paste & command completion.
- **Diagnostics:** local crash reports, exit history, graphics API recovery, and diagnostic ZIP export under **Options → Diagnostics** or by long-pressing the app icon — see [Android diagnostics](docs/android-diagnostics.md).

---

## Mods

Star sky✨️ supports Horizon's mod API via the launcher catalog, in-game catalog, or by opening `.hmod` files directly:
- **Content mods (`.hmod`):** data-only mods that load immediately without compilation. See [docs/mods.md](docs/mods.md).
- **Native mods (64-bit ARM):** install from the catalog, then tap **Options → Mods → Compile** to fetch a library built for your build.

---

## Build from source

**Requirements:**
- Rust `1.90+` with `rust-src` and the `aarch64-linux-android` target
- [cargo-ndk](https://github.com/bbqsrc/cargo-ndk)
- Android SDK (`build-tools;35.0.0`, `platforms;android-36`, `ndk;28.2.13676358`)
- JDK `25`
- Python `3.10+`

```sh
git clone https://github.com/OnekkYt/StarSky.git
cd StarSky

# Compile the Android exporter bundle
python3 tools/build_android_exporters.py

# Build the Android APK (use --profile fast for release-optimized builds)
python3 packaging/android/build_apk.py --profile quick
```

The built APK lands at:
```text
target/android/StarSky-0.9.4-arm64-v8a.apk
```

Useful build flags:
- `--abi armeabi-v7a | x86 | x86_64` — build for other ABIs
- `--dev` / `--preview` — build `Star sky✨️ Dev` or `Star sky✨️ Preview` side-by-side
- `--install` — install directly via `adb`
- `--zip` — also package a `.apk.zip` archive

### Optional: prepare game resources on a computer
The APK contains no Mojang files; normally Star sky✨️ prepares them on the phone. To prepare resources on a desktop from your own copy of Minecraft: Java Edition 26.3 instead (verified against `research-lock.json`):

```sh
cargo run --release -p horizon-prepare -- --prepare --server-jar ~/Downloads/server.jar
```

Zip `.local/horizon-client/26.3`, rename the archive to `.starling`, and open it with Star sky✨️. Never commit or redistribute prepared resources.

---

## Contributing

Issues and pull requests for Star sky✨️ features are welcome on [OnekkYt/StarSky](https://github.com/OnekkYt/StarSky/issues). See [CONTRIBUTING.md](CONTRIBUTING.md) for development guidelines. Upstream engine/game changes belong in [Horizon](https://github.com/ludovic111/horizon).

---

## Credits & Licence

- **Star sky✨️:** [@OnekkYt](https://github.com/OnekkYt)
- **Upstream Android port:** [@JuanLuci](https://github.com/JuanLuci) and [@Vasysik](https://github.com/Vasysik)
- **Horizon:** [Ludovic Marie](https://lu4ovic.com) ([@ludovic111](https://github.com/ludovic111))

Licensed under the [MIT License](LICENSE) for original project work. Third-party dependencies keep their own licenses; see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md). Minecraft is a trademark of Mojang Synergies AB; Minecraft code and assets belong to Mojang and Microsoft and are subject to the [Minecraft EULA](https://www.minecraft.net/en-us/eula).
