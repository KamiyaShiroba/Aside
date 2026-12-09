//! Checks input coordinate mapping on this machine: starts the video pipeline on the virtual
//! display (to get the real Geometry), moves the cursor with the same code the input thread uses,
//! and reads back where Windows put it. Restores the cursor afterwards.

use aside_media::{gpu, Codec, VideoParams, VideoPipeline};
use windows::Win32::Foundation::POINT;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, GetSystemMetrics, SetCursorPos, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN};

fn cursor() -> (i32, i32) {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p).unwrap() };
    (p.x, p.y)
}

fn main() -> anyhow::Result<()> {
    aside_input::set_dpi_aware();
    let monitor = std::env::var("ASIDE_MONITOR").ok().or_else(|| gpu::display_by_adapter_string("Virtual Display Driver"));
    let pipe = VideoPipeline::start(
        VideoParams { monitor, width: 1920, height: 1080, fps: 60, bitrate_kbps: 8000, codec: Codec::Hevc, full_range: false, ten_bit: false, hdr: None },
        |_| {},
    )?;
    let g = pipe.geometry;
    println!("{}", pipe.description);
    println!("geometry: {g:?}");
    unsafe {
        println!(
            "virtual screen: ({},{}) {}x{}",
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN)
        );
    }
    let saved = cursor();
    for (nx, ny) in [(0.5f32, 0.5f32), (0.1, 0.1), (0.75, 0.8), (0.9, 0.9)] {
        let want = g.map(nx, ny);
        aside_input::mouse_move_abs(want.0, want.1);
        std::thread::sleep(std::time::Duration::from_millis(50));
        let got = cursor();
        println!("n=({nx:.2},{ny:.2}) want {want:?} got {got:?} diff ({},{})", got.0 - want.0, got.1 - want.1);
        unsafe { SetCursorPos(want.0, want.1).ok() };
        std::thread::sleep(std::time::Duration::from_millis(50));
        println!("    SetCursorPos -> {:?}", cursor());
    }
    // Synthetic pen hover: where does Windows put the cursor for a given ptPixelLocation?
    let (vx, vy) = unsafe { (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN)) };
    let mut pen = aside_input::Pen::new(aside_input::PenCursor::WindowsPen)?;
    let want = g.map(0.5, 0.5);
    for (label, pt) in [("absolute", want), ("virtual-desktop-relative", (want.0 - vx, want.1 - vy))] {
        pen.event(aside_input::Phase::Hover, pt.0, pt.1, aside_input::PenState::default());
        std::thread::sleep(std::time::Duration::from_millis(100));
        let got = cursor();
        println!("pen hover {label}: sent {pt:?}, cursor {got:?}, diff from target ({},{})", got.0 - want.0, got.1 - want.1);
        pen.leave();
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    drop(pen);
    unsafe { SetCursorPos(saved.0, saved.1).ok() };
    Ok(())
}
