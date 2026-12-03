# M3 计划：Aside 安卓端

> 对应设计文档 §13 M3
> 验收标准：不装 Moonlight 也能完整使用；旋转和改分辨率前后，触控和笔都对得准、不会卡住触点。

## 关键选择（2026-12-03 确认）

### 1. 协议核心用 Rust，和主机端共用代码（修订设计文档 §9.1）

设计文档原计划在安卓端用 moonlight-common-c（C，经 JNI）。但 M2 之后已经决定发布版不兼容 Moonlight，改用 Aside 自有协议（§5.1）。继续用 moonlight-common-c 就得在 C 代码里改握手、发现、配对，以后每加一个 Aside 扩展都要改两套实现。

改为：新建 `aside-client` crate（Rust），编译成安卓 `.so`，经 JNI 给 Kotlin 调用。
- **协议只写一份**：分片、纠错（FEC）、控制通道加密、输入编码、会话握手，主机端和平板端用同一份 `aside-proto` 代码，不会出现两边理解不一致。
- **可以在电脑上做端到端测试**：主机端和客户端在同一台电脑上用回环地址互连，跑自动化测试，不用每次都上平板。
- **解码也在 Rust 里**：用 NDK 的 `AMediaCodec` 直接解码到 SurfaceView 的 `ANativeWindow`。每一帧不用经过 JNI 来回，延迟更低；厂商低延迟参数照样能设（参考 moonlight-android 的做法）。
- Kotlin 负责界面（Jetpack Compose）、权限、扫码、触控/笔事件采集、系统服务（WifiLock、屏幕方向、输入法）。

### 2. Aside 协议 v1（主机端先实现，和 Moonlight 兼容层并存）

| 层 | Moonlight 兼容层（开发期） | Aside 协议 v1 |
|---|---|---|
| 发现 | mDNS `_nvstream._tcp` | mDNS `_aside._tcp`（TXT 里带主机名、协议版本、证书指纹） |
| 配对 | 4 位 PIN（客户端生成） | 扫码（128 位一次性密钥）；备用 6 位配对码 + SPAKE2（§11.3） |
| 握手 | HTTPS + RTSP | 一条 TLS 连接（双向证书认证）：版本与能力声明 → 会话参数 → 会话密钥 |
| 视频 | RTP + NV 包头 + Reed-Solomon（UDP） | 沿用同一套分片和纠错（已验证），端口由握手协商 |
| 控制与输入 | ENet + AES-GCM | 沿用 ENet + AES-GCM；消息类型改为 Aside 自己的（输入带几何版本号、心跳、统计上报、仅观看声明等） |
| 端口 | 47984~48010 固定 | 一个 TCP 端口 + 动态 UDP 端口，不和 Sunshine/Apollo 冲突 |

兼容层在 M3 结束时改成 cargo feature `gamestream-compat`，发布构建不编译进去。

### 3. 扫码不依赖 Google 服务

小米国行平板没有 Google Play 服务，所以不用 ML Kit。扫码用 CameraX 加 ZXing（纯 Java，离线可用）。

### 4. 界面

参考 UU 的平板端布局，视觉自行设计：
- 底部导航栏：**电脑**（主机列表）/ **设置**。
- 主机列表：大标题；按"在线 / 离线"分组，分组可以折叠；每台电脑一张宽卡片，左边是缩略图（最后一次画面或占位图）、在线角标，右边是名称、系统图标和箭头。
- 横竖屏都支持：内容区限制最大宽度并居中，竖屏时卡片铺满宽度。
- 跟随系统深浅色；所有文字放 `strings.xml`（中文首发，英文同步）。

## 阶段

| 阶段 | 内容 | 验证方式 |
|---|---|---|
| **M3.0 工具链与工程骨架** ✅ 2026-12-03 平板实测：App 安装运行，Rust 核心经 JNI 加载（logcat `aside-client 0.1.0 loaded`），横竖屏布局正常 | 安装 NDK、Rust 安卓目标、cargo-ndk；`android/` Gradle 工程（Kotlin + Compose）；`aside-client` crate 经 JNI 调通（版本号、日志） | 平板装上 App，显示主机列表页（假数据），横竖屏切换正常 |
| **M3.1 Aside 协议 v1：发现与握手** ✅ 2026-12-03 回环测试通过（握手、按证书识别配对、指纹不符拒绝、版本不符报错）；平板实测：列表里出现在线的 OMEN10-KAMIYA（未配对），电脑端日志收到 Xiaomi Pad 8 的 hello。要点：Android 17（targetSdk 37）访问局域网是运行时权限 `ACCESS_LOCAL_NETWORK`，未授权时发组播直接 EPERM；mDNS 常先只通告 IPv6、随后才带 IPv4，客户端按新地址补探测、有 IPv4 时只用 IPv4 | 协议文档；主机端 `_aside._tcp` 广播、TLS 握手服务；客户端发现与握手；电脑上的回环测试 | 回环测试通过；平板列表里出现在线的电脑 |
| **M3.2 配对** ✅ 2026-12-03 平板实测：扫码和 6 位码都能配对；电脑端取消配对、退出 / 重启 daemon 后平板几秒内自动更新（每 4 秒重新握手 + mDNS goodbye），支持下拉刷新。顺带：电脑端"仅观看"改为"禁用输入"（覆盖平板自己的"仅观看"），它和触控板速度、笔光标都即时生效；托盘双击打开设置、右键菜单 | 电脑端二维码与 6 位码（设置窗口和托盘）；SPAKE2；平板端扫码页和输入码页；证书固定、信任级别 | 扫码和输入码都能配对；错 5 次作废；配对后自动连接 |
| **M3.3 视频** ✅ 2026-12-03 平板实测：3200×2136@144 HEVC 拖窗口 0 丢帧；电脑端约 10 ms（等待+转换 2.5、NVENC 7.4），解码约 8 ms；串流中改分辨率/帧率/码率不断开；断网分三段提示并自动重连。调试记录见下文 | 会话建立、视频接收与纠错、NDK MediaCodec 低延迟解码、全屏串流页、WifiLock、统计浮层（简单 / 详细）；分辨率 / 帧率 / 码率在会话中即时修改（协议 §5，不断开） | 3200×2136@60/120 流畅，延迟和 Moonlight 相当或更低；统计数值合理 |
| **M3.4 输入** | 多点触控、笔（压感、倾斜、悬停、橡皮擦、侧键）、键盘；归一化坐标 + 几何版本号；防误触；压感曲线 | 触控和笔在改分辨率前后都对得准，不卡触点 |
| **M3.5 快捷栏与键盘面板** | 侧边快捷栏、输入模式（触控 / 触控板 / 虚拟鼠标）、键盘三页、输入法差异同步与组字预览（§9.10） | 中文输入法可直接打字；快捷键可编辑 |
| **M3.6 方向、观看、链路** | 设备方向提示与本地旋转（§9.5）、仅观看、接收分辨率上限、断线快速重连、息屏暂停、dataspace 色彩、10-bit | 设计文档 M3 验收项全部通过 |
| **M3.7 收尾** | Moonlight 兼容层改为开发开关；不装 Moonlight 的完整使用流程 | 发布构建不再出现在 Moonlight 列表里 |

## M3.3 调试记录（2026-12-03）

视频跑通后，丢帧和卡顿按影响从大到小排查出这些原因（都已修复）：

| 现象 | 原因 | 修法 |
|---|---|---|
| 一动画面就大量丢帧、恶性循环 | 调试版 APK 里 Rust 核心也是未优化编译，解密、FEC、重组慢 10~50 倍 | Gradle 的 cargo 构建一律 `--release` |
| 同上 | RustCrypto 的 AES/GHASH 在 ARM 上默认走软件实现 | `CARGO_TARGET_AARCH64_LINUX_ANDROID_RUSTFLAGS=--cfg aes_armv8 --cfg polyval_armv8` |
| 同上 | 收包线程直接调用解码器，解码器忙时收包停住；FEC 修复对整块矩阵求逆 | 收包、解码分线程；FEC 只解丢失的 k 片（k×k） |
| 解码器偶尔慢一拍就要关键帧 | 解码前丢帧会断参考链 | 解码前不丢帧，只在显示时跳过过期画面（同 Moonlight） |
| 700 ms 无画面后一涌而入 | 平板 Wi-Fi 省电（上行太稀疏） | 保活从 500 ms 改为 20 ms |
| 每几秒成串丢几十个包 | 帧以 800 Mbit/s 涌进路由器，无线队列溢出 | 发送节奏降到 300 Mbit/s |
| 电脑端延迟 15 ms | 虚拟屏是 60 Hz | 改成 144 Hz 后约 10 ms（等待+转换 2.5 ms，NVENC 7.4 ms） |
| 电脑端编码 7.4 ms | NVIDIA MFT 默认质量/速度档位 33 | 改为 0（最快），电脑端总计约 5~6 ms |
| 丢帧后要整张关键帧 | — | 试了 MF 的长期参考帧恢复：恢复帧仍引用已丢弃的帧，画面拖影，默认关闭；待改用 NVENC 原生接口的参考帧失效 |
| 打 QoS（DSCP）标记后成串丢包又出现 | 当时平板可能连在 2.4 GHz，结论不确定 | 默认不标记，待在 5 GHz 下复测 |
| 断网重连测试后成串丢包、几秒断流 | 平板重新连上了路由器的 2.4 GHz 频段 | 统计面板显示 Wi-Fi 频段/速率，2.4 GHz 时提示换 5 GHz |
| 码率 200 Mbps：电脑端延迟飙到 600 ms | 编码器短时超码率，发送队列积压；Windows 默认计时精度让节奏睡过头 | 落后时按 1.5 倍节奏追赶；`timeBeginPeriod(1)` |
| 码率 200 Mbps（实际 150~185）testufo 仍丢帧 | 丢的全是 >100 KB 的大帧：这条 Wi-Fi 链路一次送不下 | 码率菜单"推荐 150 以下"，更高时小字提醒；以后做自适应码率（§7.4） |
| 5 GHz 下 testufo（100+ Mbps、大帧 50~140 KB）仍成串丢包，Moonlight 同条件 0% | **数据报 1448 字节太大**。排查中排除了：平板内核丢包（`/proc/net/udp` drops=0）、IP 分片（ReasmReqds=0）、代理网卡、发送节奏、端口（47998 无变化） | 数据报改为与 Moonlight 相同的 1408 字节：140~150 Mbps 下 0 丢帧 |

## 需要下载的东西（M3.0）

- Android NDK（通过 sdkmanager，约 1 GB）、较新的 Android SDK Platform（Compose 新版本需要）。
- Rust 目标 `aarch64-linux-android`（平板是 arm64）和 `cargo-ndk`。
- Gradle（由工程自带的 Gradle Wrapper 下载）和 Kotlin、Compose 等依赖（Maven 仓库）。
- 平板需要打开 USB 调试或无线调试，才能用 adb 安装和看日志。

## 构建说明

- 工具：NDK 30.0.16248370、SDK 平台 37.1（Compose BOM 2026.12 要求）、build-tools 37、Gradle 9.9.3（wrapper）、AGP 9.5.3、Kotlin 2.5.0、Rust 目标 `aarch64-linux-android` + `cargo-ndk`。
- `.\scripts\android-build.ps1 [-Install] [-Release]`：先由 Gradle 的 `cargoBuild` 任务把 `host/crates/aside-client` 编成 `libaside_client.so`，再打包 APK；`-Install` 会 adb 安装并启动。
- Gradle 不读 `HTTPS_PROXY` 环境变量；脚本检测到代理时会转成 JVM 代理参数传给 Gradle（这台电脑上直连 Google Maven 会失败）。
- `android/local.properties`（SDK 路径）不提交。
