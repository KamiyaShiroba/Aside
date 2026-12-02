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
}

pub struct VideoPipeline {
    stop: Arc<AtomicBool>,
    idr: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    pub description: String,
}

/// Re-encode the last frame when nothing changed for this long (keeps the stream alive).
const REPEAT_AFTER: Duration = Duration::from_millis(1000);

impl VideoPipeline {
    pub fn start(params: VideoParams, sink: impl FnMut(EncodedFrame) + Send + 'static) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let idr = Arc::new(AtomicBool::new(false));
        let (ready_tx, ready_rx) = mpsc::channel::<Result<String>>();
        let (s, i) = (stop.clone(), idr.clone());
        let thread = std::thread::Builder::new()
            .name("aside-video".into())
            .spawn(move || {
                if let Err(e) = run(params, sink, s, i, &ready_tx) {
                    tracing::error!("video pipeline stopped: {e:#}");
                    let _ = ready_tx.send(Err(e));
                }
            })?;
        let description = ready_rx.recv().map_err(|_| anyhow!("video thread exited during start-up"))??;
        Ok(Self { stop, idr, thread: Some(thread), description })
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
    ready: &mpsc::Sender<Result<String>>,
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
    let enc = Encoder::new(&dev, adapter.luid, p.codec, ow, oh, p.fps, p.bitrate_kbps * 1000, p.full_range)?;

    let (tx, rx) = mpsc::channel();
    let cap = Capture::start(&dev, &ctx, mon.hmonitor, ring.clone(), tx, p.fps)?;
    let desc = format!(
        "{} {}x{} on {} -> {} {} {}x{}@{} {} kbps ({} range)",
        mon.device_name, cw, ch, adapter.name, enc.name, p.codec.name(), ow, oh, p.fps, p.bitrate_kbps,
        if p.full_range { "full" } else { "limited" }
    );
    tracing::info!("video: {desc}");
    let _ = ready.send(Ok(desc));

    let frame_dur = 10_000_000 / p.fps.max(1) as i64;
    let min_gap = Duration::from_micros(1_000_000 / p.fps.max(1) as u64 * 9 / 10);
    let t0 = now_100ns();
    let mut need_input = 0u32;
    let mut next_nv12 = 0usize;
    let mut last_nv12: Option<usize> = None;
    let mut last_feed = Instant::now() - Duration::from_secs(10);
    let mut inflight: HashMap<i64, i64> = HashMap::new();
    let mut last_sample_time = -1i64;

    while !stop.load(Ordering::Acquire) {
        while let Some(ev) = enc.poll_event()? {
            match ev {
                Event::NeedInput => need_input += 1,
                Event::HaveOutput => {
                    if let Some(f) = enc.take_output()? {
                        let captured_at = inflight.remove(&f.sample_time).unwrap_or(0);
                        sink(EncodedFrame { data: f.data, keyframe: f.keyframe, captured_at, encoded_at: now_100ns() });
                    }
                }
                Event::Other(_) => {}
            }
        }

        // Keep only the newest captured frame.
        let mut newest = None;
        while let Ok(cf) = rx.try_recv() {
            if let Some(old) = newest.replace(cf) {
                let old: crate::capture::CapturedFrame = old;
                ring.0.release(old.slot);
            }
        }

        let paced = last_feed.elapsed() >= min_gap;
        let mut fed = false;
        if need_input > 0 && paced {
            if let Some(cf) = newest.take() {
                conv.convert(cf.slot, next_nv12)?;
                ring.0.release(cf.slot);
                feed(&enc, &idr, &nv12[next_nv12], cf.arrived - t0, frame_dur, &mut last_sample_time, &mut inflight, cf.arrived)?;
                last_nv12 = Some(next_nv12);
                next_nv12 = (next_nv12 + 1) % nv12.len();
                fed = true;
            } else if let Some(i) = last_nv12 {
                if last_feed.elapsed() >= REPEAT_AFTER || idr.load(Ordering::Acquire) {
                    let now = now_100ns();
                    feed(&enc, &idr, &nv12[i], now - t0, frame_dur, &mut last_sample_time, &mut inflight, now)?;
                    fed = true;
                }
            }
        }
        if let Some(cf) = newest {
            // Not consumed this round (pacing / encoder busy): drop it, a newer one will come.
            ring.0.release(cf.slot);
        }
        if fed {
            need_input -= 1;
            last_feed = Instant::now();
        } else {
            std::thread::sleep(Duration::from_micros(500));
        }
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
    inflight: &mut HashMap<i64, i64>,
    captured_at: i64,
) -> Result<()> {
    if sample_time <= *last {
        sample_time = *last + 1;
    }
    *last = sample_time;
    if idr.swap(false, Ordering::AcqRel) && !enc.force_keyframe() {
        tracing::warn!("encoder refused forced keyframe");
    }
    inflight.insert(sample_time, captured_at);
    enc.feed(tex, sample_time, dur)?;
    Ok(())
}
