//! Windows.Graphics.Capture of a whole monitor into a small ring of our own BGRA textures.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use windows::core::{factory, IInspectable, Interface, Result};
use windows::Foundation::TypedEventHandler;
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

use windows::Foundation::TimeSpan;

use crate::animate::{Stamps, STAMP_PIXEL};
use crate::gpu::{create_texture, now_100ns, Shared};

pub struct BgraRing {
    pub tex: Vec<ID3D11Texture2D>,
    busy: Vec<AtomicBool>,
}

impl BgraRing {
    pub fn new(dev: &ID3D11Device, w: u32, h: u32, n: usize) -> Result<Self> {
        let bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        let mut tex = Vec::new();
        let mut busy = Vec::new();
        for _ in 0..n {
            tex.push(create_texture(dev, w, h, DXGI_FORMAT_B8G8R8A8_UNORM, bind)?);
            busy.push(AtomicBool::new(false));
        }
        Ok(Self { tex, busy })
    }
    fn acquire(&self) -> Option<usize> {
        (0..self.busy.len()).find(|&i| {
            self.busy[i]
                .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
        })
    }
    pub fn release(&self, i: usize) {
        self.busy[i].store(false, Ordering::Release);
    }
}

pub struct CapturedFrame {
    pub slot: usize,
    /// When the animation drew this frame's content (QPC, 100 ns), if probing.
    pub drawn: Option<i64>,
    /// When DWM produced the frame (QPC, 100 ns).
    pub frame_time: i64,
    /// When our FrameArrived handler ran (QPC, 100 ns).
    pub arrived: i64,
}

pub struct Capture {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    pub dropped: Arc<AtomicU64>,
    pub min_interval_ok: bool,
}

impl Capture {
    pub fn item_size(hmon: HMONITOR) -> Result<(u32, u32)> {
        let item = item_for_monitor(hmon)?;
        let s = item.Size()?;
        Ok((s.Width as u32, s.Height as u32))
    }

    pub fn start(
        dev: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        hmon: HMONITOR,
        ring: Arc<Shared<BgraRing>>,
        tx: Sender<CapturedFrame>,
        stamps: Option<Arc<Stamps>>,
        min_interval_100ns: i64,
    ) -> Result<Self> {
        let item = item_for_monitor(hmon)?;
        let size = item.Size()?;
        let dxgi: IDXGIDevice = dev.cast()?;
        let rt_dev: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
            &rt_dev,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            // 4 buffers: with 2, any short stall in the callback makes WGC skip frames (see m0-report).
            std::env::var("M0_POOL").ok().and_then(|v| v.parse().ok()).unwrap_or(4),
            size,
        )?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(true);
        // Without this WGC caps delivery at ~60 fps (Windows 11 24H2+ API).
        let min_interval_ok = session
            .SetMinUpdateInterval(TimeSpan { Duration: min_interval_100ns })
            .is_ok();

        // 1x1 staging texture to read the stamp pixel back (probe mode only).
        let staging = match stamps {
            Some(_) => unsafe {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: 1,
                    Height: 1,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_STAGING,
                    BindFlags: 0,
                    CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
                    MiscFlags: 0,
                };
                let mut t = None;
                dev.CreateTexture2D(&desc, None, Some(&mut t))?;
                t.map(Shared)
            },
            None => None,
        };

        let dropped = Arc::new(AtomicU64::new(0));
        let ring_w = size.Width as u32;
        let ring_h = size.Height as u32;
        let ctx = Shared(ctx.clone());
        let pool_cb = pool.clone();
        let dropped_cb = dropped.clone();
        pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
            move |_, _| {
                let frame = pool_cb.TryGetNextFrame()?;
                let arrived = now_100ns();
                let frame_time = frame.SystemRelativeTime()?.Duration;
                let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
                let src: ID3D11Texture2D = unsafe { access.GetInterface()? };
                let mut desc = D3D11_TEXTURE2D_DESC::default();
                unsafe { src.GetDesc(&mut desc) };
                if desc.Width != ring_w || desc.Height != ring_h {
                    dropped_cb.fetch_add(1, Ordering::Relaxed);
                } else if let Some(slot) = ring.0.acquire() {
                    unsafe { ctx.0.CopyResource(&ring.0.tex[slot], &src) };
                    let drawn = match (&stamps, &staging) {
                        (Some(st), Some(stg)) => unsafe { read_stamp(&ctx.0, &src, &stg.0).and_then(|px| st.lookup(px)) },
                        _ => None,
                    };
                    let _ = tx.send(CapturedFrame { slot, drawn, frame_time, arrived });
                } else {
                    dropped_cb.fetch_add(1, Ordering::Relaxed);
                }
                frame.Close()?;
                Ok(())
            },
        ))?;
        session.StartCapture()?;
        Ok(Self { session, pool, dropped, min_interval_ok })
    }

    pub fn stop(&self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

/// Copy the stamp pixel to a staging texture and read it (blocks until the GPU copy is done).
unsafe fn read_stamp(ctx: &ID3D11DeviceContext, src: &ID3D11Texture2D, staging: &ID3D11Texture2D) -> Option<[u8; 4]> {
    let (x, y) = STAMP_PIXEL;
    let b = D3D11_BOX { left: x, top: y, front: 0, right: x + 1, bottom: y + 1, back: 1 };
    ctx.CopySubresourceRegion(staging, 0, 0, 0, 0, src, 0, Some(&b));
    let mut m = D3D11_MAPPED_SUBRESOURCE::default();
    ctx.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut m)).ok()?;
    let px = *(m.pData as *const [u8; 4]);
    ctx.Unmap(staging, 0);
    Some(px)
}

fn item_for_monitor(hmon: HMONITOR) -> Result<GraphicsCaptureItem> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    unsafe { interop.CreateForMonitor(hmon) }
}
