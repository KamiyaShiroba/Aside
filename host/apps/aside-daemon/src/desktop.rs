//! Desktop helpers around the virtual display: find it, keep the mouse out of it while no tablet
//! is connected, and temporarily "recall" windows from it to the primary monitor.
//!
//! The low-level mouse hook (design §4.3 / §10.8) is only installed while no tablet is connected,
//! and is skipped while a full-screen / presentation app is in the foreground.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::*;

/// Adapter description of the VDD virtual display.
pub const VDD_ADAPTER: &str = "Virtual Display Driver";

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VirtualDisplay {
    pub monitor: isize,
    pub rect: RECT,
}

fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

/// GDI device name (\\.\DISPLAYn) of the active virtual display, if any.
fn vdd_device_name() -> Option<String> {
    let needle = VDD_ADAPTER.to_lowercase();
    let mut i = 0;
    loop {
        let mut dd = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        if !unsafe { EnumDisplayDevicesW(windows::core::PCWSTR::null(), i, &mut dd, 0) }.as_bool() {
            return None;
        }
        if dd.StateFlags.0 & DISPLAY_DEVICE_ACTIVE.0 != 0 && wide_to_string(&dd.DeviceString).to_lowercase().contains(&needle) {
            return Some(wide_to_string(&dd.DeviceName));
        }
        i += 1;
    }
}

/// The virtual display's monitor and desktop rectangle (physical pixels; process is DPI aware).
pub fn find_virtual_display() -> Option<VirtualDisplay> {
    let name = vdd_device_name()?;
    struct Ctx {
        name: String,
        found: Option<VirtualDisplay>,
    }
    unsafe extern "system" fn cb(hmon: HMONITOR, _: HDC, _: *mut RECT, lp: LPARAM) -> BOOL {
        let ctx = unsafe { &mut *(lp.0 as *mut Ctx) };
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(hmon, &mut mi.monitorInfo) }.as_bool() && wide_to_string(&mi.szDevice).eq_ignore_ascii_case(&ctx.name) {
            ctx.found = Some(VirtualDisplay { monitor: hmon.0 as isize, rect: mi.monitorInfo.rcMonitor });
            return false.into();
        }
        true.into()
    }
    let mut ctx = Ctx { name, found: None };
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut ctx as *mut Ctx as isize));
    }
    ctx.found
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

// Mouse guard

static GUARD_ON: AtomicBool = AtomicBool::new(false);
static FULLSCREEN: AtomicBool = AtomicBool::new(false);
static R_L: AtomicI32 = AtomicI32::new(0);
static R_T: AtomicI32 = AtomicI32::new(0);
static R_R: AtomicI32 = AtomicI32::new(0);
static R_B: AtomicI32 = AtomicI32::new(0);
static LAST_X: AtomicI32 = AtomicI32::new(i32::MIN);
static LAST_Y: AtomicI32 = AtomicI32::new(i32::MIN);

thread_local! {
    static HOOK: RefCell<Option<HHOOK>> = const { RefCell::new(None) };
}

fn guard_rect() -> RECT {
    RECT { left: R_L.load(Ordering::Relaxed), top: R_T.load(Ordering::Relaxed), right: R_R.load(Ordering::Relaxed), bottom: R_B.load(Ordering::Relaxed) }
}

unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && wp.0 as u32 == WM_MOUSEMOVE && GUARD_ON.load(Ordering::Relaxed) && !FULLSCREEN.load(Ordering::Relaxed) {
        let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        let (x, y) = (info.pt.x, info.pt.y);
        let r = guard_rect();
        let (lx, ly) = (LAST_X.load(Ordering::Relaxed), LAST_Y.load(Ordering::Relaxed));
        let last_known = lx != i32::MIN;
        if inside(&r, x, y) && last_known && !inside(&r, lx, ly) {
            // Entering the virtual display: stop at the last point before its edge.
            let (mut ox, mut oy, mut ix, mut iy) = (lx as f64, ly as f64, x as f64, y as f64);
            for _ in 0..24 {
                let (mx, my) = ((ox + ix) / 2.0, (oy + iy) / 2.0);
                if inside(&r, mx.floor() as i32, my.floor() as i32) {
                    (ix, iy) = (mx, my);
                } else {
                    (ox, oy) = (mx, my);
                }
            }
            let (sx, sy) = (ox.floor() as i32, oy.floor() as i32);
            LAST_X.store(sx, Ordering::Relaxed);
            LAST_Y.store(sy, Ordering::Relaxed);
            unsafe {
                let _ = SetCursorPos(sx, sy);
            }
            return LRESULT(1);
        }
        // Outside, or already inside (let the cursor leave freely).
        LAST_X.store(x, Ordering::Relaxed);
        LAST_Y.store(y, Ordering::Relaxed);
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// Enables or disables the guard (call on the thread that runs the message loop).
pub fn set_mouse_guard(rect: Option<RECT>) {
    match rect {
        Some(r) => {
            R_L.store(r.left, Ordering::Relaxed);
            R_T.store(r.top, Ordering::Relaxed);
            R_R.store(r.right, Ordering::Relaxed);
            R_B.store(r.bottom, Ordering::Relaxed);
            let mut p = POINT::default();
            unsafe {
                let _ = GetCursorPos(&mut p);
            }
            LAST_X.store(p.x, Ordering::Relaxed);
            LAST_Y.store(p.y, Ordering::Relaxed);
            GUARD_ON.store(true, Ordering::Relaxed);
            HOOK.with(|h| {
                if h.borrow().is_none() {
                    match unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0) } {
                        Ok(hook) => {
                            *h.borrow_mut() = Some(hook);
                            tracing::info!("mouse guard on (virtual display {}x{} at {},{})", r.right - r.left, r.bottom - r.top, r.left, r.top);
                        }
                        Err(e) => tracing::warn!("mouse guard: could not install hook: {e}"),
                    }
                }
            });
        }
        None => {
            GUARD_ON.store(false, Ordering::Relaxed);
            HOOK.with(|h| {
                if let Some(hook) = h.borrow_mut().take() {
                    unsafe {
                        let _ = UnhookWindowsHookEx(hook);
                    }
                    tracing::info!("mouse guard off");
                }
            });
        }
    }
}

/// Re-checks whether a full-screen / presentation app is in front (guard pauses then).
pub fn refresh_fullscreen_state() {
    let fs = match unsafe { SHQueryUserNotificationState() } {
        Ok(s) => s == QUNS_RUNNING_D3D_FULL_SCREEN || s == QUNS_BUSY || s == QUNS_PRESENTATION_MODE,
        Err(_) => false,
    };
    FULLSCREEN.store(fs, Ordering::Relaxed);
}

// Recall windows

thread_local! {
    /// Windows moved off the virtual display, with their original placement.
    static RECALLED: RefCell<Vec<(isize, WINDOWPLACEMENT)>> = const { RefCell::new(Vec::new()) };
}

fn is_app_window(hwnd: HWND) -> bool {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() {
            return false;
        }
        if GetWindow(hwnd, GW_OWNER).map(|o| !o.is_invalid()).unwrap_or(false) {
            return false;
        }
        let ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        ex & WS_EX_TOOLWINDOW.0 == 0
    }
}

/// Moves every app window on the virtual display to the primary monitor (temporarily).
/// Returns how many windows were moved.
pub fn recall_windows(vd: &VirtualDisplay) -> usize {
    unsafe extern "system" fn collect(hwnd: HWND, lp: LPARAM) -> BOOL {
        let (mon, out) = unsafe { &mut *(lp.0 as *mut (isize, Vec<HWND>)) };
        if is_app_window(hwnd) && unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL) }.0 as isize == *mon {
            out.push(hwnd);
        }
        true.into()
    }
    let mut ctx: (isize, Vec<HWND>) = (vd.monitor, Vec::new());
    unsafe {
        let _ = EnumWindows(Some(collect), LPARAM(&mut ctx as *mut _ as isize));
    }
    let primary = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(primary, &mut mi);
    }
    let work = mi.rcWork;
    let (ww, wh) = (work.right - work.left, work.bottom - work.top);
    let (vw, vh) = ((vd.rect.right - vd.rect.left).max(1), (vd.rect.bottom - vd.rect.top).max(1));
    for &hwnd in &ctx.1 {
        unsafe {
            let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if GetWindowPlacement(hwnd, &mut wp).is_err() {
                continue;
            }
            RECALLED.with(|r| {
                let mut r = r.borrow_mut();
                if !r.iter().any(|(h, _)| *h == hwnd.0 as isize) {
                    r.push((hwnd.0 as isize, wp));
                }
            });
            let maximized = IsZoomed(hwnd).as_bool();
            if maximized {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let mut rc = RECT::default();
            let _ = GetWindowRect(hwnd, &mut rc);
            let (w, h) = ((rc.right - rc.left).min(ww), (rc.bottom - rc.top).min(wh));
            // Keep the relative position, scaled into the primary work area.
            let x = work.left + ((rc.left - vd.rect.left) as i64 * (ww - w) as i64 / (vw - w).max(1) as i64).clamp(0, (ww - w) as i64) as i32;
            let y = work.top + ((rc.top - vd.rect.top) as i64 * (wh - h) as i64 / (vh - h).max(1) as i64).clamp(0, (wh - h) as i64) as i32;
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
            if maximized {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
        }
    }
    if !ctx.1.is_empty() {
        tracing::info!("recalled {} window(s) from the virtual display", ctx.1.len());
    }
    ctx.1.len()
}

/// Puts recalled windows back where they were (called when a tablet connects).
pub fn restore_recalled() -> usize {
    let list = RECALLED.with(|r| std::mem::take(&mut *r.borrow_mut()));
    let mut n = 0;
    for (h, wp) in list {
        let hwnd = HWND(h as _);
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() && SetWindowPlacement(hwnd, &wp).is_ok() {
                n += 1;
            }
        }
    }
    if n > 0 {
        tracing::info!("restored {n} recalled window(s) to the virtual display");
    }
    n
}
