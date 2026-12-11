//! Windows input injection. Coordinates are virtual-desktop pixels (the process must be
//! per-monitor DPI aware). Touch and pen use synthetic pointer devices so applications see
//! real touch/pen input (Windows Ink), not an emulated mouse.
//!
//! Anti-cheat note (design doc §10): only documented APIs; injected input is flagged as
//! injected by Windows and we do not try to hide that.

use std::collections::HashMap;

pub mod detach;
pub mod wintab;
pub use detach::DetachMouse;
pub use wintab::WintabPen;

use anyhow::Result;
use windows::Win32::Foundation::{HANDLE, HWND, POINT, RECT};
use windows::Win32::UI::Controls::{
    CreateSyntheticPointerDevice, DestroySyntheticPointerDevice, HSYNTHETICPOINTERDEVICE, POINTER_FEEDBACK_DEFAULT,
    POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::Pointer::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const MAX_TOUCH_CONTACTS: usize = 10;

/// Touch feedback Windows draws for injected touches. None by default (like Moonlight / Sunshine):
/// the circles and trails look out of place on a second screen and are extra screen changes to
/// encode. ASIDE_POINTER_FEEDBACK = default | indirect | none to compare.
fn feedback_mode() -> windows::Win32::UI::Controls::POINTER_FEEDBACK_MODE {
    use windows::Win32::UI::Controls::{POINTER_FEEDBACK_INDIRECT, POINTER_FEEDBACK_NONE};
    match std::env::var("ASIDE_POINTER_FEEDBACK").unwrap_or_default().to_lowercase().as_str() {
        "indirect" => POINTER_FEEDBACK_INDIRECT,
        "default" => POINTER_FEEDBACK_DEFAULT,
        _ => POINTER_FEEDBACK_NONE,
    }
}

/// Per-monitor DPI awareness, so desktop coordinates are physical pixels everywhere.
/// Call once at process start, before any window/monitor query.
pub fn set_dpi_aware() {
    use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

// SendInput

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn kbd(vk: u16, scan: u16, flags: KEYBD_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VIRTUAL_KEY(vk), wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

/// Normalises client VKs the way Sunshine does: generic modifiers -> left variants,
/// Android's AWT PRINTSCREEN (0x9A) -> VK_SNAPSHOT.
pub fn normalize_vk(vk: u16) -> u16 {
    match vk {
        0x10 => 0xA0, // VK_SHIFT -> VK_LSHIFT
        0x11 => 0xA2, // VK_CONTROL -> VK_LCONTROL
        0x12 => 0xA4, // VK_MENU -> VK_LMENU
        0x9A => 0x2C,
        v => v,
    }
}

pub fn is_modifier(vk: u16) -> bool {
    matches!(vk, 0x10..=0x12 | 0xA0..=0xA5 | 0x5B | 0x5C)
}

/// Windows virtual-key press/release. Like Sunshine: send the scan code (KEYEVENTF_SCANCODE) when
/// one exists so games using raw scan codes work, plus the extended flag for E0-prefixed keys.
pub fn key(vk: u16, down: bool, extended_hint: bool) {
    const VK_PAUSE: u16 = 0x13;
    const VK_LWIN: u16 = 0x5B;
    const VK_RWIN: u16 = 0x5C;
    let scan = if matches!(vk, VK_LWIN | VK_RWIN | VK_PAUSE) { 0 } else { (unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) }) as u16 };
    let mut flags = KEYBD_EVENT_FLAGS(0);
    let wvk = if scan != 0 {
        flags |= KEYEVENTF_SCANCODE;
        0
    } else {
        vk
    };
    // LWIN RWIN RMENU RCONTROL INSERT DELETE HOME END PRIOR NEXT UP DOWN LEFT RIGHT DIVIDE APPS
    let extended = matches!(vk, 0x5B | 0x5C | 0xA5 | 0xA3 | 0x2D | 0x2E | 0x24 | 0x23 | 0x21 | 0x22 | 0x26 | 0x28 | 0x25 | 0x27 | 0x6F | 0x5D);
    if extended || extended_hint {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if !down {
        flags |= KEYEVENTF_KEYUP;
    }
    send(&[kbd(wvk, scan, flags)]);
}

/// Types text with KEYEVENTF_UNICODE: all key-downs, then all key-ups (as Sunshine does).
pub fn text(s: &str) {
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut v: Vec<INPUT> = units.iter().map(|u| kbd(0, *u, KEYEVENTF_UNICODE)).collect();
    v.extend(units.iter().map(|u| kbd(0, *u, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP)));
    if !v.is_empty() {
        send(&v);
    }
}

/// Pen tilt (0..90 deg from vertical) + rotation (deg) -> Windows tiltX/tiltY (Sunshine's formula).
pub fn pen_tilt_xy(tilt_deg: f64, rotation_deg: f64) -> (i32, i32) {
    let (t, r) = (tilt_deg.to_radians(), rotation_deg.to_radians());
    let (s, z) = (t.sin(), t.cos());
    (((-r).sin() * s).atan2(z).to_degrees() as i32, ((-r).cos() * s).atan2(z).to_degrees() as i32)
}

pub fn mouse_move_rel(dx: i32, dy: i32) {
    send(&[mouse(dx, dy, 0, MOUSEEVENTF_MOVE)]);
}

/// Moves the cursor to a virtual-desktop pixel position.
pub fn mouse_move_abs(x: i32, y: i32) {
    let (vx, vy, vw, vh) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    };
    // Normalised 0..65535 across the virtual desktop.
    let nx = ((x - vx) as i64 * 65535 / (vw - 1).max(1) as i64) as i32;
    let ny = ((y - vy) as i64 * 65535 / (vh - 1).max(1) as i64) as i32;
    send(&[mouse(nx, ny, 0, MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK)]);
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Button {
    Left,
    Middle,
    Right,
    X1,
    X2,
}

pub fn mouse_button(b: Button, down: bool) {
    let (flags, data) = match (b, down) {
        (Button::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (Button::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
        (Button::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (Button::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (Button::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (Button::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (Button::X1, true) => (MOUSEEVENTF_XDOWN, XBUTTON1 as i32),
        (Button::X1, false) => (MOUSEEVENTF_XUP, XBUTTON1 as i32),
        (Button::X2, true) => (MOUSEEVENTF_XDOWN, XBUTTON2 as i32),
        (Button::X2, false) => (MOUSEEVENTF_XUP, XBUTTON2 as i32),
    };
    send(&[mouse(0, 0, data, flags)]);
}

/// Wheel; `amount` in WHEEL_DELTA units (120 = one notch). Positive = up / right.
pub fn scroll(amount: i32, horizontal: bool) {
    send(&[mouse(0, 0, amount, if horizontal { MOUSEEVENTF_HWHEEL } else { MOUSEEVENTF_WHEEL })]);
}

// Synthetic pointers (touch / pen)

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Down,
    Move,
    Up,
    /// In range but not touching (pen hover).
    Hover,
    /// Pointer left range / cancelled.
    Cancel,
}

#[derive(Clone, Copy, Debug)]
struct Contact {
    slot: u32,
    x: i32,
    y: i32,
    /// Contact half-size in pixels.
    rx: i32,
    ry: i32,
    pressure: u32,
    orientation: u32,
}

/// Synthetic pointer positions are interpreted relative to the virtual-desktop origin
/// (SM_XVIRTUALSCREEN/SM_YVIRTUALSCREEN), not as absolute screen coordinates. Verified with
/// host/apps/aside-devhost/examples/pointer_probe.rs: on a desktop whose origin is (0,-491),
/// an absolute point arrived 491 px too high.
fn to_injection_space(x: i32, y: i32) -> POINT {
    let (vx, vy) = unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) };
    POINT { x: x - vx, y: y - vy }
}

fn pointer_info(kind: POINTER_INPUT_TYPE, id: u32, x: i32, y: i32, flags: POINTER_FLAGS) -> POINTER_INFO {
    let pt = to_injection_space(x, y);
    POINTER_INFO {
        pointerType: kind,
        pointerId: id,
        pointerFlags: flags,
        sourceDevice: HANDLE::default(),
        hwndTarget: HWND::default(),
        ptPixelLocation: pt,
        ..Default::default()
    }
}

fn flags_for(phase: Phase) -> POINTER_FLAGS {
    match phase {
        Phase::Down => POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
        Phase::Move => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
        Phase::Up => POINTER_FLAG_UP,
        Phase::Hover => POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE,
        Phase::Cancel => POINTER_FLAG_UP | POINTER_FLAG_CANCELED,
    }
}

pub struct Touch {
    dev: HSYNTHETICPOINTERDEVICE,
    /// client pointer id -> contact
    contacts: HashMap<u32, Contact>,
}

impl Touch {
    pub fn new() -> Result<Self> {
        let dev = unsafe { CreateSyntheticPointerDevice(PT_TOUCH, MAX_TOUCH_CONTACTS as u32, feedback_mode())? };
        Ok(Self { dev, contacts: HashMap::new() })
    }

    pub fn active(&self) -> bool {
        !self.contacts.is_empty()
    }

    fn free_slot(&self) -> Option<u32> {
        (0..MAX_TOUCH_CONTACTS as u32).find(|s| !self.contacts.values().any(|c| c.slot == *s))
    }

    fn info(c: &Contact, flags: POINTER_FLAGS) -> POINTER_TYPE_INFO {
        let p = to_injection_space(c.x, c.y);
        let contact = RECT { left: p.x - c.rx, top: p.y - c.ry, right: p.x + c.rx, bottom: p.y + c.ry };
        let mut mask = TOUCH_MASK_CONTACTAREA | TOUCH_MASK_ORIENTATION;
        if c.pressure > 0 {
            mask |= TOUCH_MASK_PRESSURE;
        }
        POINTER_TYPE_INFO {
            r#type: PT_TOUCH,
            Anonymous: POINTER_TYPE_INFO_0 {
                touchInfo: POINTER_TOUCH_INFO {
                    pointerInfo: pointer_info(PT_TOUCH, c.slot, c.x, c.y, flags),
                    touchFlags: TOUCH_FLAG_NONE,
                    touchMask: mask,
                    rcContact: contact,
                    rcContactRaw: contact,
                    orientation: c.orientation,
                    pressure: c.pressure,
                },
            },
        }
    }

    /// One touch event. Every injection carries all active contacts (Windows requires the full frame).
    /// `pressure` 0..1024 (0 = unknown), `orientation` degrees 0..359.
    #[allow(clippy::too_many_arguments)]
    pub fn event(&mut self, id: u32, phase: Phase, x: i32, y: i32, rx: i32, ry: i32, pressure: u32, orientation: u32) {
        let mut frame = Vec::new();
        match phase {
            Phase::Down => {
                if self.contacts.contains_key(&id) {
                    return self.event(id, Phase::Move, x, y, rx, ry, pressure, orientation);
                }
                let Some(slot) = self.free_slot() else {
                    tracing::debug!("touch: too many contacts");
                    return;
                };
                let c = Contact { slot, x, y, rx: rx.max(1), ry: ry.max(1), pressure, orientation };
                self.contacts.insert(id, c);
                frame.push(Self::info(&c, flags_for(Phase::Down)));
            }
            Phase::Move | Phase::Hover => {
                let Some(c) = self.contacts.get_mut(&id) else { return };
                (c.x, c.y, c.rx, c.ry, c.pressure, c.orientation) = (x, y, rx.max(1), ry.max(1), pressure, orientation);
                frame.push(Self::info(c, flags_for(Phase::Move)));
            }
            Phase::Up | Phase::Cancel => {
                let Some(mut c) = self.contacts.remove(&id) else { return };
                (c.x, c.y) = (x, y);
                frame.push(Self::info(&c, flags_for(phase)));
            }
        }
        for (other, c) in &self.contacts {
            if *other != id {
                frame.push(Self::info(c, flags_for(Phase::Move)));
            }
        }
        self.inject(&frame);
    }

    /// Lifts every contact (e.g. on disconnect or a geometry change).
    pub fn cancel_all(&mut self) {
        let frame: Vec<_> = self.contacts.values().map(|c| Self::info(c, flags_for(Phase::Cancel))).collect();
        self.contacts.clear();
        if !frame.is_empty() {
            self.inject(&frame);
        }
    }

    /// Re-sends held contacts so Windows does not treat them as stale.
    pub fn refresh(&mut self) {
        let frame: Vec<_> = self.contacts.values().map(|c| Self::info(c, flags_for(Phase::Move))).collect();
        if !frame.is_empty() {
            self.inject(&frame);
        }
    }

    fn inject(&self, frame: &[POINTER_TYPE_INFO]) {
        if let Err(e) = unsafe { InjectSyntheticPointerInput(self.dev, frame) } {
            tracing::warn!("touch inject failed: {e}");
        }
    }
}

impl Drop for Touch {
    fn drop(&mut self) {
        self.cancel_all();
        unsafe { DestroySyntheticPointerDevice(self.dev) };
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PenState {
    pub eraser: bool,
    pub barrel: bool,
    /// 0..1024
    pub pressure: u32,
    /// degrees 0..359
    pub rotation: u32,
    /// degrees -90..90
    pub tilt_x: i32,
    pub tilt_y: i32,
}

pub struct Pen {
    dev: HSYNTHETICPOINTERDEVICE,
    cursor: PenCursor,
    in_contact: bool,
    in_range: bool,
    last: (i32, i32),
    last_state: PenState,
}

/// What the user sees while the pen hovers.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum PenCursor {
    /// Normal mouse cursor, like a Wacom tablet (default). Hover moves the mouse cursor; only
    /// contact is injected as pen (pressure/tilt for drawing apps). Windows hides the mouse
    /// cursor whenever a pen is in range, so pen hover itself cannot show the arrow.
    #[default]
    System,
    /// Windows' own pen feedback (the small white star) while hovering.
    WindowsPen,
    /// Nothing while hovering.
    Hidden,
}

impl PenCursor {
    pub fn parse(s: &str) -> Self {
        match s.to_lowercase().as_str() {
            "pen" | "windows" | "windowspen" => Self::WindowsPen,
            "none" | "hidden" => Self::Hidden,
            _ => Self::System,
        }
    }
}

impl Pen {
    pub fn new(cursor: PenCursor) -> Result<Self> {
        use windows::Win32::UI::Controls::POINTER_FEEDBACK_NONE;
        let mode = match cursor {
            PenCursor::WindowsPen => POINTER_FEEDBACK_DEFAULT,
            PenCursor::System | PenCursor::Hidden => POINTER_FEEDBACK_NONE,
        };
        let dev = unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, mode)? };
        Ok(Self { dev, cursor, in_contact: false, in_range: false, last: (0, 0), last_state: PenState::default() })
    }

    /// Pen event, honouring the cursor style.
    pub fn event(&mut self, phase: Phase, x: i32, y: i32, s: PenState) {
        if self.cursor != PenCursor::System {
            return self.inject(phase, x, y, s);
        }
        match phase {
            Phase::Down => self.inject(Phase::Down, x, y, s),
            Phase::Move if self.in_contact => self.inject(Phase::Move, x, y, s),
            Phase::Move | Phase::Hover => {
                if self.in_range {
                    self.leave();
                }
                mouse_move_abs(x, y);
                self.last = (x, y);
            }
            Phase::Up => {
                self.inject(Phase::Up, x, y, s);
                self.leave();
                mouse_move_abs(x, y);
            }
            Phase::Cancel => self.leave(),
        }
    }

    pub fn active(&self) -> bool {
        self.in_range
    }

    pub fn in_contact(&self) -> bool {
        self.in_contact
    }

    /// Re-sends the current pen state (keeps Windows from timing out a held pen; also used
    /// when only the buttons changed).
    pub fn refresh(&mut self, state: Option<PenState>) {
        if !self.in_range {
            return;
        }
        let s = state.unwrap_or(self.last_state);
        let phase = if self.in_contact { Phase::Move } else { Phase::Hover };
        let (x, y) = self.last;
        self.inject(phase, x, y, s);
    }

    /// Raw synthetic pen injection.
    fn inject(&mut self, phase: Phase, x: i32, y: i32, s: PenState) {
        let phase = match phase {
            Phase::Down if self.in_contact => Phase::Move,
            Phase::Move if !self.in_contact => Phase::Hover,
            p => p,
        };
        let flags = match phase {
            Phase::Up => POINTER_FLAG_UP | POINTER_FLAG_INRANGE,
            p => flags_for(p),
        };
        let mut pen_flags = 0;
        if s.barrel {
            pen_flags |= PEN_FLAG_BARREL;
        }
        if s.eraser {
            pen_flags |= PEN_FLAG_ERASER | PEN_FLAG_INVERTED;
        }
        let info = POINTER_TYPE_INFO {
            r#type: PT_PEN,
            Anonymous: POINTER_TYPE_INFO_0 {
                penInfo: POINTER_PEN_INFO {
                    pointerInfo: pointer_info(PT_PEN, 0, x, y, flags),
                    penFlags: pen_flags,
                    penMask: PEN_MASK_PRESSURE | PEN_MASK_ROTATION | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
                    pressure: if phase == Phase::Down || phase == Phase::Move { s.pressure.clamp(1, 1024) } else { 0 },
                    rotation: s.rotation % 360,
                    tiltX: s.tilt_x.clamp(-90, 90),
                    tiltY: s.tilt_y.clamp(-90, 90),
                },
            },
        };
        if let Err(e) = unsafe { InjectSyntheticPointerInput(self.dev, &[info]) } {
            tracing::warn!("pen inject failed: {e}");
        }
        self.last = (x, y);
        self.last_state = s;
        match phase {
            Phase::Down | Phase::Move => (self.in_contact, self.in_range) = (true, true),
            Phase::Up | Phase::Hover => (self.in_contact, self.in_range) = (false, true),
            Phase::Cancel => (self.in_contact, self.in_range) = (false, false),
        }
    }

    /// Pen left the screen area entirely.
    pub fn leave(&mut self) {
        if self.in_contact {
            self.inject(Phase::Up, self.last.0, self.last.1, PenState::default());
        }
        if self.in_range {
            let info = POINTER_TYPE_INFO {
                r#type: PT_PEN,
                Anonymous: POINTER_TYPE_INFO_0 {
                    penInfo: POINTER_PEN_INFO {
                        pointerInfo: pointer_info(PT_PEN, 0, self.last.0, self.last.1, POINTER_FLAG_UPDATE),
                        ..Default::default()
                    },
                },
            };
            unsafe {
                let _ = InjectSyntheticPointerInput(self.dev, &[info]);
            }
            self.in_range = false;
        }
    }
}

impl Drop for Pen {
    fn drop(&mut self) {
        self.leave();
        unsafe { DestroySyntheticPointerDevice(self.dev) };
    }
}
