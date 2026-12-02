//! A small always-on-top window with a moving bar, so the captured monitor changes every frame.
//! (WGC only delivers frames when something on screen changes.)

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, DeleteObject, FillRect, GetDC, ReleaseDC};
use windows::Win32::Graphics::Direct3D11::ID3D11Texture2D;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::*;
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
    /// Number of frames the animation produced.
    pub produced: AtomicI64,
}

impl Stamps {
    pub fn new() -> Self {
        Self {
            seq: (0..RING).map(|_| AtomicI64::new(-1)).collect(),
            time: (0..RING).map(|_| AtomicI64::new(0)).collect(),
            produced: AtomicI64::new(0),
        }
    }
    fn record(&self, seq: u32, t: i64) {
        self.produced.fetch_add(1, Ordering::Relaxed);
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

/// Render like a real app: D3D11 flip-model swap chain, Present(1) every vsync, whole window = stamp colour.
unsafe fn run_d3d(hwnd: HWND, ww: i32, wh: i32, adapter: &IDXGIAdapter1, stop: &AtomicBool, stamps: &Stamps) -> windows::core::Result<()> {
    let (dev, ctx) = crate::gpu::create_device(adapter)?;
    let factory: IDXGIFactory2 = adapter.GetParent()?;
    let desc = DXGI_SWAP_CHAIN_DESC1 {
        Width: ww as u32,
        Height: wh as u32,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
        BufferCount: 2,
        SwapEffect: DXGI_SWAP_EFFECT_FLIP_DISCARD,
        Scaling: DXGI_SCALING_STRETCH,
        ..Default::default()
    };
    let sc = factory.CreateSwapChainForHwnd(&dev, hwnd, &desc, None, None)?;
    let mut seq: u32 = 1;
    let mut msg = MSG::default();
    while !stop.load(Ordering::Relaxed) {
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let bb: ID3D11Texture2D = sc.GetBuffer(0)?;
        let mut rtv = None;
        dev.CreateRenderTargetView(&bb, None, Some(&mut rtv))?;
        let (r, g, b) = ((seq >> 16) & 0xFF, (seq >> 8) & 0xFF, seq & 0xFF);
        ctx.ClearRenderTargetView(rtv.as_ref().unwrap(), &[r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0, 1.0]);
        stamps.record(seq, crate::gpu::now_100ns());
        sc.Present(1, DXGI_PRESENT(0)).ok()?;
        seq = (seq + 1) & 0x00FF_FFFF;
    }
    Ok(())
}

pub fn spawn(
    monitor: RECT,
    stop: Arc<AtomicBool>,
    stamps: Arc<Stamps>,
    d3d_adapter: Option<crate::gpu::Shared<IDXGIAdapter1>>,
) -> JoinHandle<()> {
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
        if let Some(a) = &d3d_adapter {
            if let Err(e) = run_d3d(hwnd, ww, wh, &a.0, &stop, &stamps) {
                eprintln!("d3d animation failed: {e}");
            }
            let _ = DestroyWindow(hwnd);
            let _ = timeEndPeriod(1);
            return;
        }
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
