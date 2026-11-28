**StarSky✨ v0.9.0: native Rust Minecraft: Java Edition 26.3 client for Android with built-in ViaVersion (`1.20.2 – 26.3`), cross-version villager trade fix, toggleable Fullbright everywhere, and persistent Macros.**

## Highlights in StarSky✨ v0.9.0

### Integrated Bidirectional ViaVersion (`1.20.2 – 26.3`)
- Connect directly to multiplayer servers running Minecraft **1.20.2 through 26.3** (`Auto`, `Off`, or forced protocol version).
- Configure globally from the in-game Multiplayer **`Via:`** screen or the Android Launcher's **Experimental** settings (`viaMode` persisted in `horizon.txt`), or per server via `viaProtocol` in `servers.dat`.
- Optional **LAN ViaBackwards** (`viaAcceptOlderClients`) lets older clients (`1.20.5 – 26.2`) join your local LAN world.

### Villager Trade Fix (`MERCHANT_OFFERS` / `NetCost`)
- Fixed villager trade item cost reading/writing across protocol versions (`1.21.1`, `1.21.4`, and `26.3`) with cross-version protocol translation tests.

### Toggleable Fullbright Everywhere
- Works in **singleplayer, LAN, and multiplayer**.
- Toggle via **Control Hub → Recommended → Fullbright**, **Video Settings**, `/fullbright` (`/fb`), `@fullbright` / `@fb` in macros, or a custom HUD button (`action:starling.fullbright`).

### Macros System (`horizon-macros.json`)
- Persistent client macros with a non-blocking step & repeat runner (`Once`, `250ms`, `500ms`, `1s`, `2s`, `5s`).
- Manage macros in **Control Hub → Macros** (`+ New Macro`, `Edit`, `+ HUD` draggable 1-tap button, `Stop All`) with Android keyboard support.
- Client chat commands: `/macro list | run <name> | add <name> <cmds> | del <name> | hud <name> | stop`.
- Step directives: chat & `/commands`, `@fullbright`/`@fb`, `@slot:1..9`, `@wait:<ms>`, `@attack`, `@use`, `@jump`, `@sneak`, `@sprint`, `@swap`, `@drop`, `@inv`, `@f1`, `@f3`, `@f5`, `@pick`, and `@key:<token>`.

### Dedicated StarSky✨ Identity
- **App label:** `StarSky✨`
- **Application ID:** `io.github.onekk.starsky`
- **Shared folder:** `StarSky` (`StarSkyDev` / `StarSkyPreview` for variants) — installs cleanly beside Starling / Horizon Android.
- **APK filename:** `StarSky-0.9.0-arm64-v8a.apk`

## Built on Starling 0.9.0 & Horizon
Includes the full Starling 0.9.0 & Horizon 26.3 base:
- Android launcher with profiles, Horizon & Modrinth catalog, and skin/cape wardrobe.
- On-device Minecraft 26.3 resource preparation (no PC required).
- Customizable touch controls, Bedrock inventory option, custom GPU drivers (64-bit ARM), Iris/OptiFine shader packs + bundled Starling Visuals, Horizon mod API (`.hmod` and native mods), and Diagnostics export.

## Build APK from this release

```sh
python3 tools/build_android_exporters.py
python3 packaging/android/build_apk.py --profile quick
# Output: target/android/StarSky-0.9.0-arm64-v8a.apk
```

## Report a bug

Open an [issue on OnekkYt/StarSky](https://github.com/OnekkYt/StarSky/issues/new/choose) and attach a diagnostic ZIP (**Options → Diagnostics → Export**, or long-press the app icon → **Diagnostics**).

---

StarSky✨ is unofficial: not an official Minecraft product, and not approved by or associated with Mojang or Microsoft. Built by [@OnekkYt](https://github.com/OnekkYt) on top of [Starling](https://github.com/starling-client/starling) ([@JuanLuci](https://github.com/JuanLuci) & [@Vasysik](https://github.com/Vasysik)) and [Horizon](https://github.com/ludovic111/horizon) ([@ludovic111](https://github.com/ludovic111)). MIT licensed.
