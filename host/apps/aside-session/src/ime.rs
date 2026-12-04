//! Focus and text caret for the tablet's input method (design §9.10, protocol §5.5 `ime`).
//!
//! While the tablet's input-method page is open, an out-of-context WinEvent hook (no
//! injection, no keyboard hook) watches focus changes and caret moves. The tablet keeps a
//! mirror of what Aside typed since the last reset; it must drop it when the insertion point
//! moves for another reason: focus changed, or the caret jumped without Aside typing.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use aside_media::pipeline::Geometry;
use aside_proto::v1::msg::ImeState;
use tokio::sync::mpsc::UnboundedSender;
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::ClientToScreen;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetClassNameW, GetForegroundWindow, GetGUIThreadInfo, GetWindowLongW, GetWindowThreadProcessId,
    PeekMessageW, TranslateMessage, EVENT_OBJECT_FOCUS, EVENT_OBJECT_LOCATIONCHANGE, GUITHREADINFO, GWL_STYLE, MSG,
    OBJID_CARET, PM_REMOVE, WINEVENT_OUTOFCONTEXT, WINEVENT_SKIPOWNPROCESS,
};

/// Caret moves this soon after Aside typed or pressed a key are Aside's own.
const OWN_MOVE: Duration = Duration::from_millis(400);
const ES_PASSWORD: i32 = 0x20;

fn clock() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64 + 1
}

static LAST_TYPED: AtomicU64 = AtomicU64::new(0);

/// The input thread calls this when it types text or presses a key for the tablet.
pub fn typed() {
    LAST_TYPED.store(clock(), Ordering::Release);
}

fn typed_recently() -> bool {
    let t = LAST_TYPED.load(Ordering::Acquire);
    t != 0 && clock().saturating_sub(t) < OWN_MOVE.as_millis() as u64
}

pub struct ImeWatch {
    active: Arc<AtomicBool>,
    geo: Arc<Mutex<Option<Geometry>>>,
}

impl ImeWatch {
    pub fn start(active: bool, tx: UnboundedSender<ImeState>) -> Self {
        let flag = Arc::new(AtomicBool::new(active));
        let geo: Arc<Mutex<Option<Geometry>>> = Arc::default();
        let (f, g) = (flag.clone(), geo.clone());
        std::thread::Builder::new().name("ime".into()).spawn(move || watch(f, g, tx)).expect("ime thread");
        Self { active: flag, geo }
    }

    pub fn set_active(&self, on: bool) {
        self.active.store(on, Ordering::Release);
    }

    pub fn set_geometry(&self, g: Geometry) {
        *self.geo.lock().unwrap() = Some(g);
    }
}

struct State {
    tx: UnboundedSender<ImeState>,
    geo: Arc<Mutex<Option<Geometry>>>,
    last: Option<ImeState>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn watch(active: Arc<AtomicBool>, geo: Arc<Mutex<Option<Geometry>>>, tx: UnboundedSender<ImeState>) {
    STATE.with(|s| *s.borrow_mut() = Some(State { tx: tx.clone(), geo, last: None }));
    let mut hook: Option<HWINEVENTHOOK> = None;
    while !tx.is_closed() {
        let on = active.load(Ordering::Acquire);
        if on && hook.is_none() {
            let h = unsafe {
                SetWinEventHook(
                    EVENT_OBJECT_FOCUS,
                    EVENT_OBJECT_LOCATIONCHANGE,
                    None,
                    Some(on_event),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                )
            };
            if h.is_invalid() {
                tracing::warn!("ime: SetWinEventHook failed");
            } else {
                tracing::info!("ime: watching focus and caret");
                hook = Some(h);
                // Start from where the caret is now.
                report(true);
            }
        } else if !on {
            if let Some(h) = hook.take() {
                unsafe {
                    let _ = UnhookWinEvent(h);
                }
                STATE.with(|s| s.borrow_mut().as_mut().unwrap().last = None);
                tracing::info!("ime: stopped watching");
            }
        }
        // Out-of-context events arrive as messages to this thread.
        let mut msg = MSG::default();
        unsafe {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        std::thread::sleep(Duration::from_millis(if hook.is_some() { 8 } else { 100 }));
    }
    if let Some(h) = hook {
        unsafe {
            let _ = UnhookWinEvent(h);
        }
    }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, event: u32, _hwnd: HWND, id_object: i32, _id_child: i32, _thread: u32, _time: u32) {
    match event {
        EVENT_OBJECT_FOCUS => report(true),
        EVENT_OBJECT_LOCATIONCHANGE if id_object == OBJID_CARET.0 => report(!typed_recently()),
        _ => {}
    }
}

/// Sends the caret (and a reset when `reset`) if anything changed.
fn report(reset: bool) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(s) = s.as_mut() else { return };
        let geo = *s.geo.lock().unwrap();
        let (caret, password) = unsafe { caret(geo) };
        let now = ImeState { reset, caret, password };
        let same = s.last.as_ref().is_some_and(|l| l.caret == now.caret && l.password == now.password);
        if reset || !same {
            tracing::debug!("ime: reset {} caret {:?} password {}", now.reset, now.caret, now.password);
            let _ = s.tx.send(now.clone());
            s.last = Some(now);
        }
    });
}

/// The foreground thread's caret, normalised to the video frame (None: no caret, or not on
/// the streamed display), and whether the focused control is a password box.
unsafe fn caret(geo: Option<Geometry>) -> (Option<[f32; 4]>, bool) {
    let fg = GetForegroundWindow();
    if fg.is_invalid() {
        return (None, false);
    }
    let thread = GetWindowThreadProcessId(fg, None);
    let mut gti = GUITHREADINFO { cbSize: std::mem::size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    if GetGUIThreadInfo(thread, &mut gti).is_err() {
        return (None, false);
    }
    let password = !gti.hwndFocus.is_invalid() && {
        let mut name = [0u16; 32];
        let n = GetClassNameW(gti.hwndFocus, &mut name) as usize;
        let class = String::from_utf16_lossy(&name[..n]).to_ascii_lowercase();
        class.contains("edit") && GetWindowLongW(gti.hwndFocus, GWL_STYLE) & ES_PASSWORD != 0
    };
    let Some(g) = geo else { return (None, password) };
    if gti.hwndCaret.is_invalid() || g.mon_w <= 0 || g.mon_h <= 0 || g.frame_w <= 0 || g.frame_h <= 0 {
        return (None, password);
    }
    let r = gti.rcCaret;
    let mut tl = POINT { x: r.left, y: r.top };
    let mut br = POINT { x: r.right, y: r.bottom };
    if !ClientToScreen(gti.hwndCaret, &mut tl).as_bool() || !ClientToScreen(gti.hwndCaret, &mut br).as_bool() {
        return (None, password);
    }
    let inside = |p: &POINT| p.x >= g.mon_left && p.x < g.mon_left + g.mon_w && p.y >= g.mon_top && p.y < g.mon_top + g.mon_h;
    if !inside(&tl) {
        return (None, password);
    }
    let sx = g.fit_w as f32 / g.mon_w as f32;
    let sy = g.fit_h as f32 / g.mon_h as f32;
    let fx = |x: i32| (g.fit_left as f32 + (x - g.mon_left) as f32 * sx) / g.frame_w as f32;
    let fy = |y: i32| (g.fit_top as f32 + (y - g.mon_top) as f32 * sy) / g.frame_h as f32;
    let (x, y) = (fx(tl.x), fy(tl.y));
    let w = ((br.x - tl.x).max(1) as f32 * sx) / g.frame_w as f32;
    let h = ((br.y - tl.y).max(1) as f32 * sy) / g.frame_h as f32;
    (Some([x, y, w, h]), password)
}
