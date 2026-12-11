//! Detached touch & pen cursor restoration ("分离触控").
//!
//! When enabled, the desktop cursor position is captured right before the first tablet touch or
//! pen event (hover/down) and kept across any number of subsequent touch/pen interactions. As soon
//! as the user's physical PC mouse moves or clicks again, the cursor is restored to the saved
//! position so tablet touches never steal the desktop mouse cursor.

use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use windows::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;

const LLMHF_INJECTED_FLAG: u32 = 0x0000_0001;
const LLMHF_LOWER_IL_INJECTED_FLAG: u32 = 0x0000_0002;
/// Windows tag on mouse messages synthesized from touch or pen input (`MI_WP_SIGNATURE`).
const MI_WP_SIGNATURE: usize = 0xFF51_5700;
const MI_WP_MASK: usize = 0xFFFF_FF00;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static HAS_SAVED: AtomicBool = AtomicBool::new(false);
static SAVED_X: AtomicI32 = AtomicI32::new(0);
static SAVED_Y: AtomicI32 = AtomicI32::new(0);

/// Returns true when a `WH_MOUSE_LL` event comes from a real physical mouse rather than
/// `SendInput` or Windows touch/pen mouse emulation.
pub fn is_physical_mouse_event(flags: u32, extra_info: usize) -> bool {
    let injected = (flags & (LLMHF_INJECTED_FLAG | LLMHF_LOWER_IL_INJECTED_FLAG)) != 0;
    let touch_or_pen = (extra_info & MI_WP_MASK) == MI_WP_SIGNATURE;
    !injected && !touch_or_pen
}

unsafe extern "system" fn mouse_hook(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 && ACTIVE.load(Ordering::Acquire) {
        let info = unsafe { &*(lp.0 as *const MSLLHOOKSTRUCT) };
        if is_physical_mouse_event(info.flags, info.dwExtraInfo)
            && HAS_SAVED.swap(false, Ordering::AcqRel)
        {
            let sx = SAVED_X.load(Ordering::Acquire);
            let sy = SAVED_Y.load(Ordering::Acquire);
            unsafe {
                let _ = SetCursorPos(sx, sy);
            }
            if wp.0 as u32 == WM_MOUSEMOVE {
                // Swallow this single move computed relative to the tablet touch spot so the
                // cursor never flashes on the secondary display; the next packet moves from (sx, sy).
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wp, lp) }
}

/// Manages the optional `WH_MOUSE_LL` hook that restores the PC mouse cursor after tablet touch/pen.
pub struct DetachMouse {
    enabled: bool,
    hook_tid: Option<u32>,
    thread: Option<JoinHandle<()>>,
}

impl DetachMouse {
    pub fn new(enabled: bool) -> Self {
        let mut this = Self { enabled: false, hook_tid: None, thread: None };
        this.set_enabled(enabled);
        this
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        if self.enabled == enabled {
            return;
        }
        tracing::info!("detach touch & pen: {enabled}");
        self.enabled = enabled;
        if enabled {
            HAS_SAVED.store(false, Ordering::Release);
            ACTIVE.store(true, Ordering::Release);
            let (tx, rx) = mpsc::channel();
            match std::thread::Builder::new().name("aside-detach-mouse".into()).spawn(move || {
                let tid = unsafe { GetCurrentThreadId() };
                let hook = unsafe { SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook), None, 0) };
                match hook {
                    Ok(h) => {
                        let _ = tx.send(Some(tid));
                        let mut msg = MSG::default();
                        while unsafe { GetMessageW(&mut msg, None, 0, 0) }.as_bool() {}
                        unsafe {
                            let _ = UnhookWindowsHookEx(h);
                        }
                    }
                    Err(e) => {
                        tracing::warn!("detach-touch mouse hook failed: {e}");
                        let _ = tx.send(None);
                    }
                }
            }) {
                Ok(handle) => {
                    if let Ok(Some(tid)) = rx.recv() {
                        self.hook_tid = Some(tid);
                        self.thread = Some(handle);
                    } else {
                        let _ = handle.join();
                        ACTIVE.store(false, Ordering::Release);
                        self.enabled = false;
                    }
                }
                Err(e) => {
                    tracing::warn!("could not start detach-touch hook thread: {e}");
                    ACTIVE.store(false, Ordering::Release);
                    self.enabled = false;
                }
            }
        } else {
            ACTIVE.store(false, Ordering::Release);
            HAS_SAVED.store(false, Ordering::Release);
            if let Some(tid) = self.hook_tid.take() {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    /// Call immediately before injecting tablet touch or pen input. Captures the desktop cursor
    /// position once and preserves it until the next physical PC mouse event restores it.
    pub fn before_tablet_input(&self) {
        if !self.enabled || HAS_SAVED.load(Ordering::Acquire) {
            return;
        }
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_ok() {
            SAVED_X.store(pt.x, Ordering::Relaxed);
            SAVED_Y.store(pt.y, Ordering::Relaxed);
            HAS_SAVED.store(true, Ordering::Release);
        }
    }

    /// Clears any pending saved cursor position (e.g. on disconnect or input reset).
    pub fn clear(&self) {
        HAS_SAVED.store(false, Ordering::Release);
    }
}

impl Drop for DetachMouse {
    fn drop(&mut self) {
        self.set_enabled(false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_physical_vs_synthetic_mouse_events() {
        assert!(is_physical_mouse_event(0, 0));
        assert!(is_physical_mouse_event(0, 0x1234));
        assert!(!is_physical_mouse_event(LLMHF_INJECTED_FLAG, 0));
        assert!(!is_physical_mouse_event(LLMHF_LOWER_IL_INJECTED_FLAG, 0));
        // Touch-emulated mouse event (MI_WP_SIGNATURE | 0x80)
        assert!(!is_physical_mouse_event(0, MI_WP_SIGNATURE | 0x80));
        // Pen-emulated mouse event (MI_WP_SIGNATURE | 0x00)
        assert!(!is_physical_mouse_event(0, MI_WP_SIGNATURE));
    }
}
