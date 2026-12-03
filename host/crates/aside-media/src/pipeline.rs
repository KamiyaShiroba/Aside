//! Capture -> convert/scale -> encode on a dedicated thread; encoded frames go to a sink callback.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{anyhow, Result};
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use crate::capture::{BgraRing, Capture};
use crate::convert::{Converter, Range};
use crate::encode::{self, Codec, Encoder, Event};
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
}

pub struct EncodedFrame {
    /// Annex-B bitstream of one access unit.
    pub data: Vec<u8>,
    pub keyframe: bool,
    /// QPC (100 ns) when the captured frame arrived; for latency stats.
    pub captured_at: i64,
    pub encoded_at: i64,
    pub kind: FrameKind,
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
        let fx = (nx.clamp(0.0, 1.0) * self.frame_w as f32).clamp(self.fit_left as f32, (self.fit_left + self.fit_w) as f32);
        let fy = (ny.clamp(0.0, 1.0) * self.frame_h as f32).clamp(self.fit_top as f32, (self.fit_top + self.fit_h) as f32);
        let mx = (fx - self.fit_left as f32) * self.mon_w as f32 / self.fit_w.max(1) as f32;
        let my = (fy - self.fit_top as f32) * self.mon_h as f32 / self.fit_h.max(1) as f32;
        (
            self.mon_left + (mx as i32).clamp(0, self.mon_w - 1),
            self.mon_top + (my as i32).clamp(0, self.mon_h - 1),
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
    thread: Option<JoinHandle<()>>,
    pub description: String,
    pub geometry: Geometry,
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
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(String, Geometry)>>();
        let (s, i) = (stop.clone(), idr.clone());
        let thread = std::thread::Builder::new()
            .name("aside-video".into())
            .spawn(move || {
                if let Err(e) = run(params, sink, s, i, &ready_tx) {
                    tracing::error!("video pipeline stopped: {e:#}");
                    let _ = ready_tx.send(Err(e));
                }
            })?;
        let (description, geometry) = ready_rx.recv().map_err(|_| anyhow!("video thread exited during start-up"))??;
        Ok(Self { stop, idr, thread: Some(thread), description, geometry })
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
    ready: &mpsc::Sender<Result<(String, Geometry)>>,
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
    let ring = Arc::new(Shared(BgraRing::new(&dev, cw, ch, 4)?));
    let mut nv12 = Vec::new();
    for _ in 0..8 {
        nv12.push(create_texture(&dev, ow, oh, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET.0 as u32)?);
    }
    let range = if p.full_range { Range::Full } else { Range::Limited };
    let conv = Converter::new(&dev, &ctx, cw, ch, ow, oh, p.fps, range, &ring.0.tex, &nv12)?;
    let mut enc = Encoder::new(&dev, adapter.luid, p.codec, ow, oh, p.fps, p.bitrate_kbps * 1000, p.full_range)?;

    let (tx, rx) = mpsc::channel();
    let cap = Capture::start(&dev, &ctx, mon.hmonitor, ring.clone(), tx, p.fps)?;
    let desc = format!(
        "{} {}x{} on {} -> {} {} {}x{}@{} {} kbps ({} range)",
        mon.device_name, cw, ch, adapter.name, enc.name, p.codec.name(), ow, oh, p.fps, p.bitrate_kbps,
        if p.full_range { "full" } else { "limited" }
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
    let _ = ready.send(Ok((desc, geometry)));

    let frame_dur = 10_000_000 / p.fps.max(1) as i64;
    let t0 = now_100ns();
    let mut need_input = 0u32;
    let mut next_nv12 = 0usize;
    let mut last_nv12: Option<usize> = None;
    let mut last_feed = Instant::now() - Duration::from_secs(10);
    let interval = Duration::from_nanos(1_000_000_000 / p.fps.max(1) as u64);
    let mut next_due = Instant::now();
    let mut pending: Option<crate::capture::CapturedFrame> = None;
    let mut inflight: HashMap<i64, (i64, FrameKind)> = HashMap::new();
    let mut last_sample_time = -1i64;
    let mut refines_left = 0u8;
    let mut recent: std::collections::VecDeque<Instant> = std::collections::VecDeque::new();

    while !stop.load(Ordering::Acquire) {
        while let Some(ev) = enc.poll_event()? {
            match ev {
                Event::NeedInput => need_input += 1,
                Event::HaveOutput => {
                    if let Some(f) = enc.take_output()? {
                        let (captured_at, kind) = inflight.remove(&f.sample_time).unwrap_or((0, FrameKind::New));
                        sink(EncodedFrame { data: f.data, keyframe: f.keyframe, captured_at, encoded_at: now_100ns(), kind });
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
                feed(&enc, &idr, &nv12[next_nv12], cf.arrived - t0, frame_dur, &mut last_sample_time, &mut inflight, cf.arrived, FrameKind::New)?;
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
                } else if idle >= REPEAT_AFTER || idr.load(Ordering::Acquire) {
                    Some(FrameKind::KeepAlive)
                } else {
                    None
                };
                if let Some(kind) = kind {
                    let now = now_100ns();
                    feed(&enc, &idr, &nv12[i], now - t0, frame_dur, &mut last_sample_time, &mut inflight, now, kind)?;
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

#[allow(clippy::too_many_arguments)]
fn feed(
    enc: &Encoder,
    idr: &AtomicBool,
    tex: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    mut sample_time: i64,
    dur: i64,
    last: &mut i64,
    inflight: &mut HashMap<i64, (i64, FrameKind)>,
    captured_at: i64,
    kind: FrameKind,
) -> Result<()> {
    if sample_time <= *last {
        sample_time = *last + 1;
    }
    *last = sample_time;
    if idr.swap(false, Ordering::AcqRel) && !enc.force_keyframe() {
        tracing::warn!("encoder refused forced keyframe");
    }
    inflight.insert(sample_time, (captured_at, kind));
    enc.feed(tex, sample_time, dur)?;
    Ok(())
}
