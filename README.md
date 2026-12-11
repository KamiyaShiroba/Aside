<div align="center">
  <img src="assets/icons/aside-icon.svg" width="96" height="96" alt="Aside" />
  <h1>Aside</h1>
  <p>把安卓平板用作 Windows 电脑的低延迟扩展副屏</p>
  <p>
    <strong>中文</strong> · <a href="README.en.md">English</a>
  </p>
  <p>
    <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-2ea062.svg" alt="License: GPL-3.0-or-later" /></a>
    <img src="https://img.shields.io/badge/Windows-10%20%2F%2011%20x64-0078d4.svg" alt="Windows 10/11 x64" />
    <img src="https://img.shields.io/badge/Android-8.0%2B%20arm64-3ddc84.svg" alt="Android 8.0+ arm64" />
  </p>
</div>

---

## 简介

Aside 在 Windows 上创建一块虚拟扩展屏，通过硬件编码将画面低延迟推流到局域网或 USB 连接的安卓平板，并把平板的触控、手写笔、触控板与键盘输入回传给电脑。未连接时后台保持低占用，断开后可阻止鼠标滑入看不见的副屏并支持一键召回窗口。

## 主要特性

- **低延迟硬件编码**：基于 Windows Graphics Capture（WGC）与 GPU 硬件编码（NVENC / AMF / QuickSync），支持 H.264 / HEVC / AV1、静止画面跳帧与 10-bit 色彩。
- **Wi-Fi 与 USB 无缝切换**：支持局域网 mDNS 自动发现，也支持通过安卓 USB 网络共享走有线传输；支持实时链路探测与码率 / 帧率 / 分辨率自适应，提供偏重画质与 10-bit 的“设计模式”。
- **完整的平板输入**：
  - 屏幕触控（支持与虚拟鼠标互斥的“分离触控”，触控或用笔后下次动电脑鼠标自动回到原位）、指针触控板、虚拟鼠标
  - 手写笔悬停、压感、倾角与侧键映射；支持 **Windows Ink** 与可选的 **Wintab 1.4**（`wintab32.dll`），适配旧版 Photoshop、SAI 等仅支持 Wintab 的绘图软件
  - 软键盘、系统快捷键栏、中文输入法实时同步与无障碍物理键盘透传
- **色彩与 HDR10**：支持虚拟屏 HDR10 全链路与自定义 EDID 亮度/色域写入；详见 [色彩校准与验证指南](docs/color-calibration.md)。
- **局域网安全配对**：基于 TLS 证书钉扎，支持二维码扫码与 6 位一次性配对码（SPAKE2），可按设备控制“信任”与“禁用输入 / 仅观看”。
- **轻量桌面体验**：统一入口 `Aside.exe`，常驻系统托盘，支持开机自启、静默启动、原生 Windows 通知与 GitHub Releases 更新提醒。

## 系统要求

| 平台 | 要求 |
|---|---|
| **Windows 电脑** | Windows 10 / 11（64 位），支持硬件视频编码的显卡（NVIDIA / AMD / Intel）；60 Hz 以上高刷新率采集需要 Windows 11 24H2 及以上。需安装虚拟屏驱动 [VirtualDisplayDriver (MttVDD)](https://github.com/VirtualDrivers/Virtual-Display-Driver)（安装向导支持勾选同意后在线下载并安装） |
| **Android 平板** | Android 8.0（API 26）及以上，ARM64（`arm64-v8a`）设备，支持硬件 HEVC / H.264 解码 |

## 快速开始

1. 从 [Releases](https://github.com/KamiyaShiroba/Aside/releases) 下载对应版本的 Windows 安装包（或便携压缩包）与 Android APK。
2. 在电脑上运行安装向导（未安装虚拟屏驱动时可在向导中勾选同意在线下载并安装 MttVDD；便携包可运行附带的 `install-vdd.ps1`），安装完成后启动 `Aside.exe`。
3. 在平板上安装并打开 Aside，确保与电脑在同一局域网（或用数据线开启 USB 网络共享）。
4. 在电脑端设置中点击“添加设备”，用平板扫码或输入 6 位配对码完成配对，随后点击电脑卡片即可连接副屏。

> **手写笔模式提示**：使用默认的 **Windows Ink** 模式时，部分支持双接口的绘图软件需切换为非 Wintab 模式才能正常识别压感（例如 Clip Studio Paint 需在“环境设置 → 数位板”中切换为 **Tablet PC**）。仅支持 Wintab 的软件（如旧版 Photoshop、SAI）可在 Aside 设置 → 输入中启用 **Wintab** 模式。

## 从源码构建

### 环境依赖

- **Windows 电脑端**：Rust toolchain（MSVC）、Node.js 20+、Visual Studio Build Tools（Windows SDK + C++ 工具链）
- **Android 平板端**：JDK 17+、Android SDK（compileSdk 37）与 NDK、`rustup target add aarch64-linux-android`、`cargo install cargo-ndk`

### 构建电脑端

```powershell
# 1. 构建设置窗口前端
npm --prefix host/apps/aside-settings/ui ci
npm --prefix host/apps/aside-settings/ui run build

# 2. 构建主程序、推流会话进程、设置窗口与 Wintab DLL
cargo build --release --manifest-path host/Cargo.toml `
  -p aside-daemon -p aside-session -p aside-settings -p vdisplay-setup
cargo build --release --manifest-path host/Cargo.toml -p aside-wintab --lib
```

编译产物位于 `host/target/release/`：`Aside.exe`、`aside-session.exe`、`aside-settings.exe`、`wintab32.dll`、`vdisplay-setup.exe`。

### 构建平板端

```powershell
# 构建调试版 APK（自动通过 cargo-ndk 编译 Rust 核心库）
.\scripts\android-build.ps1

# 构建并直接通过 adb 安装到已连接的平板
.\scripts\android-build.ps1 -Install

# 构建发布版 APK（配置 android/keystore.properties 后自动使用发布签名）
.\scripts\android-build.ps1 -Release
```

### 一键打开发布包

```powershell
# 生成 dist/Aside-v<version>-windows-x64.zip、APK 与 SHA256SUMS.txt
# 若本机安装了 Inno Setup 6，还会同时生成 Aside-Setup-<version>.exe
.\scripts\package-release.ps1
```

## 仓库结构

```text
Aside/
├─ host/                       Windows 端 Rust workspace + Tauri 设置应用
│  ├─ crates/
│  │  ├─ aside-proto/          Aside v1 协议、FEC、配对与本地 IPC 定义
│  │  ├─ aside-media/          WGC 采集、硬件编码（NVENC/AMF/QSV）、HDR/色彩工具
│  │  ├─ aside-input/          键鼠、触控、Windows Ink 与 Wintab 输入注入
│  │  ├─ aside-wintab/         可选的 64 位 Wintab 1.4 提供程序（wintab32.dll）
│  │  ├─ aside-i18n/           Fluent 多语言加载
│  │  └─ aside-client/         Android 端共用的 Rust 协议与解码核心（JNI）
│  ├─ apps/
│  │  ├─ aside-daemon/         主入口 Aside.exe（托盘、发现、配对、更新检查）
│  │  ├─ aside-session/        按连接启动的推流与输入会话进程
│  │  └─ aside-settings/       Tauri v2 设置窗口
│  └─ tools/                   vdisplay-setup、color-check 等辅助工具
├─ android/                    Android 客户端（Kotlin + Jetpack Compose）
├─ assets/icons/               应用与托盘图标源文件及生成脚本
├─ scripts/                    构建、驱动安装、打包与 Inno Setup 脚本
└─ docs/                       设计文档、协议规范与各阶段记录
```

## 文档

- [架构与产品设计](docs/design.md)
- [Aside 控制与媒体协议 v1](docs/protocol-v1.md)
- [色彩校准与 HDR 验证](docs/color-calibration.md)

## 致谢

- [VirtualDisplayDriver](https://github.com/VirtualDrivers/Virtual-Display-Driver) — Windows 虚拟显示驱动
- [Tauri](https://tauri.app/)、[RustCrypto](https://github.com/RustCrypto)、[CameraX](https://developer.android.com/training/camerax)、[ZXing](https://github.com/zxing/zxing) 等开源项目

## 许可证

本项目以 [GNU General Public License v3.0 or later](LICENSE)（GPL-3.0-or-later）开源。
