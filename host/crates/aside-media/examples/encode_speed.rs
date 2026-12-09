//! Encode time (frame into the encoder -> bitstream out) on the virtual display at its native
//! size, for each QualityVsSpeed value given (default: 0 33 66). Move a window on the virtual
//! display while it runs for realistic content.
use std::sync::mpsc;
use std::time::Duration;

use aside_media::{gpu, Codec, EncodedFrame, FrameKind, VideoParams, VideoPipeline};

fn main() -> anyhow::Result<()> {
    let values: Vec<String> = std::env::args().skip(1).collect();
    let values = if values.is_empty() { vec!["0".into(), "33".into(), "66".into()] } else { values };
    let monitor = gpu::display_by_adapter_string("Virtual Display Driver");
    let (w, h, hz) = monitor.as_deref().and_then(gpu::display_mode).unwrap_or((1920, 1080, 60));
    println!("{monitor:?} {w}x{h}@{hz}");
    for v in values {
        std::env::set_var("ASIDE_ENC_SPEED", &v);
        let (tx, rx) = mpsc::channel::<EncodedFrame>();
        let p = VideoPipeline::start(
            VideoParams { monitor: monitor.clone(), width: w & !1, height: h & !1, fps: hz, bitrate_kbps: 60_000, codec: Codec::Hevc, full_range: false, ten_bit: false, hdr: None },
            move |f| { let _ = tx.send(f); },
        )?;
        // Keep the encoder busy: a keep-alive / refine frame every so often is not enough, so ask
        // for keyframes and rely on screen motion for P-frames.
        let mut enc = Vec::new();
        let start = std::time::Instant::now();
        while start.elapsed() < Duration::from_secs(4) {
            if let Ok(f) = rx.recv_timeout(Duration::from_millis(50)) {
                if f.fed_at > 0 && f.kind == FrameKind::New || f.kind == FrameKind::KeepAlive {
                    enc.push((f.encoded_at - f.fed_at) as f64 / 10_000.0);
                }
            }
            if enc.len() % 20 == 0 { p.request_idr(); }
        }
        drop(p);
        enc.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let pct = |q: f64| enc.get(((enc.len() as f64 - 1.0) * q) as usize).copied().unwrap_or(f64::NAN);
        println!("QualityVsSpeed {v:>3}: {} frames, encode p50 {:.2} ms, p90 {:.2} ms", enc.len(), pct(0.5), pct(0.9));
    }
    Ok(())
}
