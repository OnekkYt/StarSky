**Star sky✨️ v0.9.4: fixes server anti-mod/join sign popup staying stuck open (now closes immediately on `ContainerClose`, block removal, `OpenScreen`, and `OpenBook`, matching vanilla Java Edition on PC).**

## Install / Update

- Download **`StarSky-0.9.4-arm64-v8a.apk`** below and install it on modern 64-bit Android phones.
- **Other devices:** older 32-bit phones take `armeabi-v7a`; x86 tablets and emulators take `x86_64` or `x86`.
- **Fast updates without Mojang re-download:** if you already allowed access to `StarSky`, your prepared Minecraft 26.3 files in `StarSky/.resources.pack` restore automatically in ~2–4 seconds.

## What's Fixed in v0.9.4

### Instant Close for Server Join / Anti-Mod Sign Popups
- Fixed `ContainerClose` (`ClientboundContainerClosePacket`) ignoring an open sign editor unless a dialog was open — matching vanilla `LocalPlayer.clientSideCloseContainer()` → `Minecraft.setScreen(null)` → `AbstractSignEditScreen.removed()` so the sign editor closes immediately and sends `ServerboundSignUpdate` back to the server just like on PC.
- Also immediately closes the sign editor on the same packet when a server removes or replaces the sign block (`BlockUpdate` / `SectionBlocksUpdate`), or opens another screen (`OpenScreen` / `OpenBook`).

## Also Included from v0.9.3
- **Fast Single-File Persistent Minecraft Backup (`StarSky/.resources.pack`)** — keeps active resources on fast internal storage while backing up/restoring in ~2–4 seconds across updates and reinstalls.
- **New `Star sky✨️` Icon & Full Rebrand** with golden `✨` rendering and fixed glyph atlas overflow.
- **Mag Book v2.1.1 (Toggleable in Settings)** — 2400px high-DPI PDF, 500% zoom, 24 FPS `MBV2` MP4 video books, and live sandboxed PHP/HTML/CSS/JS Code Books.
- **Bidirectional ViaVersion (`1.20.2 – 26.3`), Villager Trade Fix, Toggleable Fullbright Everywhere, and Persistent Macros.**

## Report a bug

Open an [issue on OnekkYt/StarSky](https://github.com/OnekkYt/StarSky/issues/new/choose) and attach a diagnostic ZIP (**Options → Diagnostics → Export**, or long-press the app icon → **Diagnostics**).

---

Star sky✨️ is unofficial: not an official Minecraft product, and not approved by or associated with Mojang or Microsoft. Maintained by [@OnekkYt](https://github.com/OnekkYt), built on top of [Horizon](https://github.com/ludovic111/horizon) ([@ludovic111](https://github.com/ludovic111)) and upstream Android port work by [@JuanLuci](https://github.com/JuanLuci) & [@Vasysik](https://github.com/Vasysik). MIT licensed.
