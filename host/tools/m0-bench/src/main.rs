//! Aside M0 spike: measure capture -> convert -> hardware-encode latency on this machine.
//!
//! Usage:
//!   m0-bench --list
//!   m0-bench [--monitor N] [--adapter SUBSTR] [--codec h264|hevc|av1] [--bitrate MBPS]
//!            [--fps N] [--seconds N] [--animate] [--out FILE]

mod animate;
mod capture;
mod convert;
mod encode;
mod gpu;

use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::Result;
use windows::Win32::Graphics::Direct3D11::D3D11_BIND_RENDER_TARGET;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_NV12;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};

use capture::{BgraRing, Capture};
use convert::Converter;
use encode::{Codec, Encoder, Event};
use gpu::{create_texture, now_100ns, Shared};

struct Args {
    list: bool,
    monitor: Option<usize>,
    adapter: Option<String>,
    codec: Codec,
    bitrate_mbps: u32,
    fps: Option<u32>,
    seconds: u64,
    animate: bool,
    animate_d3d: bool,
    no_encode: bool,
    out: String,
}

fn parse_args() -> Args {
    let mut a = Args {
        list: false,
        monitor: None,
        adapter: None,
        codec: Codec::Hevc,
        bitrate_mbps: 40,
        fps: None,
        seconds: 10,
        animate: false,
        animate_d3d: false,
        no_encode: false,
        out: "target/m0-out".into(),
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut v = || it.next().unwrap_or_else(|| panic!("missing value for {k}"));
        match k.as_str() {
            "--list" => a.list = true,
            "--monitor" => a.monitor = Some(v().parse().expect("monitor index")),
            "--adapter" => a.adapter = Some(v().to_lowercase()),
            "--codec" => {
                a.codec = match v().as_str() {
                    "h264" => Codec::H264,
                    "hevc" | "h265" => Codec::Hevc,
                    "av1" => Codec::Av1,
                    o => panic!("unknown codec {o}"),
                }
            }
            "--bitrate" => a.bitrate_mbps = v().parse().expect("bitrate"),
            "--fps" => a.fps = Some(v().parse().expect("fps")),
            "--seconds" => a.seconds = v().parse().expect("seconds"),
            "--animate" => a.animate = true,
            "--animate-d3d" => {
                a.animate = true;
                a.animate_d3d = true
            }
            "--no-encode" => a.no_encode = true,
            "--out" => a.out = v(),
            o => panic!("unknown argument {o}"),
        }
    }
    a
}

#[derive(Default, Clone, Copy)]
struct Timing {
    drawn: Option<i64>,
    frame_time: i64,
    arrived: i64,
    convert_start: i64,
    convert_end: i64,
    submitted: i64,
}

fn pct(v: &mut [f64], p: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    v[((v.len() - 1) as f64 * p).round() as usize]
}

fn report(label: &str, v: &mut Vec<f64>) {
    let avg = if v.is_empty() { f64::NAN } else { v.iter().sum::<f64>() / v.len() as f64 };
    println!(
        "  {label:<28} avg {avg:6.2}  p50 {:6.2}  p95 {:6.2}  p99 {:6.2}  max {:6.2}  (ms)",
        pct(v, 0.5),
        pct(v, 0.95),
        pct(v, 0.99),
        pct(v, 1.0)
    );
}

fn main() -> Result<()> {
    let args = parse_args();
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        RoInitialize(RO_INIT_MULTITHREADED)?;
    }
    encode::startup()?;

    let (adapters, monitors) = gpu::enumerate()?;

    if args.list {
        println!("Adapters:");
        for a in &adapters {
            println!(
                "  [{}] {}{}  (LUID {:08x}:{:08x})",
                a.index,
                a.name,
                if a.software { " [software]" } else { "" },
                a.luid.HighPart,
                a.luid.LowPart
            );
            if !a.software {
                for c in [Codec::H264, Codec::Hevc, Codec::Av1] {
                    let encs = encode::list_encoders(a.luid, c);
                    println!("      {:<6} HW encoders: {}", c.name(), if encs.is_empty() { "-".into() } else { encs.join(", ") });
                }
            }
        }
        println!("Monitors:");
        for m in &monitors {
            let r = m.rect;
            println!(
                "  [{}] {}  {}x{} @ ({},{})  {} Hz  on adapter [{}] {}",
                m.index,
                m.device_name,
                r.right - r.left,
                r.bottom - r.top,
                r.left,
                r.top,
                m.refresh_hz,
                m.adapter_index,
                adapters[m.adapter_index as usize].name
            );
        }
        return Ok(());
    }

    let mon = match args.monitor {
        Some(i) => monitors.get(i).expect("no such monitor"),
        None => monitors
            .iter()
            .find(|m| m.rect.left == 0 && m.rect.top == 0)
            .unwrap_or(&monitors[0]),
    };
    let adapter = match &args.adapter {
        Some(s) => adapters
            .iter()
            .find(|a| a.name.to_lowercase().contains(s))
            .expect("no adapter matches --adapter"),
        None => &adapters[mon.adapter_index as usize],
    };
    let fps = args.fps.unwrap_or(if mon.refresh_hz > 0 { mon.refresh_hz } else { 60 });

    let (dev, ctx) = gpu::create_device(&adapter.adapter)?;
    let (cw, ch) = Capture::item_size(mon.hmonitor)?;
    let (w, h) = (cw & !1, ch & !1);
    println!("Monitor  : [{}] {} {}x{} {} Hz (driven by {})", mon.index, mon.device_name, cw, ch, mon.refresh_hz, adapters[mon.adapter_index as usize].name);
    println!("Device   : {}", adapter.name);
    if mon.adapter_index != adapter.index {
        println!("           (cross-adapter: capture/encode GPU differs from the GPU driving the monitor)");
    }

    // Rings: BGRA copies of captured frames, NV12 inputs for the encoder.
    let ring = Arc::new(Shared(BgraRing::new(&dev, cw, ch, 4)?));
    let mut nv12 = Vec::new();
    for _ in 0..8 {
        nv12.push(create_texture(&dev, w, h, DXGI_FORMAT_NV12, D3D11_BIND_RENDER_TARGET.0 as u32)?);
    }
    let conv = Converter::new(&dev, &ctx, w, h, fps, &ring.0.tex, &nv12)?;

    let bitrate = args.bitrate_mbps * 1_000_000;
    let enc = Encoder::new(&dev, adapter.luid, args.codec, w, h, fps, bitrate)?;
    println!("Encoder  : {} ({} {}x{} @ {} fps, {} Mbps CBR)", enc.name, args.codec.name(), w, h, fps, args.bitrate_mbps);
    println!("Settings : {}", enc.settings_applied.join(", "));

    let stop = Arc::new(AtomicBool::new(false));
    let stamps = args.animate.then(|| Arc::new(animate::Stamps::new()));
    let d3d_adapter = args.animate_d3d.then(|| Shared(adapter.adapter.clone()));
    let anim = stamps.clone().map(|s| animate::spawn(mon.rect, stop.clone(), s, d3d_adapter));
    if anim.is_some() {
        std::thread::sleep(Duration::from_millis(300));
    }

    let (tx, rx) = mpsc::channel();
    // Allow delivery up to 2x the monitor rate; the encoder rate is what we measure.
    let cap = Capture::start(&dev, &ctx, mon.hmonitor, ring.clone(), tx, stamps.clone(), 10_000_000 / (fps as i64 * 2))?;
    println!("WGC      : MinUpdateInterval {}", if cap.min_interval_ok { "set" } else { "NOT supported (capped ~60 fps)" });

    let ext = match args.codec {
        Codec::H264 => "h264",
        Codec::Hevc => "h265",
        Codec::Av1 => "obu",
    };
    let out_path = format!("{}.{}", args.out, ext);
    if let Some(dir) = std::path::Path::new(&out_path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut file = File::create(&out_path).expect("create output file");

    println!("Running {} s{} ...", args.seconds, if args.animate { " with animation" } else { " (move something on screen!)" });

    let frame_dur = 10_000_000 / fps as i64;
    let mut need_input = 0u32;
    let mut next_nv12 = 0usize;
    let mut seq: i64 = 0;
    let mut inflight: HashMap<i64, Timing> = HashMap::new();
    let mut done: Vec<(Timing, i64)> = Vec::new();
    let (mut captured, mut encoded, mut keyframes, mut bytes) = (0u64, 0u64, 0u64, 0u64);
    let mut first_bytes: Option<Vec<u8>> = None;

    // Every captured frame's DWM timestamp, to analyse delivery cadence independent of encoding.
    let mut frame_times: Vec<i64> = Vec::new();
    // Draw times of every captured frame (identifies which app frame the capture contains).
    let mut drawn_seen: Vec<i64> = Vec::new();
    let produced_at_start = stamps.as_ref().map(|s| s.produced.load(Ordering::Relaxed)).unwrap_or(0);

    let t0 = Instant::now();
    let deadline = t0 + Duration::from_secs(args.seconds);
    while args.no_encode && Instant::now() < deadline {
        if let Ok(cf) = rx.recv_timeout(Duration::from_millis(5)) {
            captured += 1;
            frame_times.push(cf.frame_time);
            drawn_seen.extend(cf.drawn);
            ring.0.release(cf.slot);
        }
    }
    while !args.no_encode && Instant::now() < deadline {
        while let Some(ev) = enc.poll_event()? {
            match ev {
                Event::NeedInput => need_input += 1,
                Event::HaveOutput => {
                    if let Some(f) = enc.take_output()? {
                        let now = now_100ns();
                        encoded += 1;
                        bytes += f.data.len() as u64;
                        if f.keyframe {
                            keyframes += 1;
                        }
                        if first_bytes.is_none() {
                            first_bytes = Some(f.data.iter().take(8).copied().collect());
                        }
                        file.write_all(&f.data).expect("write");
                        if let Some(t) = inflight.remove(&f.sample_time) {
                            done.push((t, now));
                        }
                    }
                }
                Event::Other(_) => {}
            }
        }
        if need_input > 0 {
            if let Ok(cf) = rx.try_recv() {
                captured += 1;
                frame_times.push(cf.frame_time);
                drawn_seen.extend(cf.drawn);
                let mut t = Timing { drawn: cf.drawn, frame_time: cf.frame_time, arrived: cf.arrived, ..Default::default() };
                t.convert_start = now_100ns();
                conv.convert(cf.slot, next_nv12)?;
                t.convert_end = now_100ns();
                ring.0.release(cf.slot);
                let st = seq * frame_dur;
                enc.feed(&nv12[next_nv12], st, frame_dur)?;
                t.submitted = now_100ns();
                inflight.insert(st, t);
                seq += 1;
                next_nv12 = (next_nv12 + 1) % nv12.len();
                need_input -= 1;
                continue;
            }
        }
        std::thread::yield_now();
    }
    let elapsed = t0.elapsed().as_secs_f64();
    let produced = stamps.as_ref().map(|s| s.produced.load(Ordering::Relaxed)).unwrap_or(0) - produced_at_start;

    cap.stop();
    stop.store(true, Ordering::Relaxed);
    if let Some(h) = anim {
        let _ = h.join();
    }
    enc.shutdown();

    let ms = |d: i64| d as f64 / 10_000.0;
    let mut draw_cap: Vec<f64> = done.iter().filter_map(|(t, _)| t.drawn.map(|d| ms(t.arrived - d))).collect();
    let mut draw_total: Vec<f64> = done.iter().filter_map(|(t, o)| t.drawn.map(|d| ms(o - d))).collect();
    let mut cap_lat: Vec<f64> = done.iter().map(|(t, _)| ms(t.arrived - t.frame_time)).collect();
    let mut queue: Vec<f64> = done.iter().map(|(t, _)| ms(t.convert_start - t.arrived)).collect();
    let mut convert: Vec<f64> = done.iter().map(|(t, _)| ms(t.convert_end - t.convert_start)).collect();
    let mut encode_lat: Vec<f64> = done.iter().map(|(t, o)| ms(o - t.submitted)).collect();
    let mut total: Vec<f64> = done.iter().map(|(t, o)| ms(o - t.frame_time)).collect();

    println!();
    println!("Results ({elapsed:.1} s):");
    if produced > 0 {
        let mut d = drawn_seen.clone();
        d.sort_unstable();
        d.dedup();
        let mut ft = frame_times.clone();
        ft.sort_unstable();
        ft.dedup();
        println!(
            "  content: app produced {produced} frames ({:.1} fps); captures {} / distinct timestamps {} / distinct app frames seen {} ({:.1}% of produced)",
            produced as f64 / elapsed,
            frame_times.len(),
            ft.len(),
            d.len(),
            d.len() as f64 * 100.0 / produced as f64
        );
    }
    if frame_times.len() > 2 {
        let period = 1000.0 / fps as f64;
        let mut iv: Vec<f64> = frame_times.windows(2).map(|w| ms(w[1] - w[0])).collect();
        let late = iv.iter().filter(|&&d| d > period * 1.5).count();
        let early = iv.iter().filter(|&&d| d < period * 0.5).count();
        println!(
            "  capture cadence: {:.1} fps delivered; interval vs {period:.2} ms period: {late} gaps > 1.5x, {early} < 0.5x",
            captured as f64 / elapsed
        );
        // Coarse histogram in units of the refresh period.
        let mut buckets = [0usize; 6];
        for d in &iv {
            let k = ((d / period).round() as usize).min(5);
            buckets[k] += 1;
        }
        println!("  interval histogram (x period): 0:{} 1:{} 2:{} 3:{} 4:{} 5+:{}", buckets[0], buckets[1], buckets[2], buckets[3], buckets[4], buckets[5]);
        report("frame interval", &mut iv);
    }
    println!(
        "  frames captured {captured}, encoded {encoded} ({:.1} fps), dropped at capture {}, keyframes {keyframes}",
        encoded as f64 / elapsed,
        cap.dropped.load(Ordering::Relaxed)
    );
    println!("  actual bitrate {:.1} Mbps, output {out_path}", bytes as f64 * 8.0 / elapsed / 1e6);
    if let Some(b) = first_bytes {
        println!("  first bytes {:02x?} (Annex-B start code expected 00 00 00 01 / 00 00 01)", b);
    }
    if !draw_cap.is_empty() {
        println!("  stamped frames: {} of {}", draw_cap.len(), done.len());
        report("app draw -> capture callback", &mut draw_cap);
    }
    report("SystemRelativeTime -> callback", &mut cap_lat);
    report("callback -> encoder pickup", &mut queue);
    report("BGRA->NV12 convert (GPU)", &mut convert);
    report("encode (submit -> bitstream)", &mut encode_lat);
    report("SystemRelativeTime -> bitstr.", &mut total);
    if !draw_total.is_empty() {
        report("TOTAL app draw -> bitstream", &mut draw_total);
    }
    Ok(())
}
