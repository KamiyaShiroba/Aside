//! Windows.Graphics.Capture of a whole monitor into a small ring of our own BGRA textures.
//! The FrameArrived callback only does a GPU copy (never blocks); see docs/m0-report.md.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use windows::core::{factory, IInspectable, Interface, Result};
use windows::Foundation::{TimeSpan, TypedEventHandler};
use windows::Graphics::Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession};
use windows::Graphics::DirectX::Direct3D11::IDirect3DDevice;
use windows::Graphics::DirectX::DirectXPixelFormat;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_R16G16B16A16_FLOAT};
use windows::Win32::Graphics::Dxgi::IDXGIDevice;
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::WinRT::Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess};
use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;

use crate::gpu::{create_texture, now_100ns, Shared};

pub struct BgraRing {
    pub tex: Vec<ID3D11Texture2D>,
    busy: Vec<AtomicBool>,
}

impl BgraRing {
    pub fn new(dev: &ID3D11Device, w: u32, h: u32, n: usize) -> Result<Self> {
        Self::with_format(dev, w, h, n, false)
    }

    /// `hdr`: FP16 scRGB textures (what WGC gives for an HDR display) instead of BGRA8.
    pub fn with_format(dev: &ID3D11Device, w: u32, h: u32, n: usize, hdr: bool) -> Result<Self> {
        let format = if hdr { DXGI_FORMAT_R16G16B16A16_FLOAT } else { DXGI_FORMAT_B8G8R8A8_UNORM };
        let bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        let mut tex = Vec::new();
        let mut busy = Vec::new();
        for _ in 0..n {
            tex.push(create_texture(dev, w, h, format, bind)?);
            busy.push(AtomicBool::new(false));
        }
        Ok(Self { tex, busy })
    }
    fn acquire(&self) -> Option<usize> {
        (0..self.busy.len()).find(|&i| self.busy[i].compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_ok())
    }
    pub fn release(&self, i: usize) {
        self.busy[i].store(false, Ordering::Release);
    }
}

pub struct CapturedFrame {
    pub slot: usize,
    pub arrived: i64,
}

pub struct Capture {
    session: GraphicsCaptureSession,
    pool: Direct3D11CaptureFramePool,
    pub width: u32,
    pub height: u32,
    pub dropped: Arc<AtomicU64>,
}

impl Capture {
    pub fn item_size(hmon: HMONITOR) -> Result<(u32, u32)> {
        let s = item_for_monitor(hmon)?.Size()?;
        Ok((s.Width as u32, s.Height as u32))
    }

    pub fn start(
        dev: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        hmon: HMONITOR,
        ring: Arc<Shared<BgraRing>>,
        tx: Sender<CapturedFrame>,
        max_fps: u32,
        hdr: bool,
    ) -> Result<Self> {
        let item = item_for_monitor(hmon)?;
        let size = item.Size()?;
        let format = if hdr { DirectXPixelFormat::R16G16B16A16Float } else { DirectXPixelFormat::B8G8R8A8UIntNormalized };
        let dxgi: IDXGIDevice = dev.cast()?;
        let rt_dev: IDirect3DDevice = unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi)? }.cast()?;
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&rt_dev, format, 4, size)?;
        let session = pool.CreateCaptureSession(&item)?;
        let _ = session.SetIsBorderRequired(false);
        let _ = session.SetIsCursorCaptureEnabled(true);
        // Allow up to 2x the target rate; the encoder loop paces anyway.
        let _ = session.SetMinUpdateInterval(TimeSpan { Duration: 10_000_000 / (max_fps.max(1) as i64 * 2) });

        let dropped = Arc::new(AtomicU64::new(0));
        let (w, h) = (size.Width as u32, size.Height as u32);
        let ctx = Shared(ctx.clone());
        let pool_cb = pool.clone();
        let dropped_cb = dropped.clone();
        pool.FrameArrived(&TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(move |_, _| {
            let frame = pool_cb.TryGetNextFrame()?;
            let arrived = now_100ns();
            let access: IDirect3DDxgiInterfaceAccess = frame.Surface()?.cast()?;
            let src: ID3D11Texture2D = unsafe { access.GetInterface()? };
            let mut desc = D3D11_TEXTURE2D_DESC::default();
            unsafe { src.GetDesc(&mut desc) };
            if desc.Width != w || desc.Height != h {
                dropped_cb.fetch_add(1, Ordering::Relaxed);
            } else if let Some(slot) = ring.0.acquire() {
                unsafe { ctx.0.CopyResource(&ring.0.tex[slot], &src) };
                if tx.send(CapturedFrame { slot, arrived }).is_err() {
                    ring.0.release(slot);
                }
            } else {
                dropped_cb.fetch_add(1, Ordering::Relaxed);
            }
            frame.Close()?;
            Ok(())
        }))?;
        session.StartCapture()?;
        Ok(Self { session, pool, width: w, height: h, dropped })
    }

    /// Draw the mouse cursor into captured frames (off while the tablet draws its own).
    pub fn set_cursor(&self, on: bool) {
        let _ = self.session.SetIsCursorCaptureEnabled(on);
    }

    pub fn stop(&self) {
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

fn item_for_monitor(hmon: HMONITOR) -> Result<GraphicsCaptureItem> {
    let interop = factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()?;
    unsafe { interop.CreateForMonitor(hmon) }
}
