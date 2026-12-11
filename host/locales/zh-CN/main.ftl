# Aside 界面文字（简体中文）。daemon 和设置界面共用。
# 占位符 { $name }；共用词 { -brand }；键名按区域加前缀：tray- / notify- / dialog- / settings-

-brand = Aside

## 托盘
tray-idle = 空闲
tray-connected = 已连接
tray-error = 出错
tray-menu-disconnect = 断开所有连接
tray-menu-devices = 已配对的设备
tray-menu-no-devices = （还没有已配对的设备）
tray-menu-trusted = 信任此设备（连接时不再询问）
tray-menu-unpair = 取消配对…
tray-menu-untrusted = 未信任
tray-menu-recall = 召回虚拟屏上的窗口
tray-menu-settings = 设置…
tray-menu-add-device = 添加设备…
tray-menu-logs = 打开日志文件夹
tray-menu-quit = 退出 { -brand }

## 通知
notify-connected = 已连接副屏
notify-connected-body = { $device } 正在串流
notify-adapt-title = 已降低画质
adapt-cause-loss = 网络丢包增多
adapt-cause-delay = 网络延迟升高
notify-adapt-bitrate = { $device } 的{ $cause }，码率降到 { $value } Mbps
notify-adapt-fps = { $device } 的{ $cause }，帧率降到 { $value } fps
notify-adapt-resolution = { $device } 的{ $cause }，分辨率降到 { $value }
notify-disconnected = 平板已断开
notify-session-failed = 无法开始串流
notify-mode-added = 已添加虚拟屏分辨率
notify-mode-added-body = { $mode } 已加入虚拟屏的可选分辨率，可以在 Windows 显示设置里切换。
notify-hdr-range = 已设置虚拟屏亮度范围
notify-hdr-range-body = 虚拟屏的最高亮度已按 { $device } 设为 { $nits } 尼特，Windows HDR 会按这个范围显示。
notify-trust-changed = 设备信任已更新
notify-trusted = { $device }：已信任
notify-untrusted = { $device }：未信任，下次连接时会询问
notify-unpaired = 已取消配对
notify-paired = 已配对新设备
notify-recall-title = 召回窗口
notify-no-virtual-display = 没有找到虚拟屏。
notify-recalled = { $count ->
    [0] 虚拟屏上没有窗口。
   *[other] 已把 { $count } 个窗口移到主屏。平板重新连接后会自动放回原处。
}
notify-hotkey-failed = 快捷键 { $hotkey } 注册失败
notify-hotkey-failed-body = 可能被其他软件占用了。可以在设置里换一个组合键。

## 弹窗
dialog-already-running = { -brand } 已经在运行（见任务栏通知区域的图标）。
dialog-pin-title = { -brand } - 配对请求
dialog-pin-prompt = 设备“{ $device }”（{ $addr }）请求配对。
    请输入平板上显示的 4 位 PIN：
dialog-pin-ok = 配对
dialog-cancel = 取消
dialog-connect-title = { -brand } - 连接请求
dialog-connect-prompt = 未信任的设备“{ $device }”（{ $addr }）请求连接。
    是否允许它使用这台电脑的副屏？{ $seconds } 秒内不处理将自动拒绝。
dialog-allow-once = 允许这一次
dialog-allow-trust = 允许并信任此设备
dialog-deny = 拒绝
dialog-confirm-unpair = 确定要取消与“{ $device }”的配对吗？

    取消后，这台设备需要重新输入 PIN 配对才能再连接。

## 设置界面
settings-title = { -brand } 设置
settings-nav-devices = 设备
settings-nav-display = 显示
settings-nav-input = 输入
settings-nav-shortcuts = 快捷键
settings-nav-general = 通用
settings-group-devices = 设备
settings-nav-paired = 已配对的设备
settings-group-preferences = 偏好设置
settings-window-minimize = 最小化
settings-window-maximize = 最大化
settings-window-restore = 向下还原
settings-window-close = 关闭
settings-pair-banner-title = 添加新的平板
settings-pair-banner-body = 点"添加设备"，用平板上的 { -brand } 扫描二维码即可完成配对。
settings-device-group-tablets = 平板 { $count }
settings-device-back = 返回
settings-device-untrusted = 未信任
settings-device-details = 设备详情
settings-add-device = 添加设备
settings-pair-title = 添加平板
settings-pair-scan = 在平板上打开 { -brand }，点"添加电脑"，扫描这个二维码。
settings-pair-or-code = 扫不了码？在平板上选中这台电脑，输入配对码：
settings-pair-expires = { $time } 后过期，只能使用一次
settings-pair-renew = 重新生成
settings-pair-code-void = 配对码输错次数太多，已经作废，请重新生成。
settings-pair-expired = 已过期，请重新生成。
settings-pair-done = 已配对 { $device }
settings-pair-done-body = 这台平板已设为受信任设备，以后连接时不再询问。
settings-pair-finish = 完成
settings-daemon-offline = 没有连接到 { -brand } 后台服务。请先从开始菜单启动 { -brand }。
settings-retry = 重试
settings-saved = 已保存

settings-devices-empty = 还没有已配对的设备。在平板上打开 { -brand } 并选择这台电脑即可配对。
settings-device-paired-at = 配对于 { $date }
settings-device-connected = 已连接
settings-device-trusted = 信任此设备
    .hint = 信任的设备连接时不再询问
settings-device-block-input = 禁用输入
    .hint = 不接受这台平板的触控、笔和键盘，只显示画面。开启后平板无法自行关闭“仅观看”
settings-device-unpair = 取消配对
settings-device-unpair-confirm = 取消与“{ $device }”的配对？这台设备需要重新配对才能连接。

settings-hdr = 虚拟屏 HDR
    .hint = 平板上显示 HDR 视频和游戏的高光。办公和画画时关闭，颜色更准
settings-mouse-guard = 断开连接时，阻止鼠标移到虚拟屏
    .hint = 平板没连接时，虚拟屏仍然存在，打开后鼠标不会“丢”到看不见的屏幕上

settings-trackpad-speed = 触控板速度
    .hint = 平板作为触控板使用时的指针速度
settings-pen-cursor = 笔悬停时显示
    .system = 系统鼠标光标
    .windows-pen = Windows 笔光标
    .hidden = 不显示
    .hint = 笔悬停在平板上方时，电脑上显示的光标
settings-pen-input = 笔输入方式
    .windows-ink = Windows Ink
    .wintab = Wintab
    .hint = 供旧版 Photoshop、SAI 等只支持 Wintab 的软件使用
settings-wintab-not-installed = 还没有安装 { -brand } 的 Wintab 组件。安装需要管理员确认。
settings-wintab-install = 安装 Wintab
settings-wintab-installed = 已安装 { -brand } 的 Wintab 组件。使用 Wintab 时，笔接触屏幕不显示四芒星光标。
settings-wintab-uninstall = 卸载 Wintab
settings-wintab-conflict = 系统里已经有 { $provider } 的 Wintab 驱动。Windows 只能保留一份 Wintab，{ -brand } 不会覆盖它。
settings-wintab-conflict-unknown = 系统里已经有其他 Wintab 驱动。Windows 只能保留一份 Wintab，{ -brand } 不会覆盖它。

settings-shortcut-recall = 召回虚拟屏上的窗口
    .hint = 把虚拟屏上的窗口移到主屏；平板重新连接后自动放回
settings-shortcut-record = 录制
settings-shortcut-recording = 请按下组合键…
settings-shortcut-disabled = 未设置
settings-shortcut-clear = 清除
settings-shortcut-failed = 这个组合键注册失败，可能已被其他软件占用。

settings-language = 语言
settings-language-auto = 跟随系统
settings-auto-start = 开机时自动启动
    .hint = 登录 Windows 后在托盘自动运行
settings-silent-start = 静默启动
    .hint = 打开 { -brand } 时不显示设置窗口，只在托盘运行
settings-version = 版本 { $version }
settings-update-check = 检查更新
settings-update-checking = 正在检查…
settings-update-latest = 已是最新版本
settings-update-available = 有新版本 { $version }
settings-update-failed = 无法连接更新服务器
settings-update-download = 前往下载
notify-update-title = 发现新版本
notify-update-body = { -brand } { $version } 已发布，可在设置中查看更新说明并下载。
tray-menu-update = 有新版本 { $version }…
settings-quit = 退出 { -brand }
    .hint = 关闭后台服务并断开当前副屏
dialog-route-title = { -brand }
dialog-route-main = 平板的 USB 网络共享可能接管电脑上网
dialog-route-prompt = 继续后需要管理员确认。之后电脑上网只走原来的网络。
dialog-continue = 继续
tray-menu-fix-route = 修复网络连接…
