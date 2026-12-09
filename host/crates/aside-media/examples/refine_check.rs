//! M2.5 check: scrolling noise (hard to compress) on the virtual display for 2 s, then static.
//! Logs every encoded frame (kind + size) and the process CPU while static.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aside_media::{gpu, Codec, FrameKind, VideoParams, VideoPipeline};
use windows::core::w;
use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
use windows::Win32::UI::WindowsAndMessaging::*;

extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

fn cpu_ms() -> f64 {
    let (mut c, mut e, mut k, mut u) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
    unsafe { GetProcessTimes(GetCurrentProcess(), &mut c, &mut e, &mut k, &mut u).unwrap() };
    let t = |f: FILETIME| ((f.dwHighDateTime as u64) << 32 | f.dwLowDateTime as u64) as f64 / 10_000.0;
    t(k) + t(u)
}

fn main() -> anyhow::Result<()> {
    unsafe {
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let monitor = gpu::display_by_adapter_string("Virtual Display Driver");
    let (_, mons) = gpu::enumerate()?;
    let rect = mons.iter().find(|m| Some(&m.device_name) == monitor.as_ref()).map(|m| m.rect).expect("virtual display");

    // Noise animator: 1280x720 window, scrolls for 2 s, then keeps its last image.
    let moving = Arc::new(AtomicBool::new(true));
    let mv = moving.clone();
    std::thread::spawn(move || unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: w!("AsideRefineNoise"), ..Default::default() };
        RegisterClassW(&class);
        let (ww, wh) = (1280i32, 720i32);
        let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("AsideRefineNoise"), w!("noise"), WS_POPUP | WS_VISIBLE, rect.left + 100, rect.top + 100, ww, wh, None, None, Some(hinst.into()), None).unwrap();
        // 2x-wide noise texture, BGRA
        let (tw, th) = (ww * 2, wh);
        let mut seed = 0x1234_5678u32;
        let tex: Vec<u8> = (0..tw * th * 4)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                (seed & 0xFF) as u8
            })
            .collect();
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: tw, biHeight: -th, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let start = Instant::now();
        let mut x = 0;
        let mut msg = MSG::default();
        loop {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            let t = start.elapsed();
            if t < Duration::from_secs(2) || (t > Duration::from_secs(5) && t < Duration::from_secs(6)) {
                let hdc = GetDC(Some(hwnd));
                SetDIBitsToDevice(hdc, 0, 0, ww as u32, wh as u32, x, 0, 0, th as u32, tex.as_ptr() as *const _, &bmi, DIB_RGB_COLORS);
                ReleaseDC(Some(hwnd), hdc);
                x = (x + 7) % ww;
            } else if t < Duration::from_secs(5) {
                mv.store(false, Ordering::Relaxed);
            }
            std::thread::sleep(Duration::from_millis(8));
            if start.elapsed() > Duration::from_secs(8) {
                break;
            }
        }
        let _ = DestroyWindow(hwnd);
    });

    let t0 = Instant::now();
    let log: Arc<Mutex<Vec<(f64, FrameKind, usize, bool, f64)>>> = Default::default();
    let l = log.clone();
    let pipe = VideoPipeline::start(
        VideoParams { monitor, width: std::env::var("ASIDE_W").ok().and_then(|v| v.parse().ok()).unwrap_or(1920), height: std::env::var("ASIDE_H").ok().and_then(|v| v.parse().ok()).unwrap_or(1080), fps: 60, bitrate_kbps: std::env::var("ASIDE_KBPS").ok().and_then(|v| v.parse().ok()).unwrap_or(16000), codec: Codec::Hevc, full_range: false, ten_bit: false, hdr: None },
        move |f| l.lock().unwrap().push((t0.elapsed().as_secs_f64(), f.kind, f.data.len(), f.keyframe, (f.encoded_at - f.captured_at) as f64 / 10_000.0)),
    )?;
    while moving.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(500));
    let (cpu0, w0) = (cpu_ms(), Instant::now());
    std::thread::sleep(Duration::from_millis(2000));
    let cpu_static = (cpu_ms() - cpu0) / w0.elapsed().as_millis() as f64 * 100.0;
    std::thread::sleep(Duration::from_millis(3500));
    drop(pipe);

    let log = log.lock().unwrap();
    let moving_frames: Vec<_> = log.iter().filter(|e| e.1 == FrameKind::New && e.0 > 0.5 && e.0 < 2.0).collect();
    let avg_new = moving_frames.iter().map(|e| e.2).sum::<usize>() / moving_frames.len().max(1);
    println!("while moving: {} new frames, avg {} bytes", moving_frames.len(), avg_new);
    println!("after motion stopped:");
    let stop_t = log.iter().filter(|e| e.1 == FrameKind::New && e.0 < 4.0).map(|e| e.0).fold(0.0, f64::max);
    for e in log.iter().filter(|e| e.0 >= stop_t - 0.05 && e.0 < 4.9) {
        println!("  t={:6.3}s  {:?}{}  {} bytes", e.0, e.1, if e.3 { " (keyframe)" } else { "" }, e.2);
    }
    let lat_moving: Vec<f64> = moving_frames.iter().map(|e| e.4).collect();
    let avg_lat = lat_moving.iter().sum::<f64>() / lat_moving.len().max(1) as f64;
    let resume: Vec<_> = log.iter().filter(|e| e.1 == FrameKind::New && e.0 > 4.9).take(3).collect();
    println!("capture->encoded while moving: avg {avg_lat:.2} ms");
    for e in &resume {
        println!("  resume frame t={:.3}s capture->encoded {:.2} ms", e.0, e.4);
    }
    println!("process CPU while static (2 s): {cpu_static:.2} % of one core");
    Ok(())
}
