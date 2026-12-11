<div align="center">
  <img src="assets/icons/aside-icon.svg" width="96" height="96" alt="Aside" />
  <h1>Aside</h1>
  <p>Use an Android tablet as a low-latency virtual secondary display for Windows</p>
  <p>
    <a href="README.md">中文</a> · <strong>English</strong>
  </p>
  <p>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-2ea062.svg" alt="License: GPL-3.0-or-later" /></a>
    <img src="https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078d4.svg" alt="Windows 10/11 x64" />
    <img src="https://img.shields.io/badge/Android-8.0%2B%20arm64-3ddc84.svg" alt="Android 8.0+ arm64" />
  </p>
</div>

---

## Overview

Aside adds a virtual secondary display on Windows, streams it to an Android tablet over Wi-Fi or USB using hardware video encoding, and sends touch, stylus, trackpad, and keyboard input back to the PC. When no tablet is connected, the host stays idle in the system tray, keeps the pointer off the invisible display, and lets you recall windows back to the primary monitor.

## Features

- **Low-latency hardware streaming**: Windows Graphics Capture (WGC) with GPU hardware encoding (NVENC / AMF / QuickSync), H.264 / HEVC / AV1, idle frame skipping, and 10-bit colour.
- **Seamless Wi-Fi & USB switching**: Automatic LAN discovery over mDNS plus wired transport over Android USB tethering; live link probing, adaptive bitrate / frame rate / resolution, and a Design Mode preset prioritizing sharpness and 10-bit colour.
- **Full tablet input**:
  - Direct touch (including an optional **Detached touch** mode that restores the PC mouse cursor on the next physical mouse movement), pointer touchpad mode, and virtual mouse
  - Stylus hover, pressure, tilt, and side-button mapping; supports **Windows Ink** and an optional **Wintab 1.4** provider (`wintab32.dll`) for legacy Photoshop, SAI, and other Wintab-only drawing apps
  - Soft keyboard, shortcut bar, live IME composition sync, and accessibility-based physical keyboard passthrough
- **Colour & HDR10**: End-to-end HDR10 streaming and custom EDID luminance/gamut configuration; see [Colour Calibration Guide](docs/color-calibration.md).
- **Local TLS pairing**: Pinned self-signed certificates with QR code and 6-digit one-time PAKE pairing codes, plus per-device trust and view-only / block-input controls.
- **Native Windows integration**: Single `Aside.exe` entry point, high-DPI light/dark tray icon, start-with-Windows and start-minimized options, native Windows notifications, and GitHub Releases update notifications.

## Requirements

| Platform | Requirements |
|---|---|
| **Windows PC** | Windows 10 / 11 (64-bit) with a hardware video encoder (NVIDIA / AMD / Intel); Windows 11 24H2+ is required for >60 Hz WGC capture. Requires [VirtualDisplayDriver (MttVDD)](https://github.com/VirtualDrivers/Virtual-Display-Driver) (the installer can download and install it after you opt in) |
| **Android Tablet** | Android 8.0 (API 26)+, ARM64 (`arm64-v8a`) device with hardware HEVC / H.264 decoding |

## Quick Start

1. Download the Windows installer (or portable zip) and Android APK from [Releases](https://github.com/KamiyaShiroba/Aside/releases).
2. Run the installer on your PC (tick the option to download and install MttVDD if not already installed, or run `install-vdd.ps1` from the portable zip), then launch `Aside.exe`.
3. Install and open Aside on the tablet on the same LAN (or connected over USB with USB tethering enabled).
4. Click **Add a device** in Aside Settings on the PC, scan the QR code or enter the 6-digit code on the tablet, and tap the PC card to connect.

> **Stylus mode note**: When using the default **Windows Ink** mode, some drawing apps that support both APIs need to be switched away from Wintab to receive pressure (for example, in Clip Studio Paint, open **Preferences → Tablet** and select **Tablet PC**). For apps that only support Wintab (such as older Photoshop or SAI), enable **Wintab** in Aside Settings → Input.

## Building from Source

### Prerequisites

- **Windows host**: Rust toolchain (MSVC), Node.js 20+, Visual Studio Build Tools (Windows SDK + C++ toolchain)
- **Android client**: JDK 17+, Android SDK (compileSdk 37) and NDK, `rustup target add aarch64-linux-android`, `cargo install cargo-ndk`

### Build the Windows host

```powershell
# 1. Build the Settings UI
npm --prefix host/apps/aside-settings/ui ci
npm --prefix host/apps/aside-settings/ui run build

# 2. Build the daemon, session process, settings window, setup helper, and Wintab DLL
cargo build --release --manifest-path host/Cargo.toml `
  -p aside-daemon -p aside-session -p aside-settings -p vdisplay-setup
cargo build --release --manifest-path host/Cargo.toml -p aside-wintab --lib
```

Outputs are written to `host/target/release/`: `Aside.exe`, `aside-session.exe`, `aside-settings.exe`, `wintab32.dll`, and `vdisplay-setup.exe`.

### Build the Android app

```powershell
# Debug APK (builds the Rust core via cargo-ndk automatically)
.\scripts\android-build.ps1

# Build and install to a connected device via adb
.\scripts\android-build.ps1 -Install

# Release APK (uses android/keystore.properties when present)
.\scripts\android-build.ps1 -Release
```

### Package a release

```powershell
# Produces dist/Aside-v<version>-windows-x64.zip, APK, and SHA256SUMS.txt
# Also builds Aside-Setup-<version>.exe when Inno Setup 6 is installed
.\scripts\package-release.ps1
```

## Repository Layout

```text
Aside/
├─ host/                       Windows Rust workspace + Tauri settings app
│  ├─ crates/
│  │  ├─ aside-proto/          Aside v1 protocol, FEC, pairing, and local IPC
│  │  ├─ aside-media/          WGC capture, hardware encoding (NVENC/AMF/QSV), HDR/colour
│  │  ├─ aside-input/          Mouse, keyboard, touch, Windows Ink, and Wintab injection
│  │  ├─ aside-wintab/         Optional 64-bit Wintab 1.4 provider (wintab32.dll)
│  │  ├─ aside-i18n/           Fluent localization loader
│  │  └─ aside-client/         Shared Rust protocol & decode core for Android (JNI)
│  ├─ apps/
│  │  ├─ aside-daemon/         Aside.exe main entry (tray, discovery, pairing, update check)
│  │  ├─ aside-session/        Per-connection capture/encode/input session process
│  │  └─ aside-settings/       Tauri v2 settings window
│  └─ tools/                   vdisplay-setup, color-check, benchmarks
├─ android/                    Android client (Kotlin + Jetpack Compose)
├─ assets/icons/               App & tray icon SVGs and generator script
├─ scripts/                    Build, driver setup, packaging, and Inno Setup scripts
└─ docs/                       Architecture, protocol specification, and milestone notes
```

## Documentation

- [Design Document (zh-CN)](docs/design.md)
- [Aside Protocol v1 (zh-CN)](docs/protocol-v1.md)
- [Colour Calibration & HDR Guide (zh-CN)](docs/color-calibration.md)

## Acknowledgments

- [VirtualDisplayDriver](https://github.com/VirtualDrivers/Virtual-Display-Driver) — Windows virtual display driver
- [Tauri](https://tauri.app/), [RustCrypto](https://github.com/RustCrypto), [CameraX](https://developer.android.com/training/camerax), [ZXing](https://github.com/zxing/zxing)

## License

Licensed under the [GNU General Public License v3.0 or later](LICENSE) (`GPL-3.0-or-later`).
