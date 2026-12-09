//! Encodes a few seconds of the virtual display as HEVC Main10 (P010) and reports what came out.
use aside_media::{pipeline::VideoParams, pipeline::VideoPipeline, gpu, Codec};
use std::sync::{Arc, Mutex};

fn main() -> anyhow::Result<()> {
    aside_media::encode::startup()?;
    let monitor = gpu::display_by_adapter_string("Virtual Display Driver");
    let (w, h, hz) = monitor.as_deref().and_then(gpu::display_mode).unwrap_or((1920, 1080, 60));
    let frames = Arc::new(Mutex::new(Vec::<(usize, bool, Vec<u8>)>::new()));
    let f2 = frames.clone();
    let p = VideoPipeline::start(
        VideoParams { monitor, width: w & !1, height: h & !1, fps: hz, bitrate_kbps: 40_000, codec: Codec::Hevc, full_range: false, ten_bit: true, hdr: None },
        move |f| f2.lock().unwrap().push((f.data.len(), f.keyframe, f.data.iter().take(64).copied().collect())),
    )?;
    println!("{}", p.description);
    std::thread::sleep(std::time::Duration::from_secs(3));
    drop(p);
    let fr = frames.lock().unwrap();
    println!("{} frames, {} keyframes", fr.len(), fr.iter().filter(|f| f.1).count());
    if let Some(k) = fr.iter().find(|f| f.1) {
        // SPS NAL (type 33): general_profile_idc is the low 5 bits of the byte after the
        // profile_space/tier byte.
        let d = &k.2;
        for i in 0..d.len().saturating_sub(8) {
            if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 && (d[i + 3] >> 1) & 0x3f == 33 {
                println!("SPS general_profile_idc = {} (1 = Main, 2 = Main10)", d[i + 6] & 0x1f);
                break;
            }
        }
    }
    Ok(())
}
