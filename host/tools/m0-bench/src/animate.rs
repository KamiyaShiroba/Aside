//! A small always-on-top window with a moving bar, so the captured monitor changes every frame.
//! (WGC only delivers frames when something on screen changes.)

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, GetDC, ReleaseDC};
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Window offset inside the monitor, and the stamp pixel we read back in the capture.
pub const WIN_OFFSET: i32 = 100;
pub const STAMP_PIXEL: (u32, u32) = (WIN_OFFSET as u32 + 8, WIN_OFFSET as u32 + 8);
const RING: usize = 4096;

/// Draw times keyed by a 24-bit sequence number painted into a 16x16 "stamp" block.
pub struct Stamps {
    seq: Vec<AtomicI64>,
    time: Vec<AtomicI64>,
}

impl Stamps {
    pub fn new() -> Self {
        Self {
            seq: (0..RING).map(|_| AtomicI64::new(-1)).collect(),
            time: (0..RING).map(|_| AtomicI64::new(0)).collect(),
        }
    }
    fn record(&self, seq: u32, t: i64) {
        let i = seq as usize % RING;
        self.time[i].store(t, Ordering::Relaxed);
        self.seq[i].store(seq as i64, Ordering::Release);
    }
    /// `bgra` = the stamp pixel as read back from the captured frame.
    pub fn lookup(&self, bgra: [u8; 4]) -> Option<i64> {
        let seq = ((bgra[2] as u32) << 16) | ((bgra[1] as u32) << 8) | bgra[0] as u32;
        let i = seq as usize % RING;
        (self.seq[i].load(Ordering::Acquire) == seq as i64).then(|| self.time[i].load(Ordering::Relaxed))
    }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(hwnd, msg, w, l) }
}

pub fn spawn(monitor: RECT, stop: Arc<AtomicBool>, stamps: Arc<Stamps>) -> JoinHandle<()> {
    std::thread::spawn(move || unsafe {
        let _ = timeBeginPeriod(1);
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("AsideM0Anim"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let (ww, wh) = (640, 360);
        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            w!("AsideM0Anim"),
            w!("Aside M0"),
            WS_POPUP | WS_VISIBLE,
            monitor.left + WIN_OFFSET,
            monitor.top + WIN_OFFSET,
            ww,
            wh,
            None,
            None,
            Some(hinst.into()),
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("animate window failed: {e}");
                return;
            }
        };
        let mut x = 0;
        let mut seq: u32 = 1;
        let mut msg = MSG::default();
        while !stop.load(Ordering::Relaxed) {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let hdc = GetDC(Some(hwnd));
            let bg = CreateSolidBrush(COLORREF(0x00202020));
            let fg = CreateSolidBrush(COLORREF(0x00FFFFFF ^ ((x as u32 * 4) & 0xFF)));
            // COLORREF is 0x00BBGGRR; R,G,B carry the sequence number's bytes.
            let (r, g, b) = ((seq >> 16) & 0xFF, (seq >> 8) & 0xFF, seq & 0xFF);
            let stamp = CreateSolidBrush(COLORREF((b << 16) | (g << 8) | r));
            stamps.record(seq, crate::gpu::now_100ns());
            FillRect(hdc, &RECT { left: 0, top: 0, right: ww, bottom: wh }, bg);
            FillRect(hdc, &RECT { left: x, top: 24, right: x + 40, bottom: wh }, fg);
            FillRect(hdc, &RECT { left: 0, top: 0, right: 16, bottom: 16 }, stamp);
            let _ = DeleteObject(bg.into());
            let _ = DeleteObject(fg.into());
            let _ = DeleteObject(stamp.into());
            seq = (seq + 1) & 0x00FF_FFFF;
            ReleaseDC(Some(hwnd), hdc);
            x = (x + 8) % (ww - 40);
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        let _ = DestroyWindow(hwnd);
        let _ = timeEndPeriod(1);
    })
}
