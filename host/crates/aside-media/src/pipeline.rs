//! Capture -> convert/scale -> encode on a dedicated thread; encoded frames go to a sink callback.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_NV12, DXGI_FORMAT_P010};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use crate::capture::{BgraRing, Capture};
use crate::convert::{Converter, Range};
use crate::encode::{self, Codec, Encoder, Event, Hdr10};
use crate::shader::{Mode, ShaderConverter};
use crate::gpu::{self, create_texture, now_100ns, Shared};

#[derive(Clone, Debug)]
pub struct VideoParams {
    /// GDI device name (`\\.\DISPLAY55`); None = primary monitor.
    pub monitor: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub codec: Codec,
    pub full_range: bool,
    /// HEVC Main10 from P010 (fewer colour bands); ignored for H.264.
    pub ten_bit: bool,
    /// Stream HDR10 with this metadata (HEVC only; the display must be in Windows HDR mode).
    pub hdr: Option<Hdr10>,
}

pub struct EncodedFrame {
    /// Annex-B bitstream of one access unit.
    pub data: Vec<u8>,
    pub keyframe: bool,
    /// QPC (100 ns) when the captured frame arrived; for latency stats.
    pub captured_at: i64,
    /// QPC (100 ns) when the frame went into the encoder (after pacing and colour conversion).
    pub fed_at: i64,
    pub encoded_at: i64,
    pub kind: FrameKind,
    /// Stored in this long-term reference slot (the sender remembers its frame number).
    pub ltr_slot: Option<u8>,
    /// Encoded from a long-term reference only, on a recovery request: a receiver that lost
    /// frames since that reference can continue from here without a keyframe.
    pub recovery: bool,
}

/// Why a frame was encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    /// New screen content.
    New,
    /// Same picture re-encoded right after motion stopped, to sharpen it.
    Refine,
    /// Same picture re-encoded to keep the stream alive while nothing changes.
    KeepAlive,
}

/// Where the streamed picture comes from, for mapping client coordinates back to the desktop.
#[derive(Clone, Copy, Debug, Default)]
pub struct Geometry {
    /// Captured monitor in virtual-desktop pixels (physical; process must be DPI aware).
    pub mon_left: i32,
    pub mon_top: i32,
    pub mon_w: i32,
    pub mon_h: i32,
    /// Encoded frame size.
    pub frame_w: i32,
    pub frame_h: i32,
    /// Where the monitor image sits inside the frame (the rest is letterbox).
    pub fit_left: i32,
    pub fit_top: i32,
    pub fit_w: i32,
    pub fit_h: i32,
}

impl Geometry {
    /// Normalised frame coordinates (0..1) -> virtual-desktop pixel on the captured monitor.
    pub fn map(&self, nx: f32, ny: f32) -> (i32, i32) {
        let (x, y) = self.map_f32(nx, ny);
        (x as i32, y as i32)
    }

    /// Sub-pixel virtual-desktop coordinates on the captured monitor (used by Wintab).
    pub fn map_f32(&self, nx: f32, ny: f32) -> (f32, f32) {
        let fx = (nx.clamp(0.0, 1.0) * self.frame_w as f32).clamp(self.fit_left as f32, (self.fit_left + self.fit_w) as f32);
        let fy = (ny.clamp(0.0, 1.0) * self.frame_h as f32).clamp(self.fit_top as f32, (self.fit_top + self.fit_h) as f32);
        let mx = (fx - self.fit_left as f32) * self.mon_w as f32 / self.fit_w.max(1) as f32;
        let my = (fy - self.fit_top as f32) * self.mon_h as f32 / self.fit_h.max(1) as f32;
        (
            self.mon_left as f32 + mx.clamp(0.0, (self.mon_w - 1).max(0) as f32),
            self.mon_top as f32 + my.clamp(0.0, (self.mon_h - 1).max(0) as f32),
        )
    }

    /// A normalised size (e.g. touch contact axis) -> pixels on the monitor.
    pub fn scale(&self, n: f32) -> i32 {
        (n * self.frame_w as f32 * self.mon_w as f32 / self.fit_w.max(1) as f32) as i32
    }
}

pub struct VideoPipeline {
    stop: Arc<AtomicBool>,
    idr: Arc<AtomicBool>,
    /// Pending recovery request: long-term slot + 1 (0 = none).
    recover: Arc<std::sync::atomic::AtomicU32>,
    /// Capture the mouse cursor into the picture.
    cursor: Arc<AtomicBool>,
    /// Bitrate the encoder should run at, kbps (changed while running, M4.3).
    bitrate: Arc<std::sync::atomic::AtomicU32>,
    thread: Option<JoinHandle<()>>,
    pub description: String,
    pub geometry: Geometry,
    /// Long-term references work: losses can be repaired without a keyframe.
    pub ltr: bool,
}

/// Re-encode the last frame when nothing changed for this long (keeps the stream alive).
const REPEAT_AFTER: Duration = Duration::from_millis(1000);
/// After the picture stops changing, re-encode the last frame this many times...
const REFINE_FRAMES: u8 = 4;
/// ...this long apart. Frames sent while things move are compressed hard; re-encoding the same
/// picture lets the encoder spend the now-idle bitrate on detail (design §5.3).
const REFINE_DELAY: Duration = Duration::from_millis(100);

impl VideoPipeline {
    pub fn start(params: VideoParams, sink: impl FnMut(EncodedFrame) + Send + 'static) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let idr = Arc::new(AtomicBool::new(false));
        let recover = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(String, Geometry, bool)>>();
        let cursor = Arc::new(AtomicBool::new(true));
        let bitrate = Arc::new(std::sync::atomic::AtomicU32::new(params.bitrate_kbps));
        let (s, i, rc, cur, br) = (stop.clone(), idr.clone(), recover.clone(), cursor.clone(), bitrate.clone());
        let thread = std::thread::Builder::new()
            .name("aside-video".into())
            .spawn(move || {
                if let Err(e) = run(params, sink, s, i, rc, cur, br, &ready_tx) {
                    tracing::error!("video pipeline stopped: {e:#}");
                    let _ = ready_tx.send(Err(e));
                }
            })?;
        let (description, geometry, ltr) = ready_rx.recv().map_err(|_| anyhow!("video thread exited during start-up"))??;
        Ok(Self { stop, idr, recover, cursor, bitrate, thread: Some(thread), description, geometry, ltr })
    }

    /// Show or hide the mouse cursor in the picture (hidden while the tablet draws its own).
    pub fn set_cursor(&self, on: bool) {
        self.cursor.store(on, Ordering::Release);
    }

    /// Encode the next frame from long-term reference `slot` (see `EncodedFrame::recovery`).
    pub fn request_recovery(&self, slot: u8) {
        self.recover.store(slot as u32 + 1, Ordering::Release);
    }

    /// New bitrate for the running encoder (applied before the next frame).
    pub fn set_bitrate(&self, kbps: u32) {
        self.bitrate.store(kbps, Ordering::Release);
    }

    pub fn request_idr(&self) {
        self.idr.store(true, Ordering::Release);
    }
}

impl Drop for VideoPipeline {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(
    p: VideoParams,
    mut sink: impl FnMut(EncodedFrame),
    stop: Arc<AtomicBool>,
    idr: Arc<AtomicBool>,
    recover: Arc<std::sync::atomic::AtomicU32>,
    cursor: Arc<AtomicBool>,
    bitrate: Arc<std::sync::atomic::AtomicU32>,
    ready: &mpsc::Sender<Result<(String, Geometry, bool)>>,
) -> Result<()> {
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    encode::startup()?;
    let (adapters, monitors) = gpu::enumerate()?;
    let mon = match &p.monitor {
        Some(name) => monitors.iter().find(|m| m.device_name.eq_ignore_ascii_case(name)),
        None => monitors.iter().find(|m| m.rect.left == 0 && m.rect.top == 0),
    }
    .or(monitors.first())
    .ok_or_else(|| anyhow!("no monitor found"))?;
    let adapter = &adapters[mon.adapter_index as usize];
    let (dev, ctx) = gpu::create_device(&adapter.adapter)?;

    let (cw, ch) = Capture::item_size(mon.hmonitor)?;
    let (ow, oh) = (p.width & !1, p.height & !1);
    // HDR10 (M5.1): FP16 capture, our PQ shader, HEVC Main10 with HDR metadata.
    let hdr = p.codec == Codec::Hevc && p.hdr.is_some();
    let ring = Arc::new(Shared(BgraRing::with_format(&dev, cw, ch, 4, hdr)?));
    let mut nv12 = Vec::new();
    let ten_bit = (p.ten_bit || hdr) && p.codec == Codec::Hevc;
    let yuv_format = if ten_bit { DXGI_FORMAT_P010 } else { DXGI_FORMAT_NV12 };
    for _ in 0..8 {
        nv12.push(create_texture(&dev, ow, oh, yuv_format, D3D11_BIND_RENDER_TARGET.0 as u32)?);
    }
    let range = if p.full_range { Range::Full } else { Range::Limited };
    // P010 always comes from our shader: the video processor scales it wrong (M5.3).
    let conv = if hdr {
        Conv::Shader(ShaderConverter::new(&dev, &ctx, Mode::Hdr10, cw, ch, ow, oh, &ring.0.tex, &nv12)?)
    } else if ten_bit {
        Conv::Shader(ShaderConverter::new(&dev, &ctx, Mode::Sdr { full_range: p.full_range }, cw, ch, ow, oh, &ring.0.tex, &nv12)?)
    } else {
        Conv::Vp(Converter::new(&dev, &ctx, cw, ch, ow, oh, p.fps, range, &ring.0.tex, &nv12)?)
    };
    let meta = p.hdr.filter(|_| hdr);
    let mut enc = Encoder::new(&dev, adapter.luid, p.codec, ow, oh, p.fps, p.bitrate_kbps * 1000, p.full_range, ten_bit, meta)?;

    let (tx, rx) = mpsc::channel();
    let cap = Capture::start(&dev, &ctx, mon.hmonitor, ring.clone(), tx, p.fps, hdr)?;
    let desc = format!(
        "{} {}x{} on {} -> {} {} {}x{}@{} {} kbps ({} range, {})",
        mon.device_name, cw, ch, adapter.name, enc.name, p.codec.name(), ow, oh, p.fps, p.bitrate_kbps,
        if p.full_range && !hdr { "full" } else { "limited" }, if hdr { "10-bit HDR10" } else if ten_bit { "10-bit" } else { "8-bit" }
    );
    tracing::info!("video: {desc}");
    let fit = crate::convert::fit_rect(cw, ch, ow, oh);
    let geometry = Geometry {
        mon_left: mon.rect.left,
        mon_top: mon.rect.top,
        mon_w: mon.rect.right - mon.rect.left,
        mon_h: mon.rect.bottom - mon.rect.top,
        frame_w: ow as i32,
        frame_h: oh as i32,
        fit_left: fit.left,
        fit_top: fit.top,
        fit_w: fit.right - fit.left,
        fit_h: fit.bottom - fit.top,
    };
    let ltr = enc.ltr;
    if ltr {
        tracing::info!("long-term references on ({} slots, one every {LTR_EVERY} frames)", crate::encode::LTR_SLOTS);
    }
    let _ = ready.send(Ok((desc, geometry, ltr)));
    let mut lt = LtrState::default();

    let frame_dur = 10_000_000 / p.fps.max(1) as i64;
    let t0 = now_100ns();
    let mut need_input = 0u32;
    let mut next_nv12 = 0usize;
    let mut last_nv12: Option<usize> = None;
    let mut last_feed = Instant::now() - Duration::from_secs(10);
    let interval = Duration::from_nanos(1_000_000_000 / p.fps.max(1) as u64);
    let mut next_due = Instant::now();
    let mut pending: Option<crate::capture::CapturedFrame> = None;
    let mut inflight: HashMap<i64, Inflight> = HashMap::new();
    let mut last_sample_time = -1i64;
    let mut refines_left = 0u8;
    let mut recent: std::collections::VecDeque<Instant> = std::collections::VecDeque::new();

    let mut cursor_on = true;
    let mut kbps_now = p.bitrate_kbps;
    while !stop.load(Ordering::Acquire) {
        let kbps = bitrate.load(Ordering::Acquire);
        if kbps != kbps_now {
            let ok = enc.set_bitrate(kbps * 1000);
            tracing::info!("encoder bitrate {kbps_now} -> {kbps} kbps{}", if ok { "" } else { " (not accepted)" });
            kbps_now = kbps;
        }
        let want_cursor = cursor.load(Ordering::Acquire);
        if want_cursor != cursor_on {
            cap.set_cursor(want_cursor);
            cursor_on = want_cursor;
            tracing::info!("cursor in picture: {want_cursor}");
        }
        while let Some(ev) = enc.poll_event()? {
            match ev {
                Event::NeedInput => need_input += 1,
                Event::HaveOutput => {
                    if let Some(f) = enc.take_output()? {
                        let x = inflight.remove(&f.sample_time).unwrap_or(Inflight { captured_at: 0, fed_at: 0, kind: FrameKind::New, ltr_slot: None, recovery: false });
                        sink(EncodedFrame {
                            data: f.data,
                            keyframe: f.keyframe,
                            captured_at: x.captured_at,
                            fed_at: x.fed_at,
                            encoded_at: now_100ns(),
                            kind: x.kind,
                            ltr_slot: x.ltr_slot,
                            recovery: x.recovery && !f.keyframe,
                        });
                    }
                }
                Event::Other(_) => {}
            }
        }

        // Keep only the newest captured frame; it stays pending until its slot is due
        // (never dropped just because it arrived a little early).
        while let Ok(cf) = rx.try_recv() {
            if let Some(old) = pending.replace(cf) {
                let old: crate::capture::CapturedFrame = old;
                ring.0.release(old.slot);
            }
        }

        // Deadline pacing: one frame per `interval` on average, early by up to a quarter interval,
        // and never more than `fps` frames in any 1 s window (the client's decoder queue backs up
        // if we exceed the negotiated rate; we measured 60.6 fps before a client stall).
        let now_i = Instant::now();
        while recent.front().is_some_and(|t| now_i.duration_since(*t) >= Duration::from_secs(1)) {
            recent.pop_front();
        }
        let paced = now_i + interval / 4 >= next_due && recent.len() < p.fps.max(1) as usize;
        let mut fed = false;
        if need_input > 0 && paced {
            if let Some(cf) = pending.take() {
                // Motion again: back to normal rate control before encoding new content.
                enc.set_quality_boost(false);
                conv.convert(cf.slot, next_nv12)?;
                ring.0.release(cf.slot);
                feed(&enc, &idr, &recover, &mut lt, &nv12[next_nv12], cf.arrived - t0, frame_dur, &mut last_sample_time, &mut inflight, cf.arrived, FrameKind::New)?;
                last_nv12 = Some(next_nv12);
                next_nv12 = (next_nv12 + 1) % nv12.len();
                refines_left = REFINE_FRAMES;
                fed = true;
            } else if let Some(i) = last_nv12 {
                let idle = last_feed.elapsed();
                let kind = if refines_left > 0 && idle >= REFINE_DELAY {
                    refines_left -= 1;
                    // Static picture: spend the idle bandwidth on detail.
                    enc.set_quality_boost(true);
                    Some(FrameKind::Refine)
                } else if idle >= REPEAT_AFTER || idr.load(Ordering::Acquire) || recover.load(Ordering::Acquire) != 0 {
                    Some(FrameKind::KeepAlive)
                } else {
                    None
                };
                if let Some(kind) = kind {
                    let now = now_100ns();
                    feed(&enc, &idr, &recover, &mut lt, &nv12[i], now - t0, frame_dur, &mut last_sample_time, &mut inflight, now, kind)?;
                    fed = true;
                }
            }
        }
        if fed {
            need_input -= 1;
            last_feed = Instant::now();
            recent.push_back(last_feed);
            // Advance the schedule; if we fell behind (static screen, stall), restart from now.
            next_due = (next_due + interval).max(last_feed - interval / 2);
        } else if inflight.is_empty() && pending.is_none() {
            // Nothing to encode or collect: sleep until a new frame arrives or the next
            // refine / keep-alive is due. Wakes immediately on new content (no added latency).
            let idle = last_feed.elapsed();
            let next = if refines_left > 0 { REFINE_DELAY } else { REPEAT_AFTER };
            // Capped at 5 ms so a keyframe request (IDR flag) is noticed quickly.
            let wait = next.saturating_sub(idle).clamp(Duration::from_millis(1), Duration::from_millis(5));
            if let Ok(cf) = rx.recv_timeout(wait) {
                pending = Some(cf);
            }
        } else {
            // Waiting for the encoder (or for the pacing slot): poll briefly.
            std::thread::sleep(Duration::from_micros(500));
        }
    }
    if let Some(cf) = pending.take() {
        ring.0.release(cf.slot);
    }
    cap.stop();
    enc.shutdown();
    tracing::info!("video pipeline stopped ({} frames dropped at capture)", cap.dropped.load(Ordering::Relaxed));
    Ok(())
}

/// A frame in the encoder.
struct Inflight {
    captured_at: i64,
    fed_at: i64,
    kind: FrameKind,
    ltr_slot: Option<u8>,
    recovery: bool,
}

/// Long-term reference marking: one frame every LTR_EVERY, slots in turn.
#[derive(Default)]
struct LtrState {
    since_mark: u32,
    next_slot: u32,
}

/// A frame is kept as long-term reference this often (about 0.2 s at 144 fps): a recovery
/// frame then reaches back at most this far.
const LTR_EVERY: u32 = 30;

#[allow(clippy::too_many_arguments)]
fn feed(
    enc: &Encoder,
    idr: &AtomicBool,
    recover: &std::sync::atomic::AtomicU32,
    lt: &mut LtrState,
    tex: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    mut sample_time: i64,
    dur: i64,
    last: &mut i64,
    inflight: &mut HashMap<i64, Inflight>,
    captured_at: i64,
    kind: FrameKind,
) -> Result<()> {
    if sample_time <= *last {
        sample_time = *last + 1;
    }
    *last = sample_time;
    let mut ltr_slot = None;
    let mut recovery = false;
    if idr.swap(false, Ordering::AcqRel) {
        if !enc.force_keyframe() {
            tracing::warn!("encoder refused forced keyframe");
        }
        recover.store(0, Ordering::Release);
        // A keyframe empties the reference buffers: keep it as long-term reference right away.
        if enc.ltr && enc.mark_ltr(0) {
            ltr_slot = Some(0);
            lt.next_slot = 1;
            lt.since_mark = 0;
        }
    } else if let r @ 1.. = recover.swap(0, Ordering::AcqRel) {
        recovery = enc.use_ltr(r - 1);
        if !recovery {
            tracing::warn!("encoder refused long-term reference recovery");
        }
    }
    if enc.ltr && ltr_slot.is_none() && !recovery {
        lt.since_mark += 1;
        if lt.since_mark >= LTR_EVERY && enc.mark_ltr(lt.next_slot) {
            ltr_slot = Some(lt.next_slot);
            lt.next_slot = (lt.next_slot + 1) % crate::encode::LTR_SLOTS;
            lt.since_mark = 0;
        }
    }
    inflight.insert(sample_time, Inflight { captured_at, fed_at: now_100ns(), kind, ltr_slot: ltr_slot.map(|s| s as u8), recovery });
    enc.feed(tex, sample_time, dur)?;
    Ok(())
}

/// RGB -> YUV: the video processor for 8-bit SDR, our shader for P010 (10-bit SDR, HDR10).
enum Conv {
    Vp(Converter),
    Shader(ShaderConverter),
}

impl Conv {
    fn convert(&self, input: usize, output: usize) -> windows::core::Result<()> {
        match self {
            Conv::Vp(c) => c.convert(input, output),
            Conv::Shader(c) => c.convert(input, output),
        }
    }
}
