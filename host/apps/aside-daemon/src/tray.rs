//! Notification-area icon, menu, balloon notifications and the PIN dialog, on one Win32 thread.
//! Written against Shell_NotifyIcon directly (no tray crate): small, and balloons are shown by
//! Windows 10/11 as regular notifications.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tokio::sync::{mpsc, oneshot};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::desktop;
use crate::strings as s;
use aside_proto::nvhttp::Approval;
use aside_proto::settings::Hotkey;

const WM_TRAY: u32 = WM_APP + 1;
const WM_CMD: u32 = WM_APP + 2;
const ID_DISCONNECT: usize = 10;
const ID_LOGS: usize = 20;
const ID_RECALL: usize = 30;
const ID_SETTINGS: usize = 40;
const ID_ADD_DEVICE: usize = 41;
const ID_UPDATE: usize = 45;
const ID_FIX_ROUTE: usize = 50;
const ID_DEVICE_BASE: usize = 1000;
const ID_QUIT: usize = 99;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct TrayState {
    /// Names of connected devices.
    pub connected: Vec<String>,
    /// Stream quality reduced (adaptive downgrade, slow link) - yellow.
    pub degraded: bool,
    /// Something is broken (driver missing, session failed) - red.
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct DeviceEntry {
    /// Client certificate (hex) - the device id.
    pub id: String,
    pub name: String,
    pub trusted: bool,
}

pub enum TrayCmd {
    State(TrayState),
    Notify { title: String, body: String },
    /// Reply None = cancelled.
    AskPin { device: String, addr: String, reply: oneshot::Sender<Option<String>> },
    /// An untrusted device wants to connect.
    AskConnect { device: String, addr: String, reply: oneshot::Sender<Approval> },
    Devices(Vec<DeviceEntry>),
    /// A tablet's USB tethering may take the PC's internet traffic (interface index to fix), or
    /// no longer does (None).
    RouteFix(Option<u32>),
    /// Mouse guard and the recall shortcut. Reply: whether the shortcut was registered
    /// (true when it is disabled).
    Apply { mouse_guard: bool, recall: Option<Hotkey>, reply: oneshot::Sender<bool> },
    /// Newer release available (shown in the tray menu), or None when up to date.
    Update(Option<aside_proto::daemon_api::UpdateInfo>),
    Quit,
}

#[derive(Debug)]
pub enum TrayEvent {
    DisconnectAll,
    OpenLogs,
    SetTrusted(String, bool),
    Unpair(String),
    OpenSettings,
    /// Settings app straight into the pairing dialog.
    AddDevice,
    /// Open the GitHub Releases page for the available update.
    OpenUpdate,
    Quit,
}

#[derive(Clone)]
pub struct Tray {
    hwnd: isize,
    queue: Arc<Mutex<VecDeque<TrayCmd>>>,
    /// Last state sent, readable from other threads (settings app: who is connected).
    last_state: Arc<Mutex<TrayState>>,
}

impl Tray {
    pub fn start(events: mpsc::UnboundedSender<TrayEvent>) -> Tray {
        let queue: Arc<Mutex<VecDeque<TrayCmd>>> = Default::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let q = queue.clone();
        std::thread::Builder::new()
            .name("aside-tray".into())
            .spawn(move || run(q, events, tx))
            .expect("tray thread");
        let hwnd = rx.recv().expect("tray window");
        Tray { hwnd, queue, last_state: Default::default() }
    }

    pub fn send(&self, cmd: TrayCmd) {
        if let TrayCmd::State(st) = &cmd {
            *self.last_state.lock().unwrap() = st.clone();
        }
        self.queue.lock().unwrap().push_back(cmd);
        unsafe {
            let _ = PostMessageW(Some(HWND(self.hwnd as _)), WM_CMD, WPARAM(0), LPARAM(0));
        }
    }

    pub fn state(&self) -> TrayState {
        self.last_state.lock().unwrap().clone()
    }

    /// Returns whether the shortcut could be registered.
    pub async fn apply(&self, mouse_guard: bool, recall: Option<Hotkey>) -> bool {
        let (reply, rx) = oneshot::channel();
        self.send(TrayCmd::Apply { mouse_guard, recall, reply });
        rx.await.unwrap_or(false)
    }

    pub async fn ask_pin(&self, device: String, addr: String) -> Option<String> {
        let (reply, rx) = oneshot::channel();
        self.send(TrayCmd::AskPin { device, addr, reply });
        rx.await.ok().flatten()
    }

    pub async fn ask_connect(&self, device: String, addr: String) -> Approval {
        let (reply, rx) = oneshot::channel();
        self.send(TrayCmd::AskConnect { device, addr, reply });
        rx.await.unwrap_or(Approval::Deny)
    }
}

struct Inner {
    hwnd: HWND,
    queue: Arc<Mutex<VecDeque<TrayCmd>>>,
    events: mpsc::UnboundedSender<TrayEvent>,
    state: TrayState,
    icon: HICON,
    taskbar_created: u32,
    /// "Keep the mouse out of the virtual display while disconnected" (default on).
    guard_enabled: bool,
    /// Label of the registered recall shortcut (shown in the menu).
    recall_label: Option<String>,
    vd: Option<desktop::VirtualDisplay>,
    devices: Vec<DeviceEntry>,
    /// Interface index of a tethering adapter that competes for the default route.
    route_fix: Option<u32>,
    /// Interfaces already asked about since start (one dialog per adapter, then the menu).
    route_asked: Vec<u32>,
    /// Available release, shown as an entry in the tray menu.
    update: Option<aside_proto::daemon_api::UpdateInfo>,
}

const HOTKEY_RECALL: i32 = 1;
const TIMER_FULLSCREEN: usize = 1;

/// Mouse guard on iff enabled, nothing connected, and the virtual display exists.
fn apply_guard() {
    INNER.with(|i| {
        let b = i.borrow();
        let Some(inner) = b.as_ref() else { return };
        let on = inner.guard_enabled && inner.state.connected.is_empty();
        desktop::set_mouse_guard(if on { inner.vd.map(|v| v.rect) } else { None });
    });
}

fn refresh_virtual_display() {
    let vd = desktop::find_virtual_display();
    INNER.with(|i| {
        if let Some(inner) = i.borrow_mut().as_mut() {
            if inner.vd != vd {
                match &vd {
                    Some(v) => tracing::info!("virtual display at ({},{}) {}x{}", v.rect.left, v.rect.top, v.rect.right - v.rect.left, v.rect.bottom - v.rect.top),
                    None => tracing::warn!("virtual display not found"),
                }
            }
            inner.vd = vd;
        }
    });
    apply_guard();
}

unsafe fn recall() {
    let vd = INNER.with(|i| i.borrow().as_ref().and_then(|x| x.vd));
    let Some(vd) = vd else {
        notify(&s::s("notify-recall-title"), &s::s("notify-no-virtual-display"));
        return;
    };
    let n = desktop::recall_windows(&vd);
    notify(&s::s("notify-recall-title"), &s::recalled(n));
}

/// (Re)registers the recall shortcut and updates the mouse guard. Returns false if the shortcut
/// could not be registered (taken by another app) - the user is told by a notification.
unsafe fn apply_settings(mouse_guard: bool, recall: Option<Hotkey>) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    let Some(hwnd) = INNER.with(|i| i.borrow().as_ref().map(|x| x.hwnd)) else { return false };
    let _ = UnregisterHotKey(Some(hwnd), HOTKEY_RECALL);
    let mut label = None;
    let mut ok = true;
    if let Some(h) = recall.as_ref() {
        let mut m = MOD_NOREPEAT;
        for (on, f) in [(h.ctrl, MOD_CONTROL), (h.alt, MOD_ALT), (h.shift, MOD_SHIFT), (h.win, MOD_WIN)] {
            if on {
                m |= f;
            }
        }
        match h.vk() {
            Some(vk) if RegisterHotKey(Some(hwnd), HOTKEY_RECALL, m, vk).is_ok() => label = Some(h.label()),
            _ => {
                ok = false;
                tracing::warn!("could not register the recall shortcut {} - already in use?", h.label());
                notify(&s::t("notify-hotkey-failed", &[("hotkey", h.label().into())]), &s::s("notify-hotkey-failed-body"));
            }
        }
    }
    INNER.with(|i| {
        if let Some(inner) = i.borrow_mut().as_mut() {
            inner.guard_enabled = mouse_guard;
            inner.recall_label = label;
        }
    });
    apply_guard();
    ok
}

thread_local! {
    static INNER: RefCell<Option<Inner>> = const { RefCell::new(None) };
}

fn wide<const N: usize>(s: &str) -> [u16; N] {
    let mut out = [0u16; N];
    for (i, c) in s.encode_utf16().take(N - 1).enumerate() {
        out[i] = c;
    }
    out
}

fn nid(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: hwnd, uID: 1, ..Default::default() }
}

fn run(queue: Arc<Mutex<VecDeque<TrayCmd>>>, events: mpsc::UnboundedSender<TrayEvent>, ready: std::sync::mpsc::Sender<isize>) {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: w!("AsideTrayWindow"), ..Default::default() };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE(0), w!("AsideTrayWindow"), w!("Aside"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, Some(hinst.into()), None)
            .expect("tray window");
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        let icon = make_icon(&TrayState::default());
        // Until the daemon applies the settings (right after start).
        let guard_enabled = false;
        INNER.with(|i| {
            *i.borrow_mut() = Some(Inner { hwnd, queue, events, state: TrayState::default(), icon, taskbar_created, guard_enabled, recall_label: None, vd: None, devices: Vec::new(), route_fix: None, route_asked: Vec::new(), update: None });
        });
        add_icon();
        refresh_virtual_display();
        desktop::refresh_fullscreen_state();
        let _ = SetTimer(Some(hwnd), TIMER_FULLSCREEN, 500, None);
        let _ = ready.send(hwnd.0 as isize);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        desktop::set_mouse_guard(None);
        INNER.with(|i| {
            if let Some(inner) = i.borrow_mut().take() {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid(inner.hwnd));
                let _ = DestroyIcon(inner.icon);
            }
        });
    }
}

fn tooltip(st: &TrayState) -> String {
    if let Some(e) = &st.error {
        return format!("Aside - {}: {e}", &s::s("tray-error"));
    }
    match st.connected.len() {
        0 => format!("Aside - {}", &s::s("tray-idle")),
        1 => format!("Aside - {}: {}", &s::s("tray-connected"), st.connected[0]),
        n => format!("Aside - {} ({n}): {}", &s::s("tray-connected"), st.connected.join(", ")),
    }
}

unsafe fn add_icon() {
    INNER.with(|i| {
        let b = i.borrow();
        let Some(inner) = b.as_ref() else { return };
        let mut d = nid(inner.hwnd);
        d.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP;
        d.uCallbackMessage = WM_TRAY;
        d.hIcon = inner.icon;
        d.szTip = wide(&tooltip(&inner.state));
        let _ = Shell_NotifyIconW(NIM_ADD, &d);
        d.Anonymous.uVersion = NOTIFYICON_VERSION_4;
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &d);
    });
}

unsafe fn set_state(st: TrayState) {
    let became_connected = INNER.with(|i| i.borrow().as_ref().map(|x| x.state.connected.is_empty() && !st.connected.is_empty()).unwrap_or(false));
    if became_connected {
        // A tablet is back: put recalled windows back on the virtual display.
        desktop::restore_recalled();
    }
    set_state_inner(st);
    apply_guard();
}

unsafe fn refresh_icon() {
    INNER.with(|i| {
        let mut b = i.borrow_mut();
        let Some(inner) = b.as_mut() else { return };
        let old = inner.icon;
        inner.icon = make_icon(&inner.state);
        let mut d = nid(inner.hwnd);
        d.uFlags = NIF_ICON;
        d.hIcon = inner.icon;
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
        let _ = DestroyIcon(old);
    });
}

unsafe fn set_state_inner(st: TrayState) {
    INNER.with(|i| {
        let mut b = i.borrow_mut();
        let Some(inner) = b.as_mut() else { return };
        if inner.state == st {
            return;
        }
        let old = inner.icon;
        inner.icon = make_icon(&st);
        inner.state = st;
        let mut d = nid(inner.hwnd);
        d.uFlags = NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        d.hIcon = inner.icon;
        d.szTip = wide(&tooltip(&inner.state));
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
        let _ = DestroyIcon(old);
    });
}

/// Puts the tethering adapter behind the PC's own connection (interface metric 9000, kept by
/// Windows for this adapter). Needs an administrator: Windows asks (UAC).
unsafe fn fix_route(if_index: u32) {
    let args = wz(&format!("/c netsh interface ipv4 set interface {if_index} metric=9000 & netsh interface ipv6 set interface {if_index} metric=9000"));
    let r = ShellExecuteW(None, w!("runas"), w!("cmd.exe"), PCWSTR(args.as_ptr()), None, SW_HIDE);
    // > 32: started; otherwise refused at the UAC prompt or failed.
    tracing::info!("route fix for interface {if_index}: ShellExecute returned {}", r.0 as isize);
}

unsafe fn load_app_balloon_icon() -> HICON {
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    LoadImageW(Some(hinst.into()), PCWSTR(1 as *const u16), IMAGE_ICON, 48, 48, LR_DEFAULTCOLOR)
        .ok()
        .map(|h| HICON(h.0))
        .unwrap_or_default()
}

unsafe fn notify(title: &str, body: &str) {
    match crate::toast::show(title, body) {
        Ok(()) => {
            tracing::info!("notification shown (toast): {title} — {body}");
            return;
        }
        Err(e) => {
            tracing::warn!("toast notification failed ({e:#}); falling back to tray balloon");
        }
    }
    INNER.with(|i| {
        let b = i.borrow();
        let Some(inner) = b.as_ref() else { return };
        let balloon = load_app_balloon_icon();
        let mut d = nid(inner.hwnd);
        d.uFlags = NIF_INFO;
        d.szInfoTitle = wide(title);
        d.szInfo = wide(body);
        if !balloon.is_invalid() {
            d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
            d.hBalloonIcon = balloon;
        } else {
            d.dwInfoFlags = NIIF_INFO;
        }
        let ok = Shell_NotifyIconW(NIM_MODIFY, &d).as_bool();
        if !balloon.is_invalid() {
            let _ = DestroyIcon(balloon);
        }
        if ok {
            tracing::info!("notification shown (balloon): {title} — {body}");
        } else {
            tracing::warn!("tray balloon notification failed: {title} — {body}");
        }
    });
}

fn wz(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// "Paired devices" submenu: per device, "trusted" (checkable) and "unpair".
unsafe fn devices_submenu(devices: &[DeviceEntry]) -> Option<HMENU> {
    let sub = CreatePopupMenu().ok()?;
    if devices.is_empty() {
        let t = wz(&s::s("tray-menu-no-devices"));
        let _ = AppendMenuW(sub, MF_STRING | MF_GRAYED, 0, PCWSTR(t.as_ptr()));
        return Some(sub);
    }
    for (i, d) in devices.iter().enumerate() {
        let Ok(dev) = CreatePopupMenu() else { continue };
        let trust = wz(&s::s("tray-menu-trusted"));
        let flags = if d.trusted { MF_STRING | MF_CHECKED } else { MF_STRING | MF_UNCHECKED };
        let _ = AppendMenuW(dev, flags, ID_DEVICE_BASE + 2 * i, PCWSTR(trust.as_ptr()));
        let unpair = wz(&s::s("tray-menu-unpair"));
        let _ = AppendMenuW(dev, MF_STRING, ID_DEVICE_BASE + 2 * i + 1, PCWSTR(unpair.as_ptr()));
        let label = wz(&if d.trusted { d.name.clone() } else { format!("{} ({})", d.name, &s::s("tray-menu-untrusted")) });
        let _ = AppendMenuW(sub, MF_POPUP, dev.0 as usize, PCWSTR(label.as_ptr()));
    }
    Some(sub)
}

unsafe fn show_menu(hwnd: HWND) {
    let (st, events, devices) = INNER.with(|i| {
        let b = i.borrow();
        let inner = b.as_ref().unwrap();
        (inner.state.clone(), inner.events.clone(), inner.devices.clone())
    });
    let Ok(menu) = CreatePopupMenu() else { return };
    let header: Vec<u16> = tooltip(&st).encode_utf16().chain([0]).collect();
    let _ = AppendMenuW(menu, MF_STRING | MF_GRAYED, 1, PCWSTR(header.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let dis: Vec<u16> = s::s("tray-menu-disconnect").encode_utf16().chain([0]).collect();
    let dis_flags = if st.connected.is_empty() { MF_STRING | MF_GRAYED } else { MF_STRING };
    let _ = AppendMenuW(menu, dis_flags, ID_DISCONNECT, PCWSTR(dis.as_ptr()));
    let route_fix = INNER.with(|i| i.borrow().as_ref().and_then(|x| x.route_fix));
    if route_fix.is_some() {
        let t = wz(&s::s("tray-menu-fix-route"));
        let _ = AppendMenuW(menu, MF_STRING, ID_FIX_ROUTE, PCWSTR(t.as_ptr()));
    }
    if let Some(sub) = devices_submenu(&devices) {
        let t = wz(&s::s("tray-menu-devices"));
        let _ = AppendMenuW(menu, MF_POPUP, sub.0 as usize, PCWSTR(t.as_ptr()));
    }
    let recall_label = INNER.with(|i| i.borrow().as_ref().and_then(|x| x.recall_label.clone()));
    let recall_text = wz(&match recall_label {
        Some(k) => format!("{}\t{k}", s::s("tray-menu-recall")),
        None => s::s("tray-menu-recall"),
    });
    let _ = AppendMenuW(menu, MF_STRING, ID_RECALL, PCWSTR(recall_text.as_ptr()));
    let add = wz(&s::s("tray-menu-add-device"));
    let _ = AppendMenuW(menu, MF_STRING, ID_ADD_DEVICE, PCWSTR(add.as_ptr()));
    let update = INNER.with(|i| i.borrow().as_ref().and_then(|x| x.update.clone()));
    if let Some(u) = update {
        let up = wz(&s::t("tray-menu-update", &[("version", u.version.into())]));
        let _ = AppendMenuW(menu, MF_STRING, ID_UPDATE, PCWSTR(up.as_ptr()));
    }
    let settings = wz(&s::s("tray-menu-settings"));
    let _ = AppendMenuW(menu, MF_STRING, ID_SETTINGS, PCWSTR(settings.as_ptr()));
    let logs: Vec<u16> = s::s("tray-menu-logs").encode_utf16().chain([0]).collect();
    let _ = AppendMenuW(menu, MF_STRING, ID_LOGS, PCWSTR(logs.as_ptr()));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
    let quit: Vec<u16> = s::s("tray-menu-quit").encode_utf16().chain([0]).collect();
    let _ = AppendMenuW(menu, MF_STRING, ID_QUIT, PCWSTR(quit.as_ptr()));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    // Required so the menu closes when clicking elsewhere.
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, None, hwnd, None);
    let _ = DestroyMenu(menu);
    if cmd.0 as usize == ID_RECALL {
        recall();
        return;
    }
    if cmd.0 as usize == ID_FIX_ROUTE {
        if let Some(idx) = route_fix {
            fix_route(idx);
        }
        return;
    }
    let c = cmd.0 as usize;
    if c >= ID_DEVICE_BASE && c < ID_DEVICE_BASE + 2 * devices.len() {
        let d = &devices[(c - ID_DEVICE_BASE) / 2];
        if (c - ID_DEVICE_BASE) % 2 == 0 {
            let _ = events.send(TrayEvent::SetTrusted(d.id.clone(), !d.trusted));
        } else {
            let text = wz(&s::confirm_unpair(&d.name));
            let title = wz("Aside");
            if MessageBoxW(Some(hwnd), PCWSTR(text.as_ptr()), PCWSTR(title.as_ptr()), MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2) == IDYES {
                let _ = events.send(TrayEvent::Unpair(d.id.clone()));
            }
        }
        return;
    }
    let ev = match cmd.0 as usize {
        ID_DISCONNECT => Some(TrayEvent::DisconnectAll),
        ID_LOGS => Some(TrayEvent::OpenLogs),
        ID_SETTINGS => Some(TrayEvent::OpenSettings),
        ID_ADD_DEVICE => Some(TrayEvent::AddDevice),
        ID_UPDATE => Some(TrayEvent::OpenUpdate),
        ID_QUIT => Some(TrayEvent::Quit),
        _ => None,
    };
    if let Some(ev) = ev {
        let _ = events.send(ev);
    }
}

unsafe fn drain_commands() {
    loop {
        let cmd = INNER.with(|i| i.borrow().as_ref().and_then(|inner| inner.queue.lock().unwrap().pop_front()));
        let Some(cmd) = cmd else { break };
        match cmd {
            TrayCmd::State(st) => set_state(st),
            TrayCmd::Notify { title, body } => notify(&title, &body),
            TrayCmd::RouteFix(v) => {
                // First time for this adapter: explain, then Windows asks for an administrator.
                // "Cancel" (or a refused UAC prompt) leaves the fix in the tray menu.
                let ask = INNER.with(|i| {
                    let mut b = i.borrow_mut();
                    let Some(x) = b.as_mut() else { return None };
                    x.route_fix = v;
                    let idx = v?;
                    if x.route_asked.contains(&idx) {
                        return None;
                    }
                    x.route_asked.push(idx);
                    Some(idx)
                });
                if let Some(idx) = ask {
                    if route_dialog() {
                        fix_route(idx);
                    }
                }
            }
            TrayCmd::AskPin { device, addr, reply } => {
                let pin = ask_pin_dialog(&device, &addr);
                let _ = reply.send(pin);
            }
            TrayCmd::AskConnect { device, addr, reply } => {
                let d = ask_connect_dialog(&device, &addr);
                let _ = reply.send(d);
            }
            TrayCmd::Devices(list) => INNER.with(|i| {
                if let Some(inner) = i.borrow_mut().as_mut() {
                    inner.devices = list;
                }
            }),
            TrayCmd::Apply { mouse_guard, recall, reply } => {
                let ok = apply_settings(mouse_guard, recall);
                let _ = reply.send(ok);
            }
            TrayCmd::Update(u) => INNER.with(|i| {
                if let Some(inner) = i.borrow_mut().as_mut() {
                    inner.update = u;
                }
            }),
            TrayCmd::Quit => PostQuitMessage(0),
        }
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let taskbar_created = INNER.with(|i| i.borrow().as_ref().map(|x| x.taskbar_created).unwrap_or(0));
        if msg == taskbar_created && msg != 0 {
            // Explorer restarted: put the icon back.
            add_icon();
            return LRESULT(0);
        }
        match msg {
            WM_TRAY => {
                // NOTIFYICON_VERSION_4: LOWORD(lParam) is the event.
                let ev = (lp.0 & 0xFFFF) as u32;
                // Double-click (or Enter on the focused icon) opens settings; right-click is the menu.
                const NIN_KEYSELECT: u32 = NIN_SELECT | 1; // NINF_KEY
                if ev == WM_LBUTTONDBLCLK || ev == NIN_KEYSELECT {
                    INNER.with(|i| {
                        if let Some(x) = i.borrow().as_ref() {
                            let _ = x.events.send(TrayEvent::OpenSettings);
                        }
                    });
                } else if ev == WM_CONTEXTMENU {
                    show_menu(hwnd);
                }
                LRESULT(0)
            }
            WM_CMD => {
                drain_commands();
                LRESULT(0)
            }
            WM_HOTKEY if wp.0 as i32 == HOTKEY_RECALL => {
                recall();
                LRESULT(0)
            }
            WM_DISPLAYCHANGE => {
                refresh_virtual_display();
                refresh_icon();
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_SETTINGCHANGE => {
                // System taskbar light/dark theme or DPI metric changed.
                refresh_icon();
                DefWindowProcW(hwnd, msg, wp, lp)
            }
            WM_TIMER if wp.0 == TIMER_FULLSCREEN => {
                desktop::refresh_fullscreen_state();
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

// Icon drawing (Concept A side-by-side dual screens, high-DPI & light/dark taskbar aware)

fn taskbar_is_light() -> bool {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let mut val = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            w!("SystemUsesLightTheme"),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut val as *mut u32 as *mut _),
            Some(&mut size),
        )
    };
    ok.is_ok() && val != 0
}

fn tray_icon_size() -> usize {
    let sm = unsafe { GetSystemMetrics(SM_CXSMICON) };
    sm.clamp(16, 64) as usize
}

/// Signed distance to a rounded rectangle in 24x24 design coordinates (negative = inside).
fn sd_rrect(px: f32, py: f32, x0: f32, y0: f32, w: f32, h: f32, r: f32) -> f32 {
    let (cx, cy) = (x0 + w * 0.5, y0 + h * 0.5);
    let (bx, by) = (w * 0.5 - r, h * 0.5 - r);
    let qx = (px - cx).abs() - bx;
    let qy = (py - cy).abs() - by;
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

fn blend_premul_bgra(px: &mut [u8], i: usize, r: u8, g: u8, b: u8, a: f32) {
    if a <= 0.0 {
        return;
    }
    let inv = 1.0 - a;
    let db = px[i] as f32 / 255.0;
    let dg = px[i + 1] as f32 / 255.0;
    let dr = px[i + 2] as f32 / 255.0;
    let da = px[i + 3] as f32 / 255.0;
    px[i] = ((b as f32 / 255.0 * a + db * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
    px[i + 1] = ((g as f32 / 255.0 * a + dg * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
    px[i + 2] = ((r as f32 / 255.0 * a + dr * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
    px[i + 3] = ((a + da * inv).clamp(0.0, 1.0) * 255.0).round() as u8;
}

/// `size x size` premultiplied BGRA tray icon: Concept A side-by-side displays (status only;
/// device names and count are shown in the tray tooltip).
/// - Idle: outlined pair matching light/dark taskbar.
/// - Connected (1+): secondary display filled Aside green (or amber when degraded).
/// - Error: red status dot in the bottom-right corner.
pub fn icon_pixels(st: &TrayState, size: usize, light_taskbar: bool) -> Vec<u8> {
    let mut px = vec![0u8; size * size * 4];
    let scale = size as f32 / 24.0;

    let fg = if light_taskbar { (0x1Eu8, 0x23u8, 0x28u8) } else { (0xF2u8, 0xF4u8, 0xF6u8) };
    let green = if light_taskbar { (0x2Eu8, 0xA0u8, 0x62u8) } else { (0x53u8, 0xC9u8, 0x8Au8) };
    let amber = if light_taskbar { (0xD2u8, 0x99u8, 0x22u8) } else { (0xF0u8, 0xB4u8, 0x29u8) };
    let red = (0xE5u8, 0x48u8, 0x4Du8);

    let has_err = st.error.is_some();
    let connected = !st.connected.is_empty();
    let active_color = if st.degraded { amber } else { green };
    let sub_filled = !has_err && connected;
    let sub_color = if sub_filled { active_color } else { fg };

    // Half stroke width in 24x24 design units (slightly beefed up at 16px for crispness).
    let half_sw = if size <= 18 { 1.05f32 } else { 0.95f32 };
    let dot_center = (18.6f32, 18.4f32);
    let dot_cut_r = 4.8f32;
    let dot_r = 3.7f32;

    // 4x4 supersampling for crisp edges at 16 / 24 / 32 / 40 px.
    const SUB: usize = 4;
    let inv_n = 1.0 / (SUB * SUB) as f32;

    for y in 0..size {
        for x in 0..size {
            let mut main_cov = 0.0f32;
            let mut sub_cov = 0.0f32;
            let mut cut_cov = 0.0f32;
            let mut dot_cov = 0.0f32;

            for sy in 0..SUB {
                let vy = (y as f32 + (sy as f32 + 0.5) / SUB as f32) / scale;
                for sx in 0..SUB {
                    let vx = (x as f32 + (sx as f32 + 0.5) / SUB as f32) / scale;

                    // Left primary display outline: (2.0, 4.5) 11.5 x 13.5, rx 2.2
                    let dm = sd_rrect(vx, vy, 2.0, 4.5, 11.5, 13.5, 2.2);
                    if dm.abs() <= half_sw {
                        main_cov += inv_n;
                    }

                    // Right secondary display: (16.0, 7.5) 6.0 x 10.5, rx 1.8
                    let ds = sd_rrect(vx, vy, 16.0, 7.5, 6.0, 10.5, 1.8);
                    if (sub_filled && ds <= half_sw) || (!sub_filled && ds.abs() <= half_sw) {
                        sub_cov += inv_n;
                    }

                    if has_err {
                        let db = (vx - dot_center.0).hypot(vy - dot_center.1);
                        if db <= dot_cut_r {
                            cut_cov += inv_n;
                        }
                        if db <= dot_r {
                            dot_cov += inv_n;
                        }
                    }
                }
            }

            let idx = (y * size + x) * 4;
            let keep = (1.0 - cut_cov).clamp(0.0, 1.0);
            if main_cov * keep > 0.0 {
                blend_premul_bgra(&mut px, idx, fg.0, fg.1, fg.2, main_cov * keep);
            }
            if sub_cov * keep > 0.0 {
                blend_premul_bgra(&mut px, idx, sub_color.0, sub_color.1, sub_color.2, sub_cov * keep);
            }
            if dot_cov > 0.0 {
                blend_premul_bgra(&mut px, idx, red.0, red.1, red.2, dot_cov);
            }
        }
    }
    px
}

unsafe fn make_icon(st: &TrayState) -> HICON {
    let size = tray_icon_size();
    let px = icon_pixels(st, size, taskbar_is_light());
    let color = CreateBitmap(size as i32, size as i32, 1, 32, Some(px.as_ptr() as *const _));
    // Monochrome mask rows are WORD-aligned (2-byte multiples).
    let mask_stride = (size + 15) / 16 * 2;
    let mask_bits = vec![0u8; mask_stride * size];
    let mask = CreateBitmap(size as i32, size as i32, 1, 1, Some(mask_bits.as_ptr() as *const _));
    let info = ICONINFO { fIcon: true.into(), xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
    let icon = CreateIconIndirect(&info).unwrap_or_default();
    let _ = DeleteObject(color.into());
    let _ = DeleteObject(mask.into());
    icon
}

// PIN dialog (modal, on the tray thread)

thread_local! {
    static PIN_DONE: Cell<bool> = const { Cell::new(false) };
    static PIN_RESULT: RefCell<Option<String>> = const { RefCell::new(None) };
    static PIN_EDIT: Cell<isize> = const { Cell::new(0) };
}

const IDOK_: usize = 1;
const IDCANCEL_: usize = 2;

extern "system" fn pin_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            WM_COMMAND => {
                match wp.0 & 0xFFFF {
                    IDOK_ => {
                        let edit = HWND(PIN_EDIT.with(|e| e.get()) as _);
                        let mut buf = [0u16; 16];
                        let n = GetWindowTextW(edit, &mut buf);
                        let pin = String::from_utf16_lossy(&buf[..n as usize]);
                        if pin.len() == 4 {
                            PIN_RESULT.with(|r| *r.borrow_mut() = Some(pin));
                            let _ = DestroyWindow(hwnd);
                        } else {
                            let _ = SetFocus(Some(edit));
                        }
                    }
                    IDCANCEL_ => {
                        let _ = DestroyWindow(hwnd);
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(hwnd);
                LRESULT(0)
            }
            WM_DESTROY => {
                PIN_DONE.with(|d| d.set(true));
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

unsafe fn ask_pin_dialog(device: &str, addr: &str) -> Option<String> {
    let hinst = GetModuleHandleW(None).unwrap();
    let class = WNDCLASSW {
        lpfnWndProc: Some(pin_wndproc),
        hInstance: hinst.into(),
        hIcon: LoadIconW(Some(hinst.into()), PCWSTR(1 as *const u16)).unwrap_or_default(),
        lpszClassName: w!("AsidePinDialog"),
        hbrBackground: GetSysColorBrush(COLOR_WINDOW),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        ..Default::default()
    };
    RegisterClassW(&class); // fails harmlessly if already registered

    let dpi = GetDpiForSystem() as i32;
    let sc = |v: i32| v * dpi / 96;
    let (w, h) = (sc(380), sc(190));
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let title: Vec<u16> = s::s("dialog-pin-title").encode_utf16().chain([0]).collect();
    let Ok(dlg) = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_DLGMODALFRAME,
        w!("AsidePinDialog"),
        PCWSTR(title.as_ptr()),
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        (sw - w) / 2,
        (sh - h) / 2,
        w,
        h,
        None,
        None,
        Some(hinst.into()),
        None,
    ) else {
        return None;
    };
    let font = CreateFontW(-(10 * dpi / 72), 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH.0 as u32, w!("Microsoft YaHei UI"));
    let big = CreateFontW(-(16 * dpi / 72), 0, 0, 0, FW_SEMIBOLD.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH.0 as u32, w!("Segoe UI"));
    let child = |class: PCWSTR, text: &str, style: WINDOW_STYLE, x: i32, y: i32, cw: i32, ch: i32, id: usize, f: HFONT| -> HWND {
        let t: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let hw = CreateWindowExW(WINDOW_EX_STYLE(0), class, PCWSTR(t.as_ptr()), WS_CHILD | WS_VISIBLE | style, sc(x), sc(y), sc(cw), sc(ch), Some(dlg), Some(HMENU(id as _)), Some(hinst.into()), None)
            .unwrap_or_default();
        SendMessageW(hw, WM_SETFONT, Some(WPARAM(f.0 as usize)), Some(LPARAM(1)));
        hw
    };
    child(w!("STATIC"), &s::pin_prompt(device, addr), WINDOW_STYLE(0), 16, 12, 348, 44, 0, font);
    let edit = child(w!("EDIT"), "", WS_BORDER | WS_TABSTOP | WINDOW_STYLE((ES_NUMBER | ES_CENTER) as u32), 130, 62, 120, 40, 100, big);
    SendMessageW(edit, 0x00C5 /* EM_LIMITTEXT */, Some(WPARAM(4)), Some(LPARAM(0)));
    child(w!("BUTTON"), &s::s("dialog-pin-ok"), WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32), 176, 116, 90, 30, IDOK_, font);
    child(w!("BUTTON"), &s::s("dialog-cancel"), WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32), 274, 116, 90, 30, IDCANCEL_, font);
    PIN_EDIT.with(|e| e.set(edit.0 as isize));
    PIN_DONE.with(|d| d.set(false));
    PIN_RESULT.with(|r| *r.borrow_mut() = None);

    let _ = ShowWindow(dlg, SW_SHOW);
    let _ = SetForegroundWindow(dlg);
    let _ = SetFocus(Some(edit));


    // Modal loop; IsDialogMessage gives Enter = default button, Esc = cancel, Tab navigation.
    let mut msg = MSG::default();
    while !PIN_DONE.with(|d| d.get()) && GetMessageW(&mut msg, None, 0, 0).as_bool() {
        if !IsDialogMessageW(dlg, &msg).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let _ = DeleteObject(font.into());
    let _ = DeleteObject(big.into());
    PIN_RESULT.with(|r| r.borrow_mut().take())
}

// Connection approval dialog (untrusted device). Auto-denies after CONNECT_TIMEOUT.

const CONNECT_TIMEOUT_MS: u32 = 30_000;
const ID_ALLOW_ONCE: usize = 10;
const ID_ALLOW_TRUST: usize = 11;
const ID_DENY: usize = IDCANCEL_; // Esc / close = deny
const TIMER_CONNECT: usize = 7;

thread_local! {
    static CONNECT_DONE: Cell<bool> = const { Cell::new(false) };
    static CONNECT_RESULT: Cell<u8> = const { Cell::new(0) };
}

extern "system" fn connect_wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        let finish = |r: u8| {
            CONNECT_RESULT.with(|c| c.set(r));
            let _ = DestroyWindow(hwnd);
        };
        match msg {
            WM_COMMAND => {
                match wp.0 & 0xFFFF {
                    ID_ALLOW_ONCE => finish(1),
                    ID_ALLOW_TRUST => finish(2),
                    ID_DENY => finish(0),
                    _ => {}
                }
                LRESULT(0)
            }
            WM_TIMER if wp.0 == TIMER_CONNECT => {
                tracing::info!("connection request timed out - denied");
                finish(0);
                LRESULT(0)
            }
            WM_CLOSE => {
                finish(0);
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = KillTimer(Some(hwnd), TIMER_CONNECT);
                CONNECT_DONE.with(|d| d.set(true));
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
}

/// "USB tethering may take over this PC's internet; an administrator prompt follows." A
/// standard Windows task dialog, with the administrator shield on "Continue".
/// True = Continue.
unsafe fn route_dialog() -> bool {
    use windows::Win32::UI::Controls::*;
    const ID_CONTINUE: i32 = 100;
    unsafe extern "system" fn callback(hwnd: HWND, msg: TASKDIALOG_NOTIFICATIONS, _wp: WPARAM, _lp: LPARAM, _data: isize) -> windows::core::HRESULT {
        if msg == TDN_CREATED {
            SendMessageW(hwnd, TDM_SET_BUTTON_ELEVATION_REQUIRED_STATE.0 as u32, Some(WPARAM(ID_CONTINUE as usize)), Some(LPARAM(1)));
            let _ = SetForegroundWindow(hwnd);
        }
        windows::core::HRESULT(0)
    }
    let title = wz(&s::s("dialog-route-title"));
    let main = wz(&s::s("dialog-route-main"));
    let body = wz(&s::s("dialog-route-prompt"));
    let cont = wz(&s::s("dialog-continue"));
    let cancel = wz(&s::s("dialog-cancel"));
    let buttons = [
        TASKDIALOG_BUTTON { nButtonID: ID_CONTINUE, pszButtonText: PCWSTR(cont.as_ptr()) },
        TASKDIALOG_BUTTON { nButtonID: IDCANCEL.0, pszButtonText: PCWSTR(cancel.as_ptr()) },
    ];
    let cfg = TASKDIALOGCONFIG {
        cbSize: std::mem::size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION,
        pszWindowTitle: PCWSTR(title.as_ptr()),
        pszMainInstruction: PCWSTR(main.as_ptr()),
        pszContent: PCWSTR(body.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: ID_CONTINUE,
        pfCallback: Some(callback),
        ..Default::default()
    };
    let mut pressed = 0i32;
    match TaskDialogIndirect(&cfg, Some(&mut pressed), None, None) {
        Ok(()) => pressed == ID_CONTINUE,
        Err(e) => {
            tracing::warn!("network settings dialog failed: {e}");
            false
        }
    }
}

unsafe fn ask_connect_dialog(device: &str, addr: &str) -> Approval {
    let hinst = GetModuleHandleW(None).unwrap();
    let class = WNDCLASSW {
        lpfnWndProc: Some(connect_wndproc),
        hInstance: hinst.into(),
        hIcon: LoadIconW(Some(hinst.into()), PCWSTR(1 as *const u16)).unwrap_or_default(),
        lpszClassName: w!("AsideConnectDialog"),
        hbrBackground: GetSysColorBrush(COLOR_WINDOW),
        hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
        ..Default::default()
    };
    RegisterClassW(&class);

    let dpi = GetDpiForSystem() as i32;
    let sc = |v: i32| v * dpi / 96;
    let (w, h) = (sc(440), sc(180));
    let (sw, sh) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let title = wz(&s::s("dialog-connect-title"));
    let Ok(dlg) = CreateWindowExW(
        WS_EX_TOPMOST | WS_EX_DLGMODALFRAME,
        w!("AsideConnectDialog"),
        PCWSTR(title.as_ptr()),
        WS_POPUP | WS_CAPTION | WS_SYSMENU,
        (sw - w) / 2,
        (sh - h) / 2,
        w,
        h,
        None,
        None,
        Some(hinst.into()),
        None,
    ) else {
        return Approval::Deny;
    };
    let font = CreateFontW(-(10 * dpi / 72), 0, 0, 0, FW_NORMAL.0 as i32, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, DEFAULT_PITCH.0 as u32, w!("Microsoft YaHei UI"));
    let child = |class: PCWSTR, text: &str, style: WINDOW_STYLE, x: i32, y: i32, cw: i32, ch: i32, id: usize| -> HWND {
        let t = wz(text);
        let hw = CreateWindowExW(WINDOW_EX_STYLE(0), class, PCWSTR(t.as_ptr()), WS_CHILD | WS_VISIBLE | style, sc(x), sc(y), sc(cw), sc(ch), Some(dlg), Some(HMENU(id as _)), Some(hinst.into()), None)
            .unwrap_or_default();
        SendMessageW(hw, WM_SETFONT, Some(WPARAM(font.0 as usize)), Some(LPARAM(1)));
        hw
    };
    child(w!("STATIC"), &s::connect_prompt(device, addr, CONNECT_TIMEOUT_MS / 1000), WINDOW_STYLE(0), 16, 14, 408, 64, 0);
    let once = child(w!("BUTTON"), &s::s("dialog-allow-once"), WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32), 16, 96, 128, 32, ID_ALLOW_ONCE);
    child(w!("BUTTON"), &s::s("dialog-allow-trust"), WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32), 152, 96, 160, 32, ID_ALLOW_TRUST);
    child(w!("BUTTON"), &s::s("dialog-deny"), WS_TABSTOP | WINDOW_STYLE(BS_PUSHBUTTON as u32), 320, 96, 104, 32, ID_DENY);
    CONNECT_DONE.with(|d| d.set(false));
    CONNECT_RESULT.with(|c| c.set(0));
    let _ = SetTimer(Some(dlg), TIMER_CONNECT, CONNECT_TIMEOUT_MS, None);

    let _ = ShowWindow(dlg, SW_SHOW);
    let _ = SetForegroundWindow(dlg);
    let _ = SetFocus(Some(once));

    let mut msg = MSG::default();
    while !CONNECT_DONE.with(|d| d.get()) && GetMessageW(&mut msg, None, 0, 0).as_bool() {
        if !IsDialogMessageW(dlg, &msg).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
    let _ = DeleteObject(font.into());
    match CONNECT_RESULT.with(|c| c.get()) {
        1 => Approval::AllowOnce,
        2 => Approval::AllowAndTrust,
        _ => Approval::Deny,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_colours_and_states() {
        // Dark taskbar, 32px
        let idle = icon_pixels(&TrayState::default(), 32, false);
        assert_eq!(idle[3], 0, "top-left corner stays transparent");
        // Centre of secondary screen (19, 12.75 in 24px space -> ~25, 17 in 32px) is hollow when idle
        let sub_c = (17 * 32 + 25) * 4;
        assert_eq!(idle[sub_c + 3], 0);

        // Connected: secondary display filled bright Aside green (#53C98A -> BGRA 0x8A, 0xC9, 0x53, 0xFF)
        let one = icon_pixels(&TrayState { connected: vec!["tab".into()], ..Default::default() }, 32, false);
        assert_eq!(&one[sub_c..sub_c + 4], &[0x8A, 0xC9, 0x53, 0xFF]);

        // Light taskbar connected: deeper Aside green (#2EA062 -> BGRA 0x62, 0xA0, 0x2E, 0xFF)
        let one_light = icon_pixels(&TrayState { connected: vec!["tab".into()], ..Default::default() }, 32, true);
        assert_eq!(&one_light[sub_c..sub_c + 4], &[0x62, 0xA0, 0x2E, 0xFF]);

        // Multi-device uses the same clean connected icon (count lives in the tooltip)
        let two = icon_pixels(&TrayState { connected: vec!["a".into(), "b".into()], ..Default::default() }, 32, false);
        assert_eq!(two, one);
        let tip = tooltip(&TrayState { connected: vec!["a".into(), "b".into()], ..Default::default() });
        assert!(tip.contains("(2)") && tip.contains("a, b"), "tooltip shows count and names: {tip}");

        // Degraded: amber secondary screen (#F0B429 -> BGRA 0x29, 0xB4, 0xF0, 0xFF)
        let deg = icon_pixels(&TrayState { connected: vec!["tab".into()], degraded: true, ..Default::default() }, 32, false);
        assert_eq!(&deg[sub_c..sub_c + 4], &[0x29, 0xB4, 0xF0, 0xFF]);

        // Error: red dot (#E5484D -> BGRA 0x4D, 0x48, 0xE5) in bottom-right corner
        let err = icon_pixels(&TrayState { error: Some("x".into()), ..Default::default() }, 32, false);
        let dot = (25 * 32 + 25) * 4;
        assert_eq!(&err[dot..dot + 3], &[0x4D, 0x48, 0xE5]);
    }
}
