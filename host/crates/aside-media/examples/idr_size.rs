//! Keyframe vs P-frame sizes on the virtual display at a given resolution / bitrate, with a
//! detailed (text-like noise) picture on screen. ASIDE_W / ASIDE_H / ASIDE_KBPS override.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use aside_media::{gpu, Codec, FrameKind, VideoParams, VideoPipeline};
use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

extern "system" fn wndproc(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(h, m, w, l) }
}

/// HEVC NAL unit types of an Annex-B access unit.
fn nal_types(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            out.push((d[i + 3] >> 1) & 0x3f);
            i += 3;
        } else {
            i += 1;
        }
        if out.len() > 12 { break; }
    }
    out
}

/// general_tier_flag, general_profile_idc, general_level_idc from the first HEVC SPS.
fn sps_level(d: &[u8]) -> Option<(u8, u8, u8)> {
    let mut i = 0;
    while i + 4 < d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 && ((d[i + 3] >> 1) & 0x3f) == 33 {
            // strip emulation-prevention bytes from the next ~32 bytes
            let mut raw = Vec::new();
            let mut j = i + 3;
            let mut zeros = 0;
            while j < d.len() && raw.len() < 32 {
                let b = d[j];
                if zeros >= 2 && b == 3 { zeros = 0; j += 1; continue; }
                zeros = if b == 0 { zeros + 1 } else { 0 };
                raw.push(b);
                j += 1;
            }
            // raw: [nal hdr 2][vps_id/max_sub_layers/nesting 1][space,tier,profile 1][compat 4][constraints 6][level 1]
            let ptl = raw[3];
            return Some(((ptl >> 5) & 1, ptl & 0x1f, raw[14]));
        }
        i += 1;
    }
    None
}

fn env(k: &str, d: u32) -> u32 {
    std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d)
}

fn main() -> anyhow::Result<()> {
    unsafe {
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let (w, h, kbps) = (env("ASIDE_W", 3200), env("ASIDE_H", 2160), env("ASIDE_KBPS", 50_000));
    let monitor = gpu::display_by_adapter_string("Virtual Display Driver");
    let (_, mons) = gpu::enumerate()?;
    let rect = mons.iter().find(|m| Some(&m.device_name) == monitor.as_ref()).map(|m| m.rect).expect("virtual display");

    // Full-screen fine-grained noise over the whole virtual display (worst case for keyframes),
    // with a small moving strip so P-frames exist.
    std::thread::spawn(move || unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: w!("AsideIdrNoise"), ..Default::default() };
        RegisterClassW(&class);
        let (ww, wh) = (rect.right - rect.left, rect.bottom - rect.top);
        let hwnd = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, w!("AsideIdrNoise"), w!("n"), WS_POPUP | WS_VISIBLE, rect.left, rect.top, ww, wh, None, None, Some(hinst.into()), None).unwrap();
        let mut seed = 0x9E37_79B9u32;
        // Text-like: mostly white with dark specks (closer to a page of text than pure noise).
        let tex: Vec<u8> = (0..ww * wh)
            .flat_map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let v = if seed % 7 == 0 { (seed >> 8) as u8 & 0x7F } else { 245 };
                [v, v, v, 0]
            })
            .collect();
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: ww, biHeight: -wh, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
            ..Default::default()
        };
        let hdc = GetDC(Some(hwnd));
        SetDIBitsToDevice(hdc, 0, 0, ww as u32, wh as u32, 0, 0, 0, wh as u32, tex.as_ptr() as *const _, &bmi, DIB_RGB_COLORS);
        let mut x = 0;
        let mut msg = MSG::default();
        for it in 0..1000 {
            if (150..300).contains(&it) { std::thread::sleep(Duration::from_millis(8)); continue; } // pause -> refine + boost
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            let r = windows::Win32::Foundation::RECT { left: x, top: 0, right: x + 40, bottom: 40 };
            let b = CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x0000FF));
            FillRect(hdc, &r, b);
            let _ = DeleteObject(b.into());
            x = (x + 10) % 400;
            std::thread::sleep(Duration::from_millis(8));
        }
        ReleaseDC(Some(hwnd), hdc);
        let _ = DestroyWindow(hwnd);
    });
    std::thread::sleep(Duration::from_millis(500));

    let log: Arc<Mutex<Vec<(FrameKind, usize, bool, Vec<u8>, Vec<u8>)>>> = Default::default();
    let l = log.clone();
    let pipe = VideoPipeline::start(
        VideoParams { monitor, width: w, height: h, fps: 60, bitrate_kbps: kbps, codec: Codec::Hevc, full_range: false, ten_bit: false, hdr: None },
        move |f| { let types = nal_types(&f.data); let head = f.data.iter().take(400).copied().collect(); l.lock().unwrap().push((f.kind, f.data.len(), f.keyframe, types, head)) },
    )?;
    println!("{}", pipe.description);
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(1500));
        pipe.request_idr();
    }
    std::thread::sleep(Duration::from_millis(1000));
    drop(pipe);
    let log = log.lock().unwrap();
    let per_frame = kbps as usize * 1000 / 8 / 60;
    let p: Vec<usize> = log.iter().filter(|e| !e.2 && e.0 == FrameKind::New).map(|e| e.1).collect();
    let k: Vec<usize> = log.iter().filter(|e| e.2).map(|e| e.1).collect();
    for (i, e) in log.iter().filter(|e| e.2).enumerate() {
        println!("keyframe #{i} NAL types: {:?}  (32=VPS 33=SPS 34=PPS 35=AUD 39/40=SEI 19/20=IDR 21=CRA 1=P-slice)", e.3);
    }
    if let Some(p) = log.iter().find(|e| !e.2 && e.0 == FrameKind::New) { println!("a P-frame NAL types: {:?}", p.3); }
    for (i, e) in log.iter().enumerate() {
        if e.0 == FrameKind::Refine { println!("frame {i} Refine {} B NAL {:?}", e.1, e.3); }
        if let Some((tier, profile, level)) = sps_level(&e.4) {
            println!("frame {i} {:?} key={} SPS: profile_idc {profile}, tier {}, level {:.1}", e.0, e.2, if tier == 1 { "High" } else { "Main" }, level as f64 / 30.0);
        }
    }
    println!("budget per frame at {kbps} kbps: {per_frame} B");
    println!("P-frames: {} avg {} B max {} B", p.len(), p.iter().sum::<usize>() / p.len().max(1), p.iter().max().unwrap_or(&0));
    for s in &k {
        let pkts = s.div_ceil(1376);
        println!("keyframe {s} B = {:.1}x budget, {pkts} data packets -> {} FEC block(s){}", *s as f64 / per_frame as f64, pkts.div_ceil(212), if pkts > 4 * 212 { "  ** >4 blocks: FEC switched OFF for this frame **" } else { "" });
    }
    Ok(())
}
