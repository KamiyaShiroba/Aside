# 用校色仪校准平板（ICC）

Aside 的串流链路本身不改变颜色（M5.3 实测，见 `m5-plan.md`）。所以可以把平板当成电脑的一块普通显示器来校色：校色仪贴在平板屏幕上，校色软件把色块显示在虚拟屏上，生成的 ICC 配置文件指定给虚拟屏。

## 准备

**平板**
- 系统设置里的屏幕色彩模式选“原色”“标准”或“sRGB”，不要选“鲜艳”。鲜艳模式会拉伸整个屏幕的色域，App 绕不过去。
- 关掉护眼、夜间模式、阅读模式、自动亮度，以及根据环境光调整色温的选项。
- 亮度调到平时画画用的值，之后不再改。亮度一变，校色结果就不准了。
- 在 Aside 里打开“设计模式”和“10 位色深”。8-bit 码流本身有最多约 1.7 级的舍入误差，10-bit 在 1 级以内。

**电脑**
- 虚拟屏的 Windows HDR 关掉（SDR 校色）。HDR 用下面单独的流程。
- Windows 设置 > 显示 > 虚拟屏 > 颜色配置文件里，关掉“自动管理应用的颜色”。
- 第一次用支持 HDR 的平板连接时，Aside 会把平板的亮度写进虚拟屏的 EDID，Windows 会把它当成一块新显示器。所以要先连接一次，再关联 ICC；换了平板也要重新关联。

## 校色

1. 平板连上电脑，串流稳定后再开始。
2. 打开校色软件：DisplayCAL（ArgyllCMS）或校色仪自带的软件（Calibrite PROFILER、Datacolor Spyder 等）。
3. 软件里选择虚拟屏（名称是 “Aside”），把测量窗口拖到虚拟屏上。校色仪贴在平板屏幕上对应的位置。
4. 目标设置：白点 D65，伽马 2.2 或 sRGB 曲线，亮度用平板当前的亮度（不调整）。
5. 测量完成后，软件生成 ICC 文件并关联到虚拟屏。没有自动关联时：Windows 的“颜色管理”里选中虚拟屏，勾选“使用我对此设备的设置”，添加 ICC 并设为默认。

ICC 只对做了色彩管理的软件生效，例如 Photoshop、Krita、Clip Studio Paint、浏览器里的图片。

## 检查链路

`host` 目录下运行：

```powershell
cargo run --release -p color-check
```

它会在虚拟屏上铺一组色块，通过 adb 截平板的屏，逐块比较。平板截屏是 Display P3 时，理论值会先换算到 P3。10-bit 串流下，最大误差应该在 1 级以内。超出时，先检查色彩模式和 10 位色深。

截屏取的是系统合成之后、屏幕本身调整之前的画面，所以屏幕自身的偏差还是要用校色仪测。

## HDR

HDR 不用 ICC，也不要对虚拟屏运行 Microsoft Store 里的 “Windows HDR Calibration” 应用：

- Aside 已经把平板上报的真实亮度（小米平板 8 约 1000 / 0.7 尼特，EDID 编码为 993.5 / 0.706 尼特）和 P3 色域写进了虚拟屏的 EDID，直接用这份 EDID 即可。
- Android / 骁龙显示管线对超过屏幕峰值的 HDR10 信号会做柔和滚降（tone-map）而不是硬裁切，校准测试图不会在真实峰值处立刻消失，容易把峰值拉超（实测会拉到 1200～1310 尼特）、把黑位拉低到 0.03 尼特，反而导致平板端再次色调映射。
- 校准应用生成的配置文件挂在高级颜色关联列表（`ICMProfileAC`）下，在 Windows 设置里不好删除；如果已经生成并想恢复到 EDID 默认值，需要清除 `HKCU\Software\Microsoft\Windows NT\CurrentVersion\ICM\ProfileAssociations\Display\<虚拟屏项>` 下的 `ICMProfileAC`（并将 `UsePerUserProfiles` 设为 `0`），删掉 `C:\Windows\System32\spool\drivers\color\` 中对应的 `HDR 校准配置文件*.icc`，再把虚拟屏 HDR 关一次重开。
- 开启 Windows HDR 后，普通 SDR 桌面的亮度由 **Windows 设置 > 系统 > 显示 > 选中虚拟屏（Aside）> 使用 HDR > SDR 内容亮度** 控制：0 对应 80 尼特（scRGB `1.0`），拉高会把整个普通桌面和饱和色（红、蓝）整体拉亮发白。平时办公、画画建议关闭虚拟屏 HDR。
