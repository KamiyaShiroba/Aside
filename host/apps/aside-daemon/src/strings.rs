//! User-facing text. Kept in one place so M2.6 can swap in a real i18n layer (zh-CN first).

pub const IDLE: &str = "空闲";
pub const CONNECTED: &str = "已连接";
pub const ERROR: &str = "出错";

pub const MENU_DISCONNECT: &str = "断开所有连接";
pub const MENU_LOGS: &str = "打开日志文件夹";
pub const MENU_RECALL: &str = "召回虚拟屏上的窗口\tCtrl+Alt+Shift+A";

pub const RECALL_TITLE: &str = "召回窗口";
pub const NO_VIRTUAL_DISPLAY: &str = "没有找到虚拟屏。";

pub fn recalled(n: usize) -> String {
    if n == 0 {
        "虚拟屏上没有窗口。".into()
    } else {
        format!("已把 {n} 个窗口移到主屏。平板重新连接后会自动放回原处。")
    }
}

pub const NOTIFY_MODE_ADDED: &str = "已添加虚拟屏分辨率";

pub fn mode_added(w: u32, h: u32, hz: u32) -> String {
    format!("{w}×{h} @ {hz} Hz 已加入虚拟屏的可选分辨率，可以在 Windows 显示设置里切换。")
}
pub const MENU_QUIT: &str = "退出 Aside";

pub const NOTIFY_CONNECTED: &str = "平板已连接";
pub const NOTIFY_DISCONNECTED: &str = "平板已断开";
pub const NOTIFY_SESSION_FAILED: &str = "无法开始串流";

pub const PIN_TITLE: &str = "Aside - 配对请求";
pub const PIN_OK: &str = "配对";
pub const PIN_CANCEL: &str = "取消";

pub fn pin_prompt(device: &str, addr: &str) -> String {
    format!("设备“{device}”（{addr}）请求配对。\n请输入平板上显示的 4 位 PIN：")
}

pub const MENU_DEVICES: &str = "已配对的设备";
pub const MENU_TRUSTED: &str = "信任此设备（连接时不再询问）";
pub const MENU_UNPAIR: &str = "取消配对…";
pub const NO_DEVICES: &str = "（还没有已配对的设备）";
pub const UNTRUSTED: &str = "未信任";

pub fn confirm_unpair(name: &str) -> String {
    format!("确定要取消与“{name}”的配对吗？\n\n取消后，这台设备需要重新输入 PIN 配对才能再连接。")
}

pub const CONNECT_TITLE: &str = "Aside - 连接请求";
pub const ALLOW_ONCE: &str = "允许这一次";
pub const ALLOW_TRUST: &str = "允许并信任此设备";
pub const DENY: &str = "拒绝";

pub fn connect_prompt(device: &str, addr: &str, timeout_s: u32) -> String {
    format!("未信任的设备“{device}”（{addr}）请求连接。\n是否允许它使用这台电脑的副屏？{timeout_s} 秒内不处理将自动拒绝。")
}

pub const NOTIFY_TRUST_CHANGED: &str = "设备信任已更新";
pub const NOTIFY_UNPAIRED: &str = "已取消配对";

pub const ALREADY_RUNNING: &str = "Aside 已经在运行（见任务栏通知区域的图标）。";
