//! Long-term reference check: frame sizes of keyframes vs recovery frames vs ordinary frames.
use std::sync::mpsc;
use std::time::Duration;

use aside_media::{gpu, Codec, EncodedFrame, VideoParams, VideoPipeline};

fn main() -> anyhow::Result<()> {
    tracing_subscriber_init();
    let monitor = gpu::display_by_adapter_string("Virtual Display Driver");
    let (w, h, hz) = monitor.as_deref().and_then(gpu::display_mode).unwrap_or((1920, 1080, 60));
    let (tx, rx) = mpsc::channel::<EncodedFrame>();
    let p = VideoPipeline::start(
        VideoParams { monitor, width: w & !1, height: h & !1, fps: hz, bitrate_kbps: 60_000, codec: Codec::Hevc, full_range: false, ten_bit: false, hdr: None },
        move |f| { let _ = tx.send(f); },
    )?;
    println!("{} (ltr {})", p.description, p.ltr);
    let mut n = 0;
    let deadline = std::time::Instant::now() + Duration::from_secs(6);
    while std::time::Instant::now() < deadline {
        if let Ok(f) = rx.recv_timeout(Duration::from_millis(20)) {
            n += 1;
            if f.keyframe || f.recovery || f.ltr_slot.is_some() || n % 25 == 0 {
                println!("frame {n:4}: {:6} B key={} recovery={} ltr_slot={:?} kind={:?}", f.data.len(), f.keyframe, f.recovery, f.ltr_slot, f.kind);
            }
        }
        // Request: a recovery at 2 s and 3 s, a keyframe at 4 s.
        let t = 6.0 - deadline.saturating_duration_since(std::time::Instant::now()).as_secs_f32();
        if (1.99..2.01).contains(&t) || (2.99..3.01).contains(&t) { p.request_recovery(0); }
        if (3.99..4.01).contains(&t) { p.request_idr(); }
    }
    Ok(())
}

fn tracing_subscriber_init() {}
