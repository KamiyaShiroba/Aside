//! M5.3 colour check: fills the virtual display with colour patches, takes a screenshot on the
//! tablet over adb while it streams, and compares each patch with what it should be.
//!
//!   cargo run --release -p color-check            (SDR; turns Windows HDR off while testing)
//!   cargo run --release -p color-check -- --keep  (keep the patches up afterwards until Enter)
//!
//! The tablet must be streaming the virtual display full screen. The screenshot is in the
//! tablet's composition colour space (its PNG carries the ICC profile): Display P3 when the
//! tablet's colour mode is P3, so expected values are converted from sRGB to it.

mod colour;

use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use aside_media::gpu;
use colour::Space;
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{BeginPaint, CreateSolidBrush, DeleteObject, EndPaint, FillRect, PAINTSTRUCT};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
use windows::Win32::UI::WindowsAndMessaging::*;

const COLS: usize = 12;
const ROWS: usize = 8;
/// Standard deviation inside a patch above which it counts as covered.
const COVERED_SD: f64 = 2.0;

/// 96 patches: a grey ramp (dense near black and white), primaries and secondaries at four
/// levels, the 24 ColorChecker colours (sRGB), and 24 pseudo-random colours.
fn patches() -> Vec<[u8; 3]> {
    let mut p = Vec::new();
    for g in [0u8, 1, 2, 4, 8, 12, 16, 24, 32, 48, 64, 80, 96, 112, 128, 160, 192, 208, 224, 240, 248, 252, 254, 255] {
        p.push([g, g, g]);
    }
    for v in [255u8, 192, 128, 64] {
        for c in [[1, 0, 0], [0, 1, 0], [0, 0, 1], [0, 1, 1], [1, 0, 1], [1, 1, 0]] {
            p.push(c.map(|k: u8| k * v));
        }
    }
    p.extend([
        [115, 82, 68], [194, 150, 130], [98, 122, 157], [87, 108, 67], [133, 128, 177], [103, 189, 170],
        [214, 126, 44], [80, 91, 166], [193, 90, 99], [94, 60, 108], [157, 188, 64], [224, 163, 46],
        [56, 61, 150], [70, 148, 73], [175, 54, 60], [231, 199, 31], [187, 86, 149], [8, 133, 161],
        [243, 243, 242], [200, 200, 200], [160, 160, 160], [122, 122, 121], [85, 85, 85], [52, 52, 52],
    ]);
    let mut s = 0x2545f491u32;
    for _ in 0..24 {
        let mut c = [0u8; 3];
        for v in &mut c {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            *v = (s >> 24) as u8;
        }
        p.push(c);
    }
    p
}

fn cell(i: usize, w: i32, h: i32) -> RECT {
    let (c, r) = ((i % COLS) as i32, (i / COLS) as i32);
    RECT { left: c * w / COLS as i32, top: r * h / ROWS as i32, right: (c + 1) * w / COLS as i32, bottom: (r + 1) * h / ROWS as i32 }
}

extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    unsafe {
        if msg == WM_PAINT {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(h, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(h, &mut rc);
            for (i, c) in patches().iter().enumerate() {
                let br = CreateSolidBrush(COLORREF(c[0] as u32 | (c[1] as u32) << 8 | (c[2] as u32) << 16));
                FillRect(dc, &cell(i, rc.right, rc.bottom), br);
                let _ = DeleteObject(br.into());
            }
            let _ = EndPaint(h, &ps);
            return LRESULT(0);
        }
        DefWindowProcW(h, msg, wp, lp)
    }
}

fn pump(d: Duration) {
    let end = Instant::now() + d;
    while Instant::now() < end {
        unsafe {
            let mut m = MSG::default();
            while PeekMessageW(&mut m, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&m);
                DispatchMessageW(&m);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

fn show(l: &gpu::DisplayLayout) -> Result<HWND> {
    unsafe {
        let inst = GetModuleHandleW(None)?;
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst.into(), lpszClassName: w!("AsideColorCheck"), ..Default::default() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("AsideColorCheck"),
            w!("Aside colour check"),
            WS_POPUP | WS_VISIBLE,
            l.x,
            l.y,
            l.width as i32,
            l.height as i32,
            None,
            None,
            Some(inst.into()),
            None,
        )?;
        // Keep the pointer off the patches.
        let _ = SetCursorPos(l.x - 20, l.y - 20).or_else(|_| SetCursorPos(0, 0));
        Ok(h)
    }
}

struct Shot {
    w: usize,
    h: usize,
    rgba: Vec<u8>,
    space: Space,
    profile: String,
}

fn screenshot() -> Result<Shot> {
    let out = std::process::Command::new("adb").args(["exec-out", "screencap", "-p"]).output().context("running adb")?;
    if !out.status.success() || out.stdout.len() < 1000 {
        bail!("adb screencap failed: {}", String::from_utf8_lossy(&out.stderr));
    }
    let mut r = png::Decoder::new(std::io::Cursor::new(out.stdout)).read_info()?;
    let icc = r.info().icc_profile.as_ref().map(|p| p.to_vec());
    let mut buf = vec![0; r.output_buffer_size().context("png size")?];
    let info = r.next_frame(&mut buf)?;
    if info.bit_depth != png::BitDepth::Eight || info.color_type != png::ColorType::Rgba {
        bail!("unexpected screenshot format {:?} {:?}", info.color_type, info.bit_depth);
    }
    // The profile's description is UTF-16BE in an 'mluc' tag; "P3" in it is enough here.
    let profile = icc
        .map(|p| {
            let s: Vec<u16> = p.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&s).chars().filter(|c| c.is_ascii_graphic() || *c == ' ').collect::<String>()
        })
        .unwrap_or_default();
    let space = if profile.contains("P3") { Space::P3 } else { Space::Srgb };
    let desc = profile.split("  ").map(str::trim).find(|s| s.contains("Gamut") || s.contains("sRGB") || s.contains("P3")).unwrap_or("none").to_string();
    Ok(Shot { w: info.width as usize, h: info.height as usize, rgba: buf, space, profile: desc })
}

/// Mean RGB of the middle 40 % of a patch, and the largest per-channel standard deviation
/// (noise from compression or dithering).
fn sample(s: &Shot, r: RECT) -> ([f64; 3], f64) {
    let (cw, ch) = (r.right - r.left, r.bottom - r.top);
    let (x0, x1) = ((r.left + cw * 3 / 10) as usize, (r.right - cw * 3 / 10) as usize);
    let (y0, y1) = ((r.top + ch * 3 / 10) as usize, (r.bottom - ch * 3 / 10) as usize);
    let mut sum = [0f64; 3];
    let mut sq = [0f64; 3];
    let mut n = 0f64;
    for y in y0..y1.min(s.h) {
        for x in x0..x1.min(s.w) {
            let p = &s.rgba[(y * s.w + x) * 4..];
            for c in 0..3 {
                sum[c] += p[c] as f64;
                sq[c] += (p[c] as f64).powi(2);
            }
            n += 1.0;
        }
    }
    let n = n.max(1.0);
    let mean = sum.map(|v| v / n);
    let sd = (0..3).map(|c| (sq[c] / n - mean[c] * mean[c]).max(0.0).sqrt()).fold(0.0, f64::max);
    (mean, sd)
}

fn main() -> Result<()> {
    let keep = std::env::args().any(|a| a == "--keep");
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let dev = gpu::display_by_adapter_string("Virtual Display Driver").context("virtual display not found")?;
    let layout = gpu::display_layout(&dev).context("virtual display layout")?;
    println!("{dev}: {}x{} @ {} Hz at ({}, {})", layout.width, layout.height, layout.hz, layout.x, layout.y);

    // --hdr: test with Windows HDR on (SDR patches at the SDR white level, streamed as HDR10);
    // otherwise SDR. The switch is put back afterwards.
    let want_hdr = std::env::args().any(|a| a == "--hdr");
    let hdr_was = layout.hdr;
    if hdr_was != want_hdr {
        println!("turning Windows HDR {} for the test (the stream restarts)", if want_hdr { "on" } else { "off" });
        gpu::set_hdr(&dev, want_hdr)?;
        std::thread::sleep(Duration::from_secs(4));
    }
    let result = run(&layout, keep);
    if hdr_was != want_hdr {
        let _ = gpu::set_hdr(&dev, hdr_was);
        println!("Windows HDR back {}", if hdr_was { "on" } else { "off" });
    }
    result
}

fn run(layout: &gpu::DisplayLayout, keep: bool) -> Result<()> {
    let win = show(layout)?;
    // Let the stream settle and the still-frame refinement pass land.
    pump(Duration::from_millis(2500));
    let shot = screenshot();
    if keep {
        println!("patches stay up; press Enter to close");
        let t = std::thread::spawn(|| {
            let mut s = String::new();
            let _ = std::io::stdin().read_line(&mut s);
        });
        while !t.is_finished() {
            pump(Duration::from_millis(100));
        }
    }
    unsafe {
        let _ = DestroyWindow(win);
    }
    let shot = shot?;
    println!("tablet screenshot {}x{}, profile: {} -> compare in {:?}", shot.w, shot.h, shot.profile, shot.space);
    if shot.w * layout.height as usize != shot.h * layout.width as usize {
        println!("warning: screenshot aspect differs from the virtual display; patches may be off");
    }

    let mut rows = Vec::new();
    for (i, c) in patches().iter().enumerate() {
        let r = cell(i, shot.w as i32, shot.h as i32);
        let (got, sd) = sample(&shot, r);
        let want = colour::srgb_in(*c, shot.space);
        let diff = (0..3).map(|k| (got[k] - want[k]).abs()).fold(0.0, f64::max);
        let de = colour::de2000(colour::lab(colour::to_xyz(want, shot.space)), colour::lab(colour::to_xyz(got, shot.space)));
        rows.push((i, *c, want, got, diff, de, sd));
    }
    // A flat patch comes back flat; one with visible noise is covered by something on the
    // tablet (the Aside button, a notification) and is left out of the numbers.
    let covered: Vec<usize> = rows.iter().filter(|r| r.6 > COVERED_SD).map(|r| r.0).collect();
    let ok: Vec<_> = rows.iter().filter(|r| r.6 <= COVERED_SD).collect();
    let n = ok.len().max(1) as f64;
    let max_diff = ok.iter().map(|r| r.4).fold(0.0, f64::max);
    let mean_diff = ok.iter().map(|r| r.4).sum::<f64>() / n;
    let max_de = ok.iter().map(|r| r.5).fold(0.0, f64::max);
    let mean_de = ok.iter().map(|r| r.5).sum::<f64>() / n;
    let over1 = ok.iter().filter(|r| r.4 > 1.0).count();
    println!("{} patches: code error max {max_diff:.2}, mean {mean_diff:.2}, over 1 level: {over1}; ΔE2000 max {max_de:.2}, mean {mean_de:.2}", ok.len());
    // What ideal 8-bit and 10-bit limited-range YCbCr streams would get (rounding only).
    for bits in [8, 10] {
        let errs: Vec<f64> = patches()
            .iter()
            .map(|c| {
                let (want, ideal) = (colour::srgb_in(*c, shot.space), colour::srgb_f_in(colour::ycbcr_round_trip(*c, bits), shot.space));
                // The tablet's screenshot is 8-bit, so compare after rounding like it does.
                (0..3).map(|k| (ideal[k].round() - want[k]).abs()).fold(0.0, f64::max)
            })
            .collect();
        let over = errs.iter().filter(|&&e| e > 1.0).count();
        println!(
            "  ideal {bits}-bit stream: max {:.2}, mean {:.2}, over 1 level: {over}",
            errs.iter().cloned().fold(0.0, f64::max),
            errs.iter().sum::<f64>() / errs.len() as f64
        );
    }
    if !covered.is_empty() {
        println!("left out (covered on the tablet): {covered:?}");
    }
    rows.sort_by(|a, b| b.4.total_cmp(&a.4));
    println!(" #   sRGB in           expected               tablet                 err   ΔE00  noise");
    for (i, c, want, got, diff, de, sd) in rows.iter().take(15) {
        println!(
            "{i:>2}  {:>3} {:>3} {:>3}    {:>6.1} {:>6.1} {:>6.1}   {:>6.1} {:>6.1} {:>6.1}   {diff:>5.2} {de:>5.2} {sd:>5.2}",
            c[0], c[1], c[2], want[0], want[1], want[2], got[0], got[1], got[2]
        );
    }
    // Grey ramp in order: shows range / gamma problems at a glance.
    println!("grey ramp (in -> tablet R G B):");
    for (i, c) in patches().iter().enumerate().take(24) {
        let r = rows.iter().find(|r| r.0 == i).unwrap();
        print!(" {}->{:.1}/{:.1}/{:.1}", c[0], r.3[0], r.3[1], r.3[2]);
        if i % 6 == 5 {
            println!();
        }
    }
    Ok(())
}
