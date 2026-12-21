<div align="center">

**English** · [Русский](README.ru.md) · [Project Website](https://shadxwbxrn244.github.io/shadowcord/)

<img src="docs/media/cover.jpg" alt="Shadowcord — Native Rust & GPUI Discord Client" width="100%">

# Shadowcord

**A native Discord desktop client for Windows built with Rust and GPUI — no Electron, no Chromium.**<br>
Instant startup, minimal RAM and CPU footprint, built-in SOCKS5 TCP + UDP & HTTP proxy, 328 native Rust plugins, Theme Store, and Questify in a single lightweight executable.

<a href="https://github.com/SHADXWBXRN244/shadowcord/releases/latest"><img src="https://img.shields.io/badge/Download%20for%20Windows-5865F2?style=for-the-badge&logo=windows&logoColor=white" alt="Download Shadowcord for Windows"></a>
<a href="https://t.me/clear_hub"><img src="https://img.shields.io/badge/Telegram-%40clear__hub-26A5E4?style=for-the-badge&logo=telegram&logoColor=white" alt="Telegram @clear_hub"></a>

![Release](https://img.shields.io/github/v/release/SHADXWBXRN244/shadowcord?style=flat-square&label=release&color=5865F2)
![Downloads](https://img.shields.io/github/downloads/SHADXWBXRN244/shadowcord/total?style=flat-square&label=downloads&color=2b2b2b)
![Platform](https://img.shields.io/badge/platform-Windows%2010%20%2F%2011-2b2b2b?style=flat-square)
![Built with](https://img.shields.io/badge/Rust%20%2B%20GPUI-2b2b2b?style=flat-square&logo=rust&logoColor=white)
![License](https://img.shields.io/badge/license-GPL--3.0--or--later-2b2b2b?style=flat-square)

**[Comparison](#comparison-with-discord-electron-and-discord-phoenix) · [Memory Optimization](#memory--background-optimization) · [Features](#key-features) · [Installation](#installation) · [Proxy Setup](#proxy-configuration) · [Build](#building-from-source) · [Telegram](https://t.me/clear_hub)**

</div>

> [!IMPORTANT]
> Release announcements, Nightly updates, and community feedback are posted in Telegram: [**https://t.me/clear_hub**](https://t.me/clear_hub).

> [!WARNING]
> Shadowcord is an unofficial third-party client and is not affiliated with Discord Inc. Using third-party clients may violate Discord's Terms of Service; use at your own discretion.

---

## Comparison with Discord (Electron) and Discord Phoenix

The official **Discord (Electron)** client runs a full Chromium + Node.js browser with multiple background processes. Official **Discord Phoenix** (rewritten in Rust + GPUI) reduced memory usage significantly, but remains closed-source without native plugins, built-in proxy routing, or custom themes without Nitro. **Shadowcord** builds on an open-source **Rust + GPUI** foundation, adding tiered background memory release and full out-of-the-box customization:

| Metric | Official Discord (Electron) | Discord Phoenix (Rust + GPUI) | Shadowcord (Rust + GPUI) |
| :--- | :--- | :--- | :--- |
| **Engine & Processes** | Chromium + Node.js (5–8+ processes) | Native Rust + GPUI | **Single native process** (Rust + GPUI + D3D11) |
| **RAM (Background / Idle)** | ~450 – 600 MB | ~60 – 100 MB (~83 MB measured) | **~62 – 84 MB** *(61.5 MB plain / 84.4 MB with theme, 0.0% CPU)* |
| **RAM (Voice Call)** | ~800 – 1,200+ MB | ~200 – 290 MB | **~68 – 108 MB** *(67.6 MB plain / 107.6 MB with theme, ~0.3–0.5% CPU)* |
| **RAM (Voice + 1080p60 Stream)** | ~1,200 – 2,000+ MB | ~250 – 350 MB | **~180 MB** *(~1.1% CPU, hardware NV12, 90 MB VRAM)* |
| **Cold Startup** | ~5+ seconds | < 1 second (~0.33 s) | **~0.26 seconds** *(260–273 ms)* |
| **Installer Size** | ~110+ MB | — | **~41 MB** *(optional DeepFilterNet DLL ~22 MB on demand)* |
| **Built-in Proxy** | None (system / external TUN only) | None | **SOCKS5h / HTTP** (TCP + **UDP** voice & Go Live) + **WebView2** |
| **Plugins** | None (requires external Vencord/BD injection) | None (closed client) | **328 built-in Rust plugins** (bilingual EN + RU) |
| **Themes & Wallpapers** | Built-in / Nitro only | Built-in / Nitro only | **Theme Store**, `.theme.css`, **QuickCSS**, custom backdrops, **Acrylic/Mica** |
| **Questify** | None | None | **Built-in** (auto-completion + notification audio) |
| **Status & License** | Proprietary | Early access / Nitro rollout | **Free, Open Source (GPL-3.0-or-later)** |

> [!NOTE]
> Shadowcord numbers were measured with **Argus** on Windows 11 x64 (`Private Working Set` / Task Manager equivalent) on `0.6.0-nightly.202612211232` (single `wreq` HTTP stack, zero-dep syntax highlighter, optional `shadowcord-dfn.dll`). Values vary with server count, media density, and custom themes (`ClearVision V7` adds ~23 MB RAM / ~16 MB VRAM).

---

## Memory & Background Optimization

Instead of tearing down the whole active UI, Shadowcord uses **Tiered Memory Release**:

- **Instant restore for the active UI**:
  - The currently open channel, visible avatars, nameplates, and main window textures remain ready to paint, waking the GPUI VSync loop immediately when restored from minimized/hidden state.
  - Short Alt-Tab switches (< 5 seconds) do not trigger throttling or cache eviction.
- **Aggressive release of heavy offscreen resources**:
  - When minimized or idle in the background, offscreen decoded images, GIF loops, Go Live previews, inactive video decoders, store thumbnails, sound caches, and closed channel member lists are released.
  - **Windows Efficiency Mode (`EcoQoS`)** engages for background windows, periodic `heap_trim` (`HeapOptimizeResources`) returns free pages to the OS, and animations pause when occluded.
- **Hardware-accelerated video & screen share**:
  - H.264 hardware encode/decode via **D3D11 NV12** and direct AV1 output without redundant CPU frame copies.

---

## Key Features

- **Full Discord UI on native GPUI**:
  - Servers, folders, forums, DMs, user profiles, profile effects & avatar decorations, Quick Switcher (`Ctrl+K`), emoji/sticker/GIF pickers, Light/Dark/Midnight palettes, and **Spotify Listen Along**.
  - **Voice, Video, and Go Live** with **DAVE** E2EE call encryption, noise suppression, and echo cancellation.
- **Built-in Native Proxy Stack (TCP + UDP)**:
  - **TCP** (API, auth, Gateway WebSocket, CDN, updater) over `socks5h://` or `http://` with optional authentication.
  - **UDP** (voice calls and Go Live streaming) over built-in **SOCKS5 `UDP ASSOCIATE`** (`RFC 1928` / `RFC 1929`).
  - **WebView2** (captcha, embedded players, Activities) automatically routes through the active proxy (`--proxy-server`).
  - Automatic voice/stream reconnect on proxy restart, optional **direct-connection fallback (`Fallback to direct`)**, **live switching without restart**, and a built-in **TCP + UDP self-test**.
- **328 Native Rust Plugins**:
  - Vencord and Equicord plugins compiled directly into the native binary (disabled by default).
  - Full **English & Russian localization** across settings, plugin descriptions, tags, and search.
- **Theme Store, `.theme.css`, QuickCSS & Windows Materials**:
  - Built-in **Theme Store** (BetterDiscord v3 + GitHub) with search, live CSS preview, pagination (`Load more`), and one-click install.
  - Local/remote `.theme.css` engine (`@import`, `var()`, `calc()`, `color-mix()`, ClearVision V7) mapped to native `dc_tokens`.
  - Custom wallpaper editor (crop, zoom, darken %), **QuickCSS**, and opt-in Windows **Acrylic / Mica** backdrop materials for transparent themes.
- **Built-in Questify & Streamer Mode**:
  - Built-in Discord Quest auto-completion with configurable notifications, volume slider, and audio test.
  - Streamer Mode notice includes a one-click **"Do not enable with OBS"** option.
- **Bilingual Settings Search (EN + RU)**:
  - Search settings in either English or Russian regardless of keyboard layout or UI language.

---

## Installation

Download the latest build from [**Releases**](https://github.com/SHADXWBXRN244/shadowcord/releases/latest) or follow updates in [**Telegram @clear_hub**](https://t.me/clear_hub):

1. **Installer (`shadowcord-setup.exe`)** — standard Windows installation with Ed25519-signed automatic updates. *(A transition `gravecord-setup.exe` is also attached for seamless upgrades from legacy `0.6.0.5` installs.)*
2. **Portable (`shadowcord-portable.zip`)** — extract anywhere and launch `shadowcord.exe` alongside the `app` folder.

> [!NOTE]
> Automatic updates are delivered **only to direct installations** (`shadowcord-setup.exe`). Portable builds (`shadowcord-portable.zip`) do not auto-update.

---

## Proxy Configuration

Compatible with any local or remote **SOCKS5** / **HTTP** proxy on `127.0.0.1:<port>`:

1. Open **Proxy** on the login screen or go to **Settings → Proxy**.
2. Toggle **Enable Proxy**, choose **SOCKS5** (recommended — supports UDP voice & Go Live) or **HTTP** (TCP only).
3. Enter host and port (for example `127.0.0.1` and `20808`), and credentials if required.
4. Click **Test Connection** to verify **TCP** and **UDP ASSOCIATE**.
5. Click **Save & Apply** — changes apply immediately without restarting.

> [!TIP]
> For voice channels and Go Live over SOCKS5, make sure **UDP forwarding** is enabled in your proxy client.

---

## Building from Source

Requirements: Windows 10/11 x64, Rust, Visual Studio Build Tools (MSVC + Windows SDK), LLVM (`LIBCLANG_PATH`), NASM, and Git.

```powershell
git clone https://github.com/SHADXWBXRN244/shadowcord.git
cd shadowcord

git clone https://github.com/zed-industries/zed vendor/zed
git -C vendor/zed checkout b5cd310b3b54dfc659fcc06453e6358843dfe216
git -C vendor/zed apply ..\..\patches\gpui.patch

cargo xtask package
```

Packaged artifacts (`shadowcord-setup.exe`, `shadowcord.exe`, and `app/`) are written to `../shadowcord-dist`.

---

## License & Attribution

- Built on an open-source Rust + GPUI foundation (forked from [Gravecord](https://github.com/LoreanXavier/gravecord)) and licensed under **GPL-3.0-or-later** (see [LICENSE](LICENSE)).
- News & release updates: [**https://t.me/clear_hub**](https://t.me/clear_hub)
