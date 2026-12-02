//! BGRA -> NV12 with scaling on the GPU (D3D11 video processor).
//! The source keeps its aspect ratio inside the output; the rest is black (letterbox/pillarbox).

use std::ffi::c_void;
use std::mem::ManuallyDrop;

use windows::core::{Interface, Result};
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Range {
    Limited,
    Full,
}

pub struct Converter {
    ctx: ID3D11DeviceContext,
    vctx: ID3D11VideoContext,
    vp: ID3D11VideoProcessor,
    in_views: Vec<ID3D11VideoProcessorInputView>,
    out_views: Vec<ID3D11VideoProcessorOutputView>,
    query: ID3D11Query,
}

/// Largest rect with the source aspect ratio centred in the output (even coordinates).
pub fn fit_rect(sw: u32, sh: u32, ow: u32, oh: u32) -> RECT {
    let (sw, sh, ow, oh) = (sw as u64, sh as u64, ow as u64, oh as u64);
    let (w, h) = if sw * oh > sh * ow { (ow, sh * ow / sw) } else { (sw * oh / sh, oh) };
    let (w, h) = (w & !1, h & !1);
    let x = ((ow - w) / 2) & !1;
    let y = ((oh - h) / 2) & !1;
    RECT { left: x as i32, top: y as i32, right: (x + w) as i32, bottom: (y + h) as i32 }
}

impl Converter {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        dev: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        in_w: u32,
        in_h: u32,
        out_w: u32,
        out_h: u32,
        fps: u32,
        range: Range,
        inputs: &[ID3D11Texture2D],
        outputs: &[ID3D11Texture2D],
    ) -> Result<Self> {
        unsafe {
            let vdev: ID3D11VideoDevice = dev.cast()?;
            let vctx: ID3D11VideoContext = ctx.cast()?;
            let rate = DXGI_RATIONAL { Numerator: fps.max(1), Denominator: 1 };
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: in_w,
                InputHeight: in_h,
                OutputFrameRate: rate,
                OutputWidth: out_w,
                OutputHeight: out_h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let enumr = vdev.CreateVideoProcessorEnumerator(&desc)?;
            let vp = vdev.CreateVideoProcessor(&enumr, 0)?;

            let vctx1: ID3D11VideoContext1 = vctx.cast()?;
            vctx1.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            vctx1.VideoProcessorSetOutputColorSpace1(
                &vp,
                match range {
                    Range::Limited => DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709,
                    Range::Full => DXGI_COLOR_SPACE_YCBCR_FULL_G22_LEFT_P709,
                },
            );
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false.into());

            let src = RECT { left: 0, top: 0, right: in_w as i32, bottom: in_h as i32 };
            let dst = fit_rect(in_w, in_h, out_w, out_h);
            let full = RECT { left: 0, top: 0, right: out_w as i32, bottom: out_h as i32 };
            vctx.VideoProcessorSetStreamSourceRect(&vp, 0, true.into(), Some(&src));
            vctx.VideoProcessorSetStreamDestRect(&vp, 0, true.into(), Some(&dst));
            vctx.VideoProcessorSetOutputTargetRect(&vp, true.into(), Some(&full));
            let black = D3D11_VIDEO_COLOR { Anonymous: D3D11_VIDEO_COLOR_0 { RGBA: D3D11_VIDEO_COLOR_RGBA { R: 0.0, G: 0.0, B: 0.0, A: 1.0 } } };
            vctx.VideoProcessorSetOutputBackgroundColor(&vp, false.into(), &black);

            let mut in_views = Vec::new();
            for t in inputs {
                let d = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 } },
                };
                let mut v = None;
                vdev.CreateVideoProcessorInputView(t, &enumr, &d, Some(&mut v))?;
                in_views.push(v.unwrap());
            }
            let mut out_views = Vec::new();
            for t in outputs {
                let d = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 } },
                };
                let mut v = None;
                vdev.CreateVideoProcessorOutputView(t, &enumr, &d, Some(&mut v))?;
                out_views.push(v.unwrap());
            }
            let mut query = None;
            dev.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut query))?;
            Ok(Self { ctx: ctx.clone(), vctx, vp, in_views, out_views, query: query.unwrap() })
        }
    }

    /// Convert input slot -> output slot and wait until the GPU has finished.
    pub fn convert(&self, input: usize, output: usize) -> Result<()> {
        unsafe {
            let mut stream = D3D11_VIDEO_PROCESSOR_STREAM {
                Enable: true.into(),
                pInputSurface: ManuallyDrop::new(Some(self.in_views[input].clone())),
                ..Default::default()
            };
            let r = self.vctx.VideoProcessorBlt(&self.vp, &self.out_views[output], 0, std::slice::from_ref(&stream));
            ManuallyDrop::drop(&mut stream.pInputSurface);
            r?;
            self.ctx.End(&self.query);
            self.ctx.Flush();
            loop {
                let mut done: i32 = 0;
                let _ = self.ctx.GetData(&self.query, Some(&mut done as *mut i32 as *mut c_void), 4, 0);
                if done != 0 {
                    break;
                }
                std::hint::spin_loop();
            }
            Ok(())
        }
    }
}
