//! Smoke test: run the pipeline for a few seconds, force an IDR midway, report fps/keyframes/latency.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aside_media::{gpu, Codec, VideoParams, VideoPipeline};

fn main() -> anyhow::Result<()> {
    let monitor = std::env::var("ASIDE_MONITOR").ok().or_else(|| gpu::display_by_adapter_string("Virtual Display Driver"));
    println!("monitor: {monitor:?}");
    let stats = Arc::new(Mutex::new((0u32, 0u32, 0u64, Vec::<f64>::new(), Vec::<u8>::new())));
    let s = stats.clone();
    let pipe = VideoPipeline::start(
        VideoParams { monitor, width: 1920, height: 1080, fps: 60, bitrate_kbps: 16000, codec: Codec::Hevc, full_range: false, ten_bit: false, hdr: None },
        move |f| {
            let mut st = s.lock().unwrap();
            st.0 += 1;
            if f.keyframe {
                st.1 += 1;
            }
            st.2 += f.data.len() as u64;
            if f.captured_at > 0 {
                st.3.push((f.encoded_at - f.captured_at) as f64 / 10_000.0);
            }
            st.4.extend_from_slice(&f.data);
        },
    )?;
    println!("{}", pipe.description);
    std::thread::sleep(Duration::from_secs(3));
    pipe.request_idr();
    std::thread::sleep(Duration::from_secs(3));
    drop(pipe);
    let mut st = stats.lock().unwrap();
    st.3.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let p50 = st.3.get(st.3.len() / 2).copied().unwrap_or(f64::NAN);
    println!(
        "frames {} ({:.1} fps), keyframes {} (expect >= 2), {:.1} Mbps, capture->encoded p50 {:.2} ms",
        st.0, st.0 as f64 / 6.0, st.1, st.2 as f64 * 8.0 / 6.0 / 1e6, p50
    );
    std::fs::write("target/pipeline-smoke.h265", &st.4)?;
    Ok(())
}
