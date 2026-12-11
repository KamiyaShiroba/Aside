//! Open Wintab contexts, packet queues, message dispatch, and background pipe reader.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use aside_proto::wintab::{WirePenPacket, FLAG_IN_PROXIMITY, PIPE_NAME, WIRE_SIZE};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, WPARAM};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_READ, FILE_SHARE_NONE, OPEN_EXISTING,
};
use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

use crate::abi::*;
use crate::packet::{pack_packet, packet_size, Sample};

const DEFAULT_QUEUE_SIZE: usize = 128;
const MAX_QUEUE_SIZE: usize = 256;

struct Context {
    handle: HCTX,
    hwnd: isize,
    lc: LOGCONTEXTW,
    enabled: bool,
    queue_size: usize,
    queue: VecDeque<Sample>,
    last_sample: Option<Sample>,
    in_proximity: bool,
    next_serial: u32,
}

impl Context {
    fn new(handle: HCTX, hwnd: HWND, mut lc: LOGCONTEXTW, enabled: bool) -> Self {
        if lc.lcMsgBase == 0 {
            lc.lcMsgBase = WT_DEFBASE;
        }
        if lc.lcInExtX == 0 {
            lc.lcInExtX = TABLET_EXT;
        }
        if lc.lcInExtY == 0 {
            lc.lcInExtY = TABLET_EXT;
        }
        lc.lcStatus = if enabled { CXS_ONTOP } else { CXS_DISABLED };
        Self {
            handle,
            hwnd: hwnd.0 as isize,
            lc,
            enabled,
            queue_size: DEFAULT_QUEUE_SIZE,
            queue: VecDeque::with_capacity(DEFAULT_QUEUE_SIZE),
            last_sample: None,
            in_proximity: false,
            next_serial: 1,
        }
    }

    fn hwnd(&self) -> HWND {
        HWND(self.hwnd as *mut std::ffi::c_void)
    }

    fn post(&self, offset: u32, wparam: usize, lparam: isize) {
        let hwnd = self.hwnd();
        if hwnd.0.is_null() {
            return;
        }
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = PostMessageW(Some(hwnd), self.lc.lcMsgBase + offset, WPARAM(wparam), LPARAM(lparam));
            }
        }
    }

    fn push_wire(&mut self, wire: &WirePenPacket) {
        if !self.enabled {
            return;
        }
        let want_prox = wire.flags & FLAG_IN_PROXIMITY != 0;
        let send_msgs = self.lc.lcOptions & CXO_MESSAGES != 0;

        if want_prox && !self.in_proximity {
            self.in_proximity = true;
            if send_msgs {
                // LOWORD = entering context (1), HIWORD = entering hardware proximity (1).
                self.post(WT_PROXIMITY_OFF, self.handle, 0x0001_0001);
            }
        } else if !want_prox {
            if self.in_proximity {
                self.in_proximity = false;
                if send_msgs {
                    self.post(WT_PROXIMITY_OFF, self.handle, 0);
                }
            }
            return;
        }

        let serial = self.next_serial;
        self.next_serial = self.next_serial.wrapping_add(1).max(1);
        let mut sample = Sample::from_wire(wire, serial);
        if self.queue.len() >= self.queue_size {
            self.queue.pop_front();
            sample.status |= TPS_QUEUE_ERR;
        }
        self.queue.push_back(sample);
        if send_msgs {
            self.post(WT_PACKET_OFF, serial as usize, self.handle as isize);
        }
    }

    fn leave_proximity(&mut self) {
        if self.in_proximity {
            self.in_proximity = false;
            if self.lc.lcOptions & CXO_MESSAGES != 0 {
                self.post(WT_PROXIMITY_OFF, self.handle, 0);
            }
        }
    }
}

struct Manager {
    next_handle: HCTX,
    contexts: HashMap<HCTX, Context>,
    /// Overlap order: last element is on top.
    order: Vec<HCTX>,
    reader_stop: Option<Arc<AtomicBool>>,
    reader: Option<JoinHandle<()>>,
}

impl Manager {
    fn new() -> Self {
        Self { next_handle: 0x1001, contexts: HashMap::new(), order: Vec::new(), reader_stop: None, reader: None }
    }

    fn update_status_flags(&mut self) {
        let top = self.order.iter().rev().copied().find(|h| self.contexts.get(h).is_some_and(|c| c.enabled));
        for ctx in self.contexts.values_mut() {
            ctx.lc.lcStatus = if !ctx.enabled {
                CXS_DISABLED
            } else if Some(ctx.handle) == top {
                CXS_ONTOP
            } else {
                CXS_OBSCURED
            };
        }
    }

    fn ensure_reader(&mut self) {
        if self.reader.is_some() {
            return;
        }
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let handle = std::thread::Builder::new()
            .name("aside-wintab-rx".into())
            .spawn(move || reader_loop(stop_flag))
            .ok();
        if handle.is_some() {
            self.reader_stop = Some(stop);
            self.reader = handle;
        }
    }

    fn maybe_stop_reader(&mut self) -> Option<JoinHandle<()>> {
        if !self.contexts.is_empty() {
            return None;
        }
        if let Some(stop) = self.reader_stop.take() {
            stop.store(true, Ordering::Release);
        }
        self.reader.take()
    }
}

fn global() -> &'static Mutex<Manager> {
    static STATE: OnceLock<Mutex<Manager>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(Manager::new()))
}

pub fn counts() -> (u32, u32) {
    let g = global().lock().unwrap();
    let total = g.contexts.len() as u32;
    let sys = g.contexts.values().filter(|c| c.lc.lcOptions & CXO_SYSTEM != 0).count() as u32;
    (total, sys)
}

pub fn open(hwnd: HWND, lc: LOGCONTEXTW, enabled: bool) -> HCTX {
    let mut g = global().lock().unwrap();
    let h = g.next_handle;
    g.next_handle = g.next_handle.wrapping_add(1).max(0x1001);
    let ctx = Context::new(h, hwnd, lc, enabled);
    let send_msgs = ctx.lc.lcOptions & CXO_MESSAGES != 0;
    let msg_base = ctx.lc.lcMsgBase;
    g.contexts.insert(h, ctx);
    g.order.push(h);
    g.update_status_flags();
    g.ensure_reader();
    drop(g);
    if send_msgs && !hwnd.0.is_null() {
        unsafe {
            if IsWindow(Some(hwnd)).as_bool() {
                let _ = PostMessageW(Some(hwnd), msg_base + WT_CTXOPEN_OFF, WPARAM(h), LPARAM(CXS_ONTOP as isize));
            }
        }
    }
    h
}

pub fn close(hctx: HCTX) -> bool {
    let (removed, join) = {
        let mut g = global().lock().unwrap();
        let removed = g.contexts.remove(&hctx);
        if removed.is_some() {
            g.order.retain(|&h| h != hctx);
            g.update_status_flags();
        }
        let join = g.maybe_stop_reader();
        (removed, join)
    };
    if let Some(ctx) = &removed {
        if ctx.lc.lcOptions & CXO_MESSAGES != 0 {
            ctx.post(WT_CTXCLOSE_OFF, hctx, 0);
        }
    }
    // Detach rather than join on DllMain / UI thread to avoid blocking if ReadFile is waiting.
    let _ = join;
    removed.is_some()
}

pub fn enable(hctx: HCTX, on: bool) -> bool {
    let mut g = global().lock().unwrap();
    let Some(ctx) = g.contexts.get_mut(&hctx) else {
        return false;
    };
    ctx.enabled = on;
    if !on {
        ctx.leave_proximity();
    }
    g.update_status_flags();
    true
}

pub fn overlap(hctx: HCTX, to_top: bool) -> bool {
    let mut g = global().lock().unwrap();
    if !g.contexts.contains_key(&hctx) {
        return false;
    }
    g.order.retain(|&h| h != hctx);
    if to_top {
        g.order.push(hctx);
    } else {
        g.order.insert(0, hctx);
    }
    g.update_status_flags();
    if let Some(ctx) = g.contexts.get(&hctx) {
        if ctx.lc.lcOptions & CXO_MESSAGES != 0 {
            ctx.post(WT_CTXOVERLAP_OFF, hctx, ctx.lc.lcStatus as isize);
        }
    }
    true
}

pub fn get_context(hctx: HCTX) -> Option<LOGCONTEXTW> {
    global().lock().unwrap().contexts.get(&hctx).map(|c| c.lc)
}

pub fn set_context(hctx: HCTX, lc: LOGCONTEXTW) -> bool {
    let mut g = global().lock().unwrap();
    let Some(ctx) = g.contexts.get_mut(&hctx) else {
        return false;
    };
    ctx.lc = lc;
    if ctx.lc.lcMsgBase == 0 {
        ctx.lc.lcMsgBase = WT_DEFBASE;
    }
    if ctx.lc.lcInExtX == 0 {
        ctx.lc.lcInExtX = TABLET_EXT;
    }
    if ctx.lc.lcInExtY == 0 {
        ctx.lc.lcInExtY = TABLET_EXT;
    }
    g.update_status_flags();
    if let Some(ctx) = g.contexts.get(&hctx) {
        if ctx.lc.lcOptions & CXO_MESSAGES != 0 {
            ctx.post(WT_CTXUPDATE_OFF, hctx, ctx.lc.lcStatus as isize);
        }
    }
    true
}

pub fn queue_size_get(hctx: HCTX) -> i32 {
    global().lock().unwrap().contexts.get(&hctx).map(|c| c.queue_size as i32).unwrap_or(0)
}

pub fn queue_size_set(hctx: HCTX, size: i32) -> bool {
    if size <= 0 || size as usize > MAX_QUEUE_SIZE {
        return false;
    }
    let mut g = global().lock().unwrap();
    let Some(ctx) = g.contexts.get_mut(&hctx) else {
        return false;
    };
    ctx.queue_size = size as usize;
    while ctx.queue.len() > ctx.queue_size {
        ctx.queue.pop_front();
    }
    true
}

pub fn queue_packets_ex(hctx: HCTX) -> Option<(u32, u32)> {
    let g = global().lock().unwrap();
    let ctx = g.contexts.get(&hctx)?;
    let oldest = ctx.queue.front()?.serial;
    let newest = ctx.queue.back()?.serial;
    Some((oldest, newest))
}

/// Reads up to `max_pkts` packets from `hctx`. If `remove` is true, pops them from the queue.
/// If `out` is null, still pops when `remove` is true (per Wintab spec for flushing).
pub fn packets_read(hctx: HCTX, max_pkts: i32, out: *mut u8, remove: bool) -> i32 {
    if max_pkts <= 0 {
        return 0;
    }
    let mut g = global().lock().unwrap();
    let Some(ctx) = g.contexts.get_mut(&hctx) else {
        return 0;
    };
    let stride = packet_size(ctx.lc.lcPktData);
    let count = (max_pkts as usize).min(ctx.queue.len());
    let mut prev = ctx.last_sample;
    for i in 0..count {
        let sample = if remove {
            ctx.queue.pop_front().unwrap()
        } else {
            ctx.queue[i]
        };
        if !out.is_null() && stride > 0 {
            let dst = unsafe { std::slice::from_raw_parts_mut(out.add(i * stride), stride) };
            pack_packet(hctx, &ctx.lc, &sample, prev.as_ref(), dst);
        }
        prev = Some(sample);
        if remove {
            ctx.last_sample = Some(sample);
        }
    }
    count as i32
}

/// Reads the specific packet with `serial` (removing it and any earlier packets per Wintab 1.4).
pub fn packet_by_serial(hctx: HCTX, serial: u32, out: *mut u8) -> bool {
    let mut g = global().lock().unwrap();
    let Some(ctx) = g.contexts.get_mut(&hctx) else {
        return false;
    };
    let Some(pos) = ctx.queue.iter().position(|s| s.serial == serial) else {
        return false;
    };
    let mut prev = ctx.last_sample;
    let mut found = None;
    for _ in 0..=pos {
        let s = ctx.queue.pop_front().unwrap();
        if s.serial == serial {
            found = Some(s);
        } else {
            prev = Some(s);
        }
    }
    let Some(sample) = found else {
        return false;
    };
    let stride = packet_size(ctx.lc.lcPktData);
    if !out.is_null() && stride > 0 {
        let dst = unsafe { std::slice::from_raw_parts_mut(out, stride) };
        pack_packet(hctx, &ctx.lc, &sample, prev.as_ref(), dst);
    }
    ctx.last_sample = Some(sample);
    true
}

/// Reads or peeks packets whose serial falls in `[begin, end]` (inclusive).
/// Returns `(copied_count, total_matching_count)`.
pub fn data_range(hctx: HCTX, begin: u32, end: u32, max_pkts: i32, out: *mut u8, remove: bool) -> (i32, i32) {
    let mut g = global().lock().unwrap();
    let Some(ctx) = g.contexts.get_mut(&hctx) else {
        return (0, 0);
    };
    let in_range = |s: u32| {
        if begin <= end {
            s >= begin && s <= end
        } else {
            s >= begin || s <= end
        }
    };
    let matches: Vec<usize> = ctx.queue.iter().enumerate().filter(|(_, s)| in_range(s.serial)).map(|(i, _)| i).collect();
    let total = matches.len() as i32;
    let limit = max_pkts.max(0) as usize;
    let stride = packet_size(ctx.lc.lcPktData);

    let mut copied = 0usize;
    let mut prev = ctx.last_sample;
    for &idx in matches.iter().take(limit) {
        let sample = ctx.queue[idx];
        if !out.is_null() && stride > 0 {
            let dst = unsafe { std::slice::from_raw_parts_mut(out.add(copied * stride), stride) };
            pack_packet(hctx, &ctx.lc, &sample, prev.as_ref(), dst);
        }
        prev = Some(sample);
        copied += 1;
    }
    if remove {
        if let Some(&last_idx) = matches.last() {
            for _ in 0..=last_idx {
                if let Some(s) = ctx.queue.pop_front() {
                    ctx.last_sample = Some(s);
                }
            }
        }
    }
    (copied as i32, total)
}

/// Dispatches one incoming pen sample to open contexts (also called directly by unit tests).
pub fn dispatch_wire(wire: &WirePenPacket) {
    let mut g = global().lock().unwrap();
    // Deliver to enabled contexts in overlap order. Typically one process holds 1-2 contexts
    // and disables inactive ones with WTEnable/WTOverlap.
    let order = g.order.clone();
    for h in order {
        if let Some(ctx) = g.contexts.get_mut(&h) {
            ctx.push_wire(wire);
        }
    }
}

fn dispatch_disconnect() {
    let mut g = global().lock().unwrap();
    for ctx in g.contexts.values_mut() {
        ctx.leave_proximity();
    }
}

fn open_pipe() -> Option<HANDLE> {
    let wide: Vec<u16> = PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect();
    let h = unsafe {
        CreateFileW(
            PCWSTR(wide.as_ptr()),
            FILE_GENERIC_READ.0,
            FILE_SHARE_NONE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    h.ok()
}

fn reader_loop(stop: Arc<AtomicBool>) {
    let mut buf = [0u8; WIRE_SIZE];
    while !stop.load(Ordering::Acquire) {
        let Some(pipe) = open_pipe() else {
            std::thread::sleep(Duration::from_millis(200));
            continue;
        };
        let mut filled = 0usize;
        while !stop.load(Ordering::Acquire) {
            let mut got = 0u32;
            let ok = unsafe { ReadFile(pipe, Some(&mut buf[filled..]), Some(&mut got), None) };
            if ok.is_err() || got == 0 {
                break;
            }
            filled += got as usize;
            if filled == WIRE_SIZE {
                if let Some(pkt) = WirePenPacket::from_bytes(&buf) {
                    dispatch_wire(&pkt);
                }
                filled = 0;
            }
        }
        unsafe {
            let _ = CloseHandle(pipe);
        }
        dispatch_disconnect();
        if !stop.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::info::default_context;
    use aside_proto::wintab::{BTN_TIP, FLAG_IN_CONTACT, FLAG_IN_PROXIMITY};

    #[test]
    fn context_queue_and_read_apis() {
        let mut lc = default_context(true, (0, 0, 1920, 1080));
        lc.lcOptions = CXO_SYSTEM; // no window messages in unit test
        lc.lcPktData = PK_SERIAL_NUMBER | PK_X | PK_Y | PK_NORMAL_PRESSURE | PK_BUTTONS;

        let h = open(HWND::default(), lc, true);
        assert_ne!(h, 0);
        assert!(queue_size_set(h, 64));
        assert_eq!(queue_size_get(h), 64);

        for i in 0..3 {
            dispatch_wire(&WirePenPacket {
                flags: FLAG_IN_PROXIMITY | FLAG_IN_CONTACT,
                x_px: 100.0 + i as f32 * 50.0,
                y_px: 200.0,
                desk_left: 0,
                desk_top: 0,
                desk_width: 1920,
                desk_height: 1080,
                pressure: 1000 * (i + 1),
                buttons: BTN_TIP,
                azimuth: 0,
                altitude: 900,
                twist: 0,
                time_ms: i,
            });
        }
        assert_eq!(queue_packets_ex(h), Some((1, 3)));

        #[repr(C)]
        #[derive(Clone, Copy, Default)]
        struct SimplePkt {
            serial: u32,
            buttons: u32,
            x: i32,
            y: i32,
            pressure: u32,
        }
        assert_eq!(packet_size(lc.lcPktData), std::mem::size_of::<SimplePkt>());

        // Peek first 2 without removing
        let mut peeked = [SimplePkt::default(); 2];
        assert_eq!(packets_read(h, 2, peeked.as_mut_ptr() as *mut u8, false), 2);
        assert_eq!(peeked[0].serial, 1);
        assert_eq!(peeked[0].pressure, 1000);
        assert_eq!(peeked[1].serial, 2);
        assert_eq!(peeked[1].pressure, 2000);

        // Fetch packet #2 by serial (removes #1 and #2, leaving #3)
        let mut one = SimplePkt::default();
        assert!(packet_by_serial(h, 2, &mut one as *mut SimplePkt as *mut u8));
        assert_eq!(one.serial, 2);
        assert_eq!(one.pressure, 2000);
        assert_eq!(queue_packets_ex(h), Some((3, 3)));

        // Pop remaining packet #3
        let mut last = SimplePkt::default();
        assert_eq!(packets_read(h, 4, &mut last as *mut SimplePkt as *mut u8, true), 1);
        assert_eq!(last.serial, 3);
        assert_eq!(last.pressure, 3000);
        assert_eq!(queue_packets_ex(h), None);

        assert!(close(h));
        assert!(!close(h));
    }
}
