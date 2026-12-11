# M5 计划：HDR、色彩与笔增强

> 对应设计文档 §13 M5（§8 色彩准确与 HDR、§9.5 笔的 Wintab 部分）
> 验收标准：支持 HDR 的平板上 Windows HDR 可用，亮度映射正确。

## 现状（2026-12-09 实测）

**平板（Xiaomi Pad 8，Android 17，骁龙平台 `sun`）**
- 屏幕：支持 HDR10、HLG、HDR10+、杜比视界；峰值 1000 尼特，平均 1000 尼特，最低 0.7 尼特；色彩模式 0、7、9。
- 硬件解码器（`c2.qti.*`，含 `.low_latency`）：
  - HEVC：Main、Main10、Main10 HDR10、Main10 HDR10+；
  - AV1：Main 8、Main 10、Main10 HDR10、HDR10+。
  - **都没有 4:4:4**。只有软件 dav1d 支持 AV1 High（4:4:4），3200×2136 跑不到可用帧率。

**电脑**
- Windows 11 25H2。
- 虚拟屏驱动 VDD 2024-12 版（11.30.4.434），设置里有 `HDRPlus`、`SDR10bit`、`CustomEdid`，目前都关着。
- 采集：WGC，BGRA8。
- 编码：Media Foundation 的 NVIDIA HEVC MFT，输入 NV12 / P010。VUI 固定为 BT.709。
- 平板已经在声明 Main10，SDR 默认 10-bit（M3）。

## 关键选择（2026-12-09 草案，待确认）

### 1. 先做 HDR10，HLG / HDR10+ / 杜比视界不做

- Windows HDR 输出就是 BT.2020 + PQ，对应 HDR10。平板四种都支持，HDR10 已经够用。
- 编码用 HEVC Main10，VUI 标 BT.2020 / PQ（SMPTE 2084）/ BT.2020 矩阵，加 HDR10 静态元数据（主显示色域、MaxCLL / MaxFALL）。
- AV1 HDR 以后再说。平板 AV1 硬解支持，但现在整条链路只用 HEVC。

### 2. 4:4:4 移出 M5

- 平板硬件解码器不支持 4:4:4。
- 替代办法是把 4:4:4 拆成两路 4:2:0 编码，平板解两路再用着色器合成（类似 RDP 的 AVC444）。代价是解码量翻倍：3200×2136@144 两路约 19.7 亿像素/秒，平板 4K 解码上限约 19.9 亿像素/秒，没有余量，还要改协议和渲染。
- 所以 M5 只保留“客户端声明 4:4:4 能力”的协议字段。拆两路的“文字清晰模式”以后单独评估。

### 3. 亮度信息先用 VDD 的自定义 EDID

- Windows 按显示器 EDID 里的 HDR 静态元数据块（CTA-861）做色调映射。平板上报峰值 / 最低亮度，电脑生成 EDID。
- 现在的 VDD 只有一份全局 EDID（`CustomEdid` + `user_edid.bin`），不能按虚拟屏分别设置。M5 只有一块虚拟屏，够用。按平板分配 EDID 留到 M6 的自研驱动分支。
- 按设计文档 §8.3，EDID 只在配对或第一次开 HDR 时写，不随每次连接改。M5.2 实测 Windows 不保留，见下面的 M5.2 结果。

### 4. HDR 能力默认开启，Windows HDR 默认关闭，Aside 跟随（2026-12-09 确认）

- 平板支持 HDR 时，Aside 默认就把能力报给电脑，不另设“启用 HDR”选项。
- 不替用户打开 Windows HDR。原因：
  - HDR 模式下 Windows 用 sRGB 曲线显示 SDR 内容，暗部比 2.2 伽马发灰，影响画画时的颜色；
  - FP16 采集和转换更耗电脑资源，平板 HDR 模式更耗电；
  - 办公和画画用不上。
- 设置的显示页加“HDR”开关，直接切换虚拟屏的 Windows HDR（`DisplayConfigSetDeviceInfo`），只影响虚拟屏。平板不支持 HDR 时不显示。
- 用户在 Windows 显示设置里给虚拟屏打开 HDR。Aside 检测到后切到 HDR 管线：采集 FP16（scRGB），GPU 上转 BT.2020 PQ 10-bit。转换用自己的着色器（`aside-media/src/hdr.rs`），D3D11 视频处理器做不了（M5.0）。
- 平板不支持 HDR 时，Aside 不提示打开。
- 平板端：SurfaceView 设 HDR10 dataspace（`BT2020_PQ`），把 HDR10 元数据交给 MediaCodec（`KEY_HDR_STATIC_INFO`）。

### 5. 色彩准确先做可重复的自动验证，再写 ICC 校色流程

- 在虚拟屏上显示色块（SDR 和 HDR 各一套），平板截屏读回像素，和原值比较。这一步不需要校色仪。M5.3 实测平板截屏能拿到 SurfaceView 的内容。
- 链路无误差后，ICC 校色流程只写文档：校色仪对着平板测，色块显示在虚拟屏上，生成的 ICC 指定给虚拟屏。

### 6. Wintab 做成可选的提供程序

- 自己实现 `wintab32.dll`（Wintab 1.4 规范）。笔接触时注入鼠标，压感和倾斜走 Wintab。这样只认 Wintab 的软件也有压感，光标也不会变成四芒星（M2 记录的问题）。
- 系统里已经有其他 Wintab 提供程序（Wacom、Huion、XP-Pen 等）时不安装，并说明原因。
- 设置里加“笔输入方式：Windows Ink / Wintab”，默认 Windows Ink。
- M2 已经验证：虚拟 HID 数位板驱动能同时做到箭头光标、压感和所有 Windows Ink 软件可用，效果更好，但要内核驱动签名，仍放 M6。

## 阶段

| 阶段 | 内容 | 验证方式 |
|---|---|---|
| **M5.0 HDR 可行性** ✅ 2026-12-09 | VDD 打开 `HDRPlus` 后 Windows 能否给虚拟屏开 HDR；WGC 能否按 FP16 采集；NVIDIA HEVC MFT 能否编 Main10 并带 BT.2020 / PQ 标记和 HDR10 元数据；平板 MediaCodec + SurfaceView 能否按 HDR10 显示 | 一段 HDR 测试画面走通全链路：平板进入 HDR 显示，高光比 SDR 白亮 |
| **M5.1 HDR10 全链路** ✅ 2026-12-09 | 协议：平板上报 HDR 能力（类型、峰值 / 最低亮度、解码器 profile），电脑告知当前是否 HDR；电脑检测虚拟屏 HDR 开关，切换采集格式和转换着色器；SDR / HDR 切换不断开串流；平板切 dataspace、传元数据；补写母版显示器 SEI（137）；设置显示页的 HDR 开关 | Windows 打开 / 关闭 HDR，平板画面跟着切换，不断开、不偏色 |
| **M5.2 亮度映射** ✅ 2026-12-10 | 按平板亮度生成 EDID（CTA-861 HDR 静态元数据），写入 VDD；Windows HDR 校准应用能识别正确的亮度范围 | Windows 显示的最高亮度为 1000 尼特；HDR 校准应用的测试图在平板上的裁切点正确 |
| **M5.3 色彩准确** ✅ 2026-12-10 | 色块自动比对工具（SDR 8-bit / 10-bit、HDR）；修正发现的误差；ICC 校色流程文档；平板端“显示模式”提示（§8.2） | SDR 色块读回误差不超过 1 级（8-bit）；HDR 色块在 PQ 曲线上的误差在可接受范围内 |
| **M5.4 Wintab** ✅ 2026-12-11 | `wintab32.dll` 提供程序（上下文、数据包队列、压感、倾斜、按键）；检测已有提供程序；设置项 | Krita（Wintab 模式）、Photoshop 旧版或 SAI 里有压感和倾斜；装了 Wacom 驱动的电脑上不安装 |

## M5.0 结果（2026-12-09）

测试程序：`cargo run --example hdr_check -p aside-media`。端到端测试开关：电脑 `ASIDE_HDR=1`（启动 daemon 时设置），平板 `adb shell setprop debug.aside.hdr 1`。M5.1 把这两个开关换成协议字段。

- **虚拟屏**：现有 VDD 不改设置，Windows 就报告它支持 HDR（`DisplayConfigGetDeviceInfo` 的 advanced color supported = 1）。`HDRPlus` 不需要打开。
- **采集**：WGC 按 `R16G16B16A16Float` 采集正常。SDR 桌面下最大值是 1.0。
- **颜色转换**：NVIDIA 的 D3D11 视频处理器不支持 FP16 scRGB → P010 BT.2020 PQ（`CheckVideoProcessorFormatConversion` 返回 false）。改用两遍像素着色器：亮度全尺寸，色度半尺寸取四点平均；scRGB → BT.2020 矩阵 → PQ → limited range。色条 0 / 1 / 80 / 203 / 400 / 1000 / 4000 尼特，读回的 Y 码值和 PQ 理论值逐个相同。
- **编码**：NVIDIA HEVC MFT 输出 Main10，VUI 为 primaries 9 / transfer 16 / matrix 9，limited range。它会写内容亮度 SEI（144），**不写**母版显示器 SEI（137）。M5.1 要自己在关键帧前插入 SEI 137，平板端同时用 `hdr-static-info` 传元数据。
- **平板**：解码器设 BT.2020 / ST2084 / HDR10 profile 和 `hdr-static-info` 后，SurfaceFlinger 报告 1 个 HDR 图层（3200×2136，HDR/SDR 亮度比 49）。实际看，高光比 SDR 白亮。
- **性能**：帧率跟画面走，动态时 120–134 帧。电脑端每帧 6–9 毫秒，偶尔到 15–20 毫秒，比 SDR 高一些。M5.1 要测一下转换着色器和 FP16 拷贝各占多少，必要时改成不等 GPU 完成的异步提交。

## M5.1 结果（2026-12-09）

M5.0 的两个测试开关已去掉，换成协议字段（`start.hdr`、`started.hdr`，见 protocol-v1.md §5.1）。

- **切换**：在设置显示页的“虚拟屏 HDR”开关或 Windows 显示设置里切换，会话进程以“HDR switched”退出，daemon 开新一轮，平板在新一轮的关键帧上重建解码器。连续切换多次不断开，SurfaceFlinger 的 HDR 图层数在 1 和 0 之间跟着变。SDR 颜色正常。
- **元数据**：SEI 137 用虚拟屏 `IDXGIOutput6::GetDesc1` 报告的原色和亮度生成，插在每个关键帧的第一个 slice 前，`hdr_check` 确认码流里同时有 144 和 137。
- **性能**：3200×2136 下 HDR 着色器 0.83 毫秒（SDR 视频处理器 0.61），FP16 拷贝 0.32 毫秒（BGRA 0.10），合计只多约 0.4 毫秒。实测日志里 capture→encoder 1.4–2.6 毫秒，编码 5–7 毫秒。M5.0 看到的 15–20 毫秒不是转换造成的，不改异步提交。
## M5.2 结果（2026-12-10）

测试程序：`cargo run --example display_layout -p aside-media`（打印虚拟屏的模式、位置、HDR、缩放和色彩信息，也可以按参数恢复）。

- **EDID**：以 VDD 自带的 EDID 为底（它的 HDR 块写的是 1670.8 / 0.0657 尼特，色域接近 BT.709），厂商、型号、序列号不变，改 HDR 亮度、色域（P3）和名称（Aside），见 `aside-daemon/src/edid.rs`。平板连接时生成，写到 `C:\VirtualDisplayDriver\user_edid.bin` 并打开 `CustomEdid`；内容不变就不重载驱动。
- **亮度**：小米平板报 1000 / 1000 / 0.7 尼特。CTA-861 的编码表示不了 1000 整，Windows 读到 993.5 / 993.5 / 0.706 尼特，色域 P3。
- **Windows 会把它当成新显示器**：序列号不变也不行。第一次换 EDID 后，分辨率回到 EDID 的首选 1920×1080，位置移到最右边，缩放 100%，HDR 关闭。所以换 EDID 前记下虚拟屏的模式、位置、方向、HDR 和缩放，驱动重载、虚拟屏重新出现后再设回去（缩放用 Settings 用的未公开 DisplayConfig 类型 -3 / -4）。实测两次切换都在虚拟屏出现后约 1 秒内恢复原样（3200×2136 @ 144、原位置、250%、HDR 开）。
- **Windows HDR 校准应用（实测结论）**：不要对虚拟屏跑 Windows HDR Calibration。平板对超过 1000 尼特的信号做柔和 tone-map 而非硬裁切，校准会把范围拉偏到 0.03～1200/1310 尼特（覆盖 EDID 并带进 SEI / `hdr-static-info`），而且生成的 `ICMProfileAC` 配置文件在系统设置里不易删除。直接用 EDID 里的平板真实亮度即可；另外 Windows HDR 下的桌面发白发亮与 **SDR 内容亮度** 滑块有关（`SDRWhiteLevel = 3500` 即 280 尼特时 WGC 抓到 `max = 3.5`，拉回 `0` 即 80 尼特恢复正常）。
- **未做**：EDID 的首选分辨率和物理尺寸还是 VDD 的（1920×1080、50×31 cm），有恢复就不影响使用。

## M5.3 结果（2026-12-10）

工具：`cargo run --release -p color-check [-- --hdr]`（`host/tools/color-check`）。在虚拟屏上铺 96 个色块（灰阶、原色和间色、24 色标准色卡、随机色），用 `adb exec-out screencap` 截平板的屏，每块取中间 40% 的平均值比较。平板截屏是 Display P3（PNG 带 ICC），理论值先从 sRGB 换算到 P3。色块内部标准差大于 2 的算被遮挡（平板上 Aside 的悬浮按钮），不计入。读回示例：`cargo run --release --example sdr_readback -p aside-media`。

- **找到的问题**：NVIDIA 视频处理器输出 P010 时按 1023/255 缩放，而不是乘 4：中性色度 514（应为 512），白色 Y 944（应为 940）。平板上灰色的 R、B 高 1–2 级，偏洋红。10-bit SDR 改用自己的着色器（`aside-media/src/shader.rs`，和 HDR10 共用），8-bit NV12 仍用视频处理器（读回完全正确）。
- **SDR 10-bit**：最大误差 0.95 级，平均 0.27，没有超过 1 级的；ΔE2000 最大 0.49，平均 0.09。灰阶逐级准确。理想 10-bit 码流的舍入误差是最大 0.77、平均 0.26。
- **SDR 8-bit**：最大 1.62 级，平均 0.62，28 块超过 1 级；ΔE2000 最大 0.90。理想 8-bit 有限范围码流本身就是最大 1.76、平均 0.56、22 块超过 1 级，所以这是 8-bit 的上限，不是链路误差。验收标准按 10-bit 算。
- **HDR**：平板截 HDR 图层时会色调映射到 SDR（白 255 → 214，暗部抬高，蓝色带红），截屏不能用来判断。改在电脑上验证：sRGB 色块按 Windows 的方式（SDR 白 200 尼特）换成 scRGB，经 HDR10 着色器、读回 P010、按 BT.2020 PQ 反算，误差最大为 SDR 白的 1.06%，在 10-bit PQ 的量化精度以内，纯蓝反算回来没有红色。平板屏幕实际显示的 HDR 颜色要用校色仪测。
- **显示模式提示**：M3 已经在显示面板加了“把屏幕色彩模式设为原色 / 标准 / sRGB”的提示。系统没有通用接口读当前色彩模式（小米是厂商私有设置），所以不做自动检测。
- **ICC 校色流程**：`docs/color-calibration.md`。

## M5.4 结果（2026-12-11）

测试工具：`cargo run --release -p aside-wintab --example wintab_check [-- --self-test]`（显式 `LoadLibraryW` 加载 `wintab32.dll`，在不改动 `System32` 第三方驱动的机器上也能完整实测）。开发覆盖开关：`ASIDE_PEN_INPUT=wintab`。

- **提供程序（`host/crates/aside-wintab`）**：编出 `wintab32.dll`，用 `wintab32.def` 导出 Wintab 1.4 全部标准函数与序号，通过 `version.rc` 写入 `CompanyName = Aside` / `InternalName = aside-wintab` 以便区分第三方驱动。实现上下文管理、队列、8192 级压感、倾斜（方位角 / 仰角）、按键、橡皮擦（`PK_CURSOR = 2` + `TPS_INVERT`）、x64 `PK_CONTEXT` 8 字节对齐和负 `lcOutExtY` 屏幕坐标映射。
- **管道与鼠标注入**：`aside-session` 在 Wintab 模式下经命名管道 `\\.\pipe\aside-wintab` 以非阻塞消息模式广播 56 字节定长笔数据包，同时用 `SendInput` 驱动系统鼠标移动与左键，笔尖接触时不出现四芒星光标。
- **冲突检测与设置项**：`aside-daemon/src/wintab.rs` 通过 PE 版本信息检查 `System32` 与 `SysWOW64` 下的 `wintab32.dll`。在装有 Wacom 驱动的机器上正确识别 `Wacom Co. Ltd.`，设置页禁用 Wintab 选项并说明原因，不覆盖已有驱动；无冲突时提供提权安装/卸载按钮。

## 待定

- 4:4:4（拆两路 4:2:0）是否值得做，M5 之后再评估。
- 同一块虚拟屏被 HDR 能力不同的平板共用时 EDID 怎么办：M5 只有一块屏，按最后配对的平板写。M6 每台平板一块屏之后就不存在这个问题。
