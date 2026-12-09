//! Stress test for mid-session stream changes: stop and recreate the pipeline many times in one
//! process, alternating parameters (what aside-session does on a bitrate / fps / size change),
//! with keyframe requests right after each start. A use-after-free shows up as a crash.
//! `cargo run --release -p aside-media --example restart_stress [rounds]`

use std::sync::mpsc;
use std::time::{Duration, Instant};

use aside_media::{gpu, Codec, EncodedFrame, VideoParams, VideoPipeline};

fn main() -> anyhow::Result<()> {
    let rounds: usize = std::env::args().nth(1).and_then(|a| a.parse().ok()).unwrap_or(30);
    let monitor = std::env::var("ASIDE_MONITOR").ok().or_else(|| gpu::display_by_adapter_string("Virtual Display Driver"));
    let (w, h, hz) = monitor.as_deref().and_then(gpu::display_mode).unwrap_or((1920, 1080, 60));
    println!("monitor {monitor:?} {w}x{h}@{hz}, {rounds} rounds");
    let variants = [(100_000u32, hz), (20_000, hz), (60_000, 30), (40_000, hz)];
    for round in 0..rounds {
        let (bitrate, fps) = variants[round % variants.len()];
        let (tx, rx) = mpsc::channel::<EncodedFrame>();
        let t = Instant::now();
        let pipe = VideoPipeline::start(
            VideoParams { monitor: monitor.clone(), width: w & !1, height: h & !1, fps, bitrate_kbps: bitrate, codec: Codec::Hevc, full_range: false, ten_bit: false, hdr: None },
            move |f| {
                let _ = tx.send(f);
            },
        )?;
        let started = t.elapsed();
        // Burst of keyframe requests, like the queued feedback after a restart.
        for _ in 0..30 {
            pipe.request_idr();
        }
        let consumer = std::thread::spawn(move || rx.iter().count());
        std::thread::sleep(Duration::from_millis(150 + (round % 3) as u64 * 200));
        let t = Instant::now();
        drop(pipe);
        let stopped = t.elapsed();
        let frames = consumer.join().unwrap();
        println!("round {round}: {bitrate} kbps @{fps}: start {started:?}, {frames} frames, stop {stopped:?}");
    }
    println!("done, no crash");
    Ok(())
}
