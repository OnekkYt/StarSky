**Star sky✨️ v0.9.5: adds a built-in, toggleable Xaero's Minimap–style Waypoints & Minimap mod right inside the Star sky✨️ launcher and in-game — with a live corner minimap, directional waypoint pins, 3D in-world colored beacons, automatic Death Waypoints, Nether ↔ Overworld 8:1 linking, Control Hub tab, and `/wp` commands.**

## Install / Update

- Download **`StarSky-0.9.5-arm64-v8a.apk`** below and install it on modern 64-bit Android phones.
- **Other devices:** older 32-bit phones take `armeabi-v7a`; x86 tablets and emulators take `x86_64` or `x86`.
- **Fast updates without Mojang re-download:** if you already allowed access to `StarSky`, your prepared Minecraft 26.3 files in `StarSky/.resources.pack` restore automatically in ~2–4 seconds.

## What's New in v0.9.5

### Built-In Xaero's Minimap–Style Waypoints & Minimap Mod (Toggleable)
- **Live Corner Minimap + Directional Waypoint Pins:** renders a Xaero-style top-right terrain minimap with a dark frame, clamped colored initials pins for every enabled waypoint (pointing cleanly along the edge when far away), and a live `X, Y, Z` + dimension bar underneath.
- **3D In-World Waypoint Beacons:** projects vertical colored light beams, crisp colored initials badges, and live distance/name pills directly into the 3D world — showing full names when you look near a marker or walk close.
- **Automatic Death Waypoints:** drops a crimson `Latest Death` marker automatically whenever you die (auto-clears when you walk back if temporary, or delete anytime).
- **Nether ↔ Overworld 8:1 Coordinate Link:** automatically divides/multiplies Overworld and Nether waypoints by 8 across dimensions just like Xaero's Minimap.
- **In-Game Control Hub → Waypoints Tab:** tap **`+ Add Waypoint Here`**, toggle **Mod / Minimap / 3D / Auto Death / Nether 8:1 Link**, cycle any of **16 Xaero color presets**, toggle visibility (`ON`/`OFF`), teleport (`TP`), or delete waypoints without typing.
- **Launcher Settings Integration:** toggle the entire mod or individual components (**Enable Waypoints Mod**, **Show Corner Minimap**, **Show 3D In-World Beacons**, **Auto Death Waypoints**, **Nether ↔ Overworld 8:1 Link**) in **Launcher → Settings → Experimental Stuff** (persisted in `horizon.txt` & `waypoints.json` per world/server and dimension).
- **Client-Side `/wp` (`/waypoints`) Commands & Custom HUD Buttons:** `/wp`, `/wp add <name> [x y z] [color]`, `/wp list`, `/wp del <name>`, `/wp toggle <name>`, `/wp color <name> [color]`, `/wp tp <name>`, `/wp minimap`, `/wp beacons`, `/wp death`, `/wp nether`, `/wp enable`, `/wp disable`, plus custom touch actions `action:starling.waypoints`, `action:starling.add_waypoint`, and `action:starling.minimap`.

## Also Included from v0.9.4 / v0.9.3
- **Instant Close for Server Join / Anti-Mod Sign Popups** — matches vanilla PC Java Edition on `ContainerClose`, block removal, `OpenScreen`, and `OpenBook`.
- **Fast Single-File Persistent Minecraft Backup (`StarSky/.resources.pack`)** — restores prepared Minecraft 26.3 resources in ~2–4 seconds across updates and reinstalls.
- **Mag Book v2.1.1 (Toggleable in Settings)** — 2400px high-DPI PDF, 500% zoom, 24 FPS `MBV2` MP4 video books, and live sandboxed PHP/HTML/CSS/JS Code Books.
- **Bidirectional ViaVersion (`1.20.2 – 26.3`), Villager Trade Fix, Toggleable Fullbright Everywhere, and Persistent Macros.**

## Report a bug

Open an [issue on OnekkYt/StarSky](https://github.com/OnekkYt/StarSky/issues/new/choose) and attach a diagnostic ZIP (**Options → Diagnostics → Export**, or long-press the app icon → **Diagnostics**).

---

Star sky✨️ is unofficial: not an official Minecraft product, and not approved by or associated with Mojang or Microsoft. Maintained by [@OnekkYt](https://github.com/OnekkYt), built on top of [Horizon](https://github.com/ludovic111/horizon) ([@ludovic111](https://github.com/ludovic111)) and upstream Android port work by [@JuanLuci](https://github.com/JuanLuci) & [@Vasysik](https://github.com/Vasysik). MIT licensed.
