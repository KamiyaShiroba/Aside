//! Where do injected synthetic touch/pen points actually land?
//! A nearly transparent topmost window covers the whole virtual desktop for a few seconds and
//! records every WM_POINTER* message; we inject at known targets and look for a hit near each.
//! (Other pointer sources, e.g. a running dev host, may add messages; we only look for hits
//! near our own targets.)

use std::sync::Mutex;
use std::time::Duration;

use aside_input::{Pen, PenState, Phase, Touch};
use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

static SEEN: Mutex<Vec<(i32, i32, u32)>> = Mutex::new(Vec::new());

extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if (0x0245..=0x0247).contains(&m) {
        let x = (lp.0 & 0xFFFF) as i16 as i32;
        let y = ((lp.0 >> 16) & 0xFFFF) as i16 as i32;
        SEEN.lock().unwrap().push((x, y, m));
        return LRESULT(0);
    }
    unsafe { DefWindowProcW(h, m, wp, lp) }
}

fn hit(t: (i32, i32)) -> String {
    let v = std::mem::take(&mut *SEEN.lock().unwrap());
    let near: Vec<_> = v.iter().filter(|(x, y, _)| (x - t.0).abs() <= 3 && (y - t.1).abs() <= 3).collect();
    let kinds: Vec<&str> = near.iter().map(|(_, _, m)| match m { 0x245 => "UPDATE", 0x246 => "DOWN", 0x247 => "UP", _ => "?" }).collect();
    if near.is_empty() {
        let others: Vec<_> = v.iter().take(3).collect();
        format!("MISS ({} other messages, e.g. {:?})", v.len(), others)
    } else {
        format!("HIT {kinds:?}")
    }
}

fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("warn").init();
    aside_input::set_dpi_aware();
    let (vx, vy, vw, vh) = unsafe {
        (GetSystemMetrics(SM_XVIRTUALSCREEN), GetSystemMetrics(SM_YVIRTUALSCREEN), GetSystemMetrics(SM_CXVIRTUALSCREEN), GetSystemMetrics(SM_CYVIRTUALSCREEN))
    };
    println!("virtual screen ({vx},{vy}) {vw}x{vh}");

    std::thread::spawn(move || unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst.into(), lpszClassName: w!("AsidePointerProbe"), ..Default::default() };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("AsidePointerProbe"),
            w!("probe"),
            WS_POPUP | WS_VISIBLE,
            vx, vy, vw, vh,
            None, None, Some(hinst.into()), None,
        )
        .unwrap();
        let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 1, LWA_ALPHA);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
    std::thread::sleep(Duration::from_millis(400));

    // Points on the virtual display (x >= 4000) and on the primary monitor.
    let targets = [(5280, 800), (4200, 200), (1280, 720), (2000, 100)];
    let mut pen = Pen::new(aside_input::PenCursor::WindowsPen)?;
    let mut touch = Touch::new()?;
    for t in targets {
        SEEN.lock().unwrap().clear();
        pen.event(Phase::Hover, t.0, t.1, PenState::default());
        std::thread::sleep(Duration::from_millis(80));
        println!("pen hover  {t:?}: {}", hit(t));
        pen.leave();
        std::thread::sleep(Duration::from_millis(60));
        SEEN.lock().unwrap().clear();
        touch.event(1, Phase::Down, t.0, t.1, 4, 4, 0, 0);
        std::thread::sleep(Duration::from_millis(60));
        touch.event(1, Phase::Up, t.0, t.1, 4, 4, 0, 0);
        std::thread::sleep(Duration::from_millis(60));
        println!("touch tap  {t:?}: {}", hit(t));
    }
    Ok(())
}
