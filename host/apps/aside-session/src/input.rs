//! Input thread: turns client input packets into Windows input on the streamed monitor.
//! Owns the synthetic touch/pen devices, does key repeat (Android sends no auto-repeat) and
//! refreshes held touch/pen contacts every 50 ms (Windows cancels stale pointers after ~1 s).

use std::collections::HashSet;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use aside_proto::ipc::InputOptions;
use aside_proto::settings::{PenCursorSetting, PenInputSetting};
use aside_input::{self as inj, Button, DetachMouse, Pen, PenCursor, PenState, Phase, Touch, WintabPen};
use aside_media::Geometry;
use aside_proto::input::{parse, InputEvent, TouchEventType, MOD_ALT, MOD_CTRL, MOD_EXTENDED, MOD_SHIFT, ROT_UNKNOWN, TILT_UNKNOWN};

const REPEAT_DELAY: Duration = Duration::from_millis(500);
const REPEAT_INTERVAL: Duration = Duration::from_millis(40);
const POINTER_REFRESH: Duration = Duration::from_millis(50);
/// A hovering pen with no events for this long is taken out of range.
const PEN_HOVER_TIMEOUT: Duration = Duration::from_millis(500);
/// Any held pointer with no events for this long is cancelled.
const POINTER_STALE_TIMEOUT: Duration = Duration::from_secs(3);

pub enum Msg {
    Packet(Vec<u8>),
    Geometry(Geometry),
    /// New options from the daemon (settings changed during the session).
    Options(InputOptions),
    /// Client gone: release everything that is held.
    Reset,
}

pub struct InputThread {
    pub tx: mpsc::Sender<Msg>,
    _thread: JoinHandle<()>,
}

impl InputThread {
    pub fn start(opts: InputOptions) -> Self {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::Builder::new().name("aside-input".into()).spawn(move || run(rx, opts)).unwrap();
        Self { tx, _thread: thread }
    }
}

struct State {
    geo: Option<Geometry>,
    touch: Option<Touch>,
    pen: Option<Pen>,
    wintab: Option<WintabPen>,
    detach: DetachMouse,
    held_keys: HashSet<u16>,
    held_buttons: HashSet<u8>,
    repeat: Option<(u16, bool, Instant)>,
    last_pointer: Instant,
    last_touch: Instant,
    last_pen: Instant,
    rel_scale: f32,
    rel_acc: (f32, f32),
    pen_cursor: PenCursor,
    pen_input: PenInputSetting,
    ignore: bool,
}

/// Pen input backend from the settings; `ASIDE_PEN_INPUT` = wintab | ink overrides (dev).
fn pen_input(opts: &InputOptions) -> PenInputSetting {
    match std::env::var("ASIDE_PEN_INPUT") {
        Ok(v) => match v.to_lowercase().as_str() {
            "wintab" => PenInputSetting::Wintab,
            _ => PenInputSetting::WindowsInk,
        },
        Err(_) => opts.pen_input,
    }
}

/// Pen cursor from the settings; `ASIDE_PEN_CURSOR` = system | pen | none overrides (dev).
fn pen_cursor(opts: &InputOptions) -> PenCursor {
    match std::env::var("ASIDE_PEN_CURSOR") {
        Ok(v) => PenCursor::parse(&v),
        Err(_) => match opts.pen_cursor {
            PenCursorSetting::System => PenCursor::System,
            PenCursorSetting::WindowsPen => PenCursor::WindowsPen,
            PenCursorSetting::Hidden => PenCursor::Hidden,
        },
    }
}

/// Trackpad speed from the settings; `ASIDE_MOUSE_SCALE` overrides (dev).
fn rel_scale(opts: &InputOptions) -> f32 {
    std::env::var("ASIDE_MOUSE_SCALE").ok().and_then(|v| v.parse().ok()).unwrap_or(opts.trackpad_speed)
}

fn run(rx: mpsc::Receiver<Msg>, opts: InputOptions) {
    let mode = pen_input(&opts);
    let mut s = State {
        geo: None,
        touch: None,
        pen: None,
        wintab: (mode == PenInputSetting::Wintab).then(WintabPen::new),
        detach: DetachMouse::new(opts.detach_touch),
        held_keys: HashSet::new(),
        held_buttons: HashSet::new(),
        repeat: None,
        last_pointer: Instant::now(),
        last_touch: Instant::now(),
        last_pen: Instant::now(),
        rel_scale: rel_scale(&opts),
        rel_acc: (0.0, 0.0),
        pen_cursor: pen_cursor(&opts),
        pen_input: mode,
        ignore: opts.ignores_input(),
    };
    if s.ignore {
        tracing::info!("input is ignored (view only {}, blocked on the PC {})", opts.view_only, opts.block_input);
    }
    tracing::info!("pen input: {:?}, cursor: {:?}", s.pen_input, s.pen_cursor);
    if s.rel_scale != 1.0 {
        tracing::info!("relative mouse speed x{}", s.rel_scale);
    }
    loop {
        match rx.recv_timeout(Duration::from_millis(10)) {
            Ok(Msg::Packet(_)) if s.ignore => {}
            Ok(Msg::Options(o)) => s.set_options(o),
            Ok(Msg::Packet(p)) => match parse(&p) {
                Some(ev) => s.handle(ev),
                None => tracing::debug!("dropped malformed input packet ({} bytes)", p.len()),
            },
            Ok(Msg::Geometry(g)) => {
                tracing::info!("input mapped to monitor at ({},{}) {}x{}", g.mon_left, g.mon_top, g.mon_w, g.mon_h);
                if let Some(t) = s.touch.as_mut() {
                    t.cancel_all();
                }
                s.geo = Some(g);
            }
            Ok(Msg::Reset) => s.reset(),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                s.reset();
                return;
            }
        }
        // Key repeat.
        if let Some((vk, ext, due)) = s.repeat {
            if Instant::now() >= due {
                inj::key(vk, true, ext);
                s.repeat = Some((vk, ext, Instant::now() + REPEAT_INTERVAL));
            }
        }
        // Release pointers the client has gone quiet about (a lost HOVER_LEAVE / UP must not leave
        // a phantom pen in range: Windows then ignores mouse clicks).
        if let Some(p) = s.pen.as_mut().filter(|p| p.active()) {
            let quiet = s.last_pen.elapsed();
            if (!p.in_contact() && quiet >= PEN_HOVER_TIMEOUT) || quiet >= POINTER_STALE_TIMEOUT {
                tracing::info!("pen released after {} ms without events", quiet.as_millis());
                p.leave();
            }
        }
        if let Some(w) = s.wintab.as_mut().filter(|w| w.active()) {
            let quiet = s.last_pen.elapsed();
            if (!w.in_contact() && quiet >= PEN_HOVER_TIMEOUT) || quiet >= POINTER_STALE_TIMEOUT {
                tracing::info!("wintab pen released after {} ms without events", quiet.as_millis());
                w.leave();
            }
        }
        if let Some(t) = s.touch.as_mut().filter(|t| t.active()) {
            if s.last_touch.elapsed() >= POINTER_STALE_TIMEOUT {
                tracing::info!("touch contacts released after {} ms without events", s.last_touch.elapsed().as_millis());
                t.cancel_all();
            }
        }
        // Keep held touch / pen pointers alive.
        if s.last_pointer.elapsed() >= POINTER_REFRESH {
            if let Some(t) = s.touch.as_mut().filter(|t| t.active()) {
                t.refresh();
            }
            if let Some(p) = s.pen.as_mut().filter(|p| p.active()) {
                p.refresh(None);
            }
            s.last_pointer = Instant::now();
        }
    }
}

impl State {
    fn set_options(&mut self, o: InputOptions) {
        let ignore = o.ignores_input();
        if ignore && !self.ignore {
            // Let go of whatever the device was holding.
            self.reset();
        }
        if ignore != self.ignore {
            tracing::info!("input is {} (view only {}, blocked on the PC {})", if ignore { "ignored" } else { "accepted" }, o.view_only, o.block_input);
        }
        self.ignore = ignore;
        self.detach.set_enabled(o.detach_touch);
        let scale = rel_scale(&o);
        if scale != self.rel_scale {
            tracing::info!("relative mouse speed x{scale}");
            self.rel_scale = scale;
        }
        let cursor = pen_cursor(&o);
        if cursor != self.pen_cursor {
            tracing::info!("pen cursor: {cursor:?}");
            self.pen_cursor = cursor;
            // The pen device is created with its cursor mode; make a new one on next use.
            if let Some(mut p) = self.pen.take() {
                p.leave();
            }
        }
        let mode = pen_input(&o);
        if mode != self.pen_input {
            tracing::info!("pen input: {mode:?}");
            self.pen_input = mode;
            if mode == PenInputSetting::Wintab {
                if let Some(mut p) = self.pen.take() {
                    p.leave();
                }
                if self.wintab.is_none() {
                    self.wintab = Some(WintabPen::new());
                }
            } else if let Some(mut w) = self.wintab.take() {
                w.leave();
            }
        }
    }

    fn reset(&mut self) {
        for vk in self.held_keys.drain() {
            inj::key(vk, false, false);
        }
        for b in self.held_buttons.drain() {
            if let Some(b) = button(b) {
                inj::mouse_button(b, false);
            }
        }
        self.repeat = None;
        if let Some(t) = self.touch.as_mut() {
            t.cancel_all();
        }
        if let Some(p) = self.pen.as_mut() {
            p.leave();
        }
        if let Some(w) = self.wintab.as_mut() {
            w.leave();
        }
        self.detach.clear();
    }

    fn handle(&mut self, ev: InputEvent) {
        match ev {
            InputEvent::Key { vk, down, modifiers, .. } => self.key(vk, down, modifiers),
            InputEvent::Text(t) => {
                crate::ime::typed();
                inj::text(&t);
            }
            InputEvent::MouseRel { dx, dy } => {
                // Optional speed multiplier (ASIDE_MOUSE_SCALE), with sub-pixel remainder carried over.
                self.rel_acc.0 += dx as f32 * self.rel_scale;
                self.rel_acc.1 += dy as f32 * self.rel_scale;
                let (mx, my) = (self.rel_acc.0.trunc(), self.rel_acc.1.trunc());
                self.rel_acc.0 -= mx;
                self.rel_acc.1 -= my;
                if mx != 0.0 || my != 0.0 {
                    inj::mouse_move_rel(mx as i32, my as i32);
                }
            }
            InputEvent::MouseAbs { x, y, width, height } => {
                let (Some(g), true) = (self.geo, width > 0 && height > 0) else { return };
                let (px, py) = g.map(x as f32 / width as f32, y as f32 / height as f32);
                inj::mouse_move_abs(px, py);
            }
            InputEvent::Button { button: b, down } => {
                if let Some(btn) = button(b) {
                    // De-duplicate like Sunshine: ignore repeated downs / orphan ups.
                    let changed = if down { self.held_buttons.insert(b) } else { self.held_buttons.remove(&b) };
                    tracing::debug!("mouse button {b} down={down} (sent={changed})");
                    if changed {
                        inj::mouse_button(btn, down);
                    }
                }
            }
            InputEvent::Scroll(a) => inj::scroll(a as i32, false),
            InputEvent::HScroll(a) => inj::scroll(a as i32, true),
            InputEvent::Touch { event, pointer_id, rotation, x, y, pressure_or_distance, area_major, area_minor } => {
                let Some(g) = self.geo else { return };
                if self.touch.is_none() {
                    match Touch::new() {
                        Ok(t) => self.touch = Some(t),
                        Err(e) => {
                            tracing::warn!("touch device unavailable: {e}");
                            return;
                        }
                    }
                }
                let t = self.touch.as_mut().unwrap();
                let (px, py) = g.map(x, y);
                let major = g.scale(area_major).max(2) / 2;
                let minor = if area_minor > 0.0 { g.scale(area_minor).max(2) / 2 } else { major };
                let pressure = if pressure_or_distance > 0.0 { (pressure_or_distance.clamp(0.0, 1.0) * 1024.0) as u32 } else { 0 };
                let orientation = if rotation == ROT_UNKNOWN { 0 } else { rotation as u32 % 360 };
                let phase = match event {
                    TouchEventType::Down => Some(Phase::Down),
                    TouchEventType::Move => Some(Phase::Move),
                    TouchEventType::Up => Some(Phase::Up),
                    TouchEventType::Cancel => Some(Phase::Cancel),
                    TouchEventType::CancelAll => {
                        t.cancel_all();
                        None
                    }
                    // Windows has no touch hover; nothing to do for these.
                    TouchEventType::Hover | TouchEventType::HoverLeave | TouchEventType::ButtonOnly => None,
                };
                if let Some(ph) = phase {
                    if matches!(ph, Phase::Down | Phase::Move) {
                        self.detach.before_tablet_input();
                    }
                    t.event(pointer_id, ph, px, py, major, minor, pressure, orientation);
                }
                tracing::debug!("touch {event:?} id={pointer_id} n=({x:.3},{y:.3}) -> ({px},{py})");
                self.last_pointer = Instant::now();
                self.last_touch = Instant::now();
            }
            InputEvent::Pen { event, tool, buttons, x, y, pressure_or_distance, rotation, tilt, .. } => {
                let Some(g) = self.geo else { return };
                if matches!(event, TouchEventType::Hover | TouchEventType::Down | TouchEventType::Move) {
                    self.detach.before_tablet_input();
                }
                if self.pen_input == PenInputSetting::Wintab {
                    let w = self.wintab.get_or_insert_with(WintabPen::new);
                    let (fx, fy) = g.map_f32(x, y);
                    let eraser = tool == 2;
                    let tilt_rot = (tilt != TILT_UNKNOWN && rotation != ROT_UNKNOWN).then_some((tilt as f64, rotation as f64));
                    match event {
                        TouchEventType::Down => w.event(Phase::Down, fx, fy, pressure_or_distance, eraser, buttons, tilt_rot),
                        TouchEventType::Move => w.event(Phase::Move, fx, fy, pressure_or_distance, eraser, buttons, tilt_rot),
                        TouchEventType::Up => w.event(Phase::Up, fx, fy, pressure_or_distance, eraser, buttons, tilt_rot),
                        TouchEventType::Hover => w.event(Phase::Hover, fx, fy, pressure_or_distance, eraser, buttons, tilt_rot),
                        TouchEventType::ButtonOnly => w.button_only(eraser, buttons),
                        TouchEventType::HoverLeave | TouchEventType::Cancel | TouchEventType::CancelAll => w.leave(),
                    }
                    tracing::debug!("wintab pen {event:?} n=({x:.3},{y:.3}) -> ({fx:.1},{fy:.1}) p={pressure_or_distance:.2}");
                    self.last_pointer = Instant::now();
                    self.last_pen = Instant::now();
                    return;
                }
                if self.pen.is_none() {
                    match Pen::new(self.pen_cursor) {
                        Ok(p) => self.pen = Some(p),
                        Err(e) => {
                            tracing::warn!("pen device unavailable: {e}");
                            return;
                        }
                    }
                }
                let p = self.pen.as_mut().unwrap();
                let (tilt_x, tilt_y) = if tilt != TILT_UNKNOWN && rotation != ROT_UNKNOWN {
                    inj::pen_tilt_xy(tilt as f64, rotation as f64)
                } else {
                    (0, 0)
                };
                let st = PenState {
                    eraser: tool == 2,
                    barrel: buttons != 0,
                    pressure: if pressure_or_distance > 0.0 { (pressure_or_distance.clamp(0.0, 1.0) * 1024.0) as u32 } else { 0 },
                    rotation: if rotation == ROT_UNKNOWN { 0 } else { rotation as u32 % 360 },
                    tilt_x,
                    tilt_y,
                };
                let (px, py) = g.map(x, y);
                match event {
                    TouchEventType::Down => p.event(Phase::Down, px, py, st),
                    TouchEventType::Move => p.event(Phase::Move, px, py, st),
                    TouchEventType::Up => p.event(Phase::Up, px, py, st),
                    TouchEventType::Hover => p.event(Phase::Hover, px, py, st),
                    TouchEventType::ButtonOnly => p.refresh(Some(PenState { barrel: buttons != 0, ..st })),
                    TouchEventType::HoverLeave | TouchEventType::Cancel | TouchEventType::CancelAll => p.leave(),
                }
                tracing::debug!("pen {event:?} n=({x:.3},{y:.3}) -> ({px},{py}) p={:.2}", pressure_or_distance);
                self.last_pointer = Instant::now();
                self.last_pen = Instant::now();
            }
            InputEvent::Ignored(_) => {}
        }
    }

    fn key(&mut self, raw_vk: u16, down: bool, modifiers: u8) {
        let vk = inj::normalize_vk(raw_vk);
        let ext = modifiers & MOD_EXTENDED != 0;
        if down {
            if !self.held_keys.insert(vk) {
                return; // duplicate down
            }
            crate::ime::typed();
            // Win+L can't be sent with SendInput (Windows handles it below the input queue).
            if vk == 0x4C && (self.held_keys.contains(&0x5B) || self.held_keys.contains(&0x5C)) {
                tracing::info!("Win+L from the tablet: locking the PC");
                // A tap in between, so releasing Win afterwards doesn't open Start.
                inj::key(0xA2, true, false);
                inj::key(0xA2, false, false);
                let _ = unsafe { windows::Win32::System::Shutdown::LockWorkStation() };
                return;
            }
            if inj::is_modifier(vk) {
                inj::key(vk, true, ext);
                return;
            }
            // Synthesize modifiers the client says are held but we never saw pressed.
            let want = [(MOD_SHIFT, 0xA0u16, 0xA1u16), (MOD_CTRL, 0xA2, 0xA3), (MOD_ALT, 0xA4, 0xA5)];
            let mut synth = Vec::new();
            for (bit, l, r) in want {
                if modifiers & bit != 0 && !self.held_keys.contains(&l) && !self.held_keys.contains(&r) {
                    inj::key(l, true, false);
                    synth.push(l);
                }
            }
            inj::key(vk, true, ext);
            for l in synth.iter().rev() {
                inj::key(*l, false, false);
            }
            self.repeat = Some((vk, ext, Instant::now() + REPEAT_DELAY));
        } else {
            if !self.held_keys.remove(&vk) {
                return; // orphan up
            }
            if self.repeat.map(|r| r.0) == Some(vk) {
                self.repeat = None;
            }
            inj::key(vk, false, ext);
        }
    }
}

fn button(b: u8) -> Option<Button> {
    Some(match b {
        1 => Button::Left,
        2 => Button::Middle,
        3 => Button::Right,
        4 => Button::X1,
        5 => Button::X2,
        _ => return None,
    })
}
