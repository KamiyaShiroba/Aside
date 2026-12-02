//! BGRA -> NV12 (BT.709, limited range for now) on the GPU with the D3D11 video processor.

use std::ffi::c_void;
use std::mem::ManuallyDrop;

use windows::core::{Interface, Result};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

pub struct Converter {
    ctx: ID3D11DeviceContext,
    vctx: ID3D11VideoContext,
    vp: ID3D11VideoProcessor,
    in_views: Vec<ID3D11VideoProcessorInputView>,
    out_views: Vec<ID3D11VideoProcessorOutputView>,
    query: ID3D11Query,
}

impl Converter {
    pub fn new(
        dev: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        w: u32,
        h: u32,
        fps: u32,
        inputs: &[ID3D11Texture2D],
        outputs: &[ID3D11Texture2D],
    ) -> Result<Self> {
        unsafe {
            let vdev: ID3D11VideoDevice = dev.cast()?;
            let vctx: ID3D11VideoContext = ctx.cast()?;
            let rate = DXGI_RATIONAL { Numerator: fps, Denominator: 1 };
            let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
                InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
                InputFrameRate: rate,
                InputWidth: w,
                InputHeight: h,
                OutputFrameRate: rate,
                OutputWidth: w,
                OutputHeight: h,
                Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
            };
            let enumr = vdev.CreateVideoProcessorEnumerator(&desc)?;
            let vp = vdev.CreateVideoProcessor(&enumr, 0)?;

            let vctx1: ID3D11VideoContext1 = vctx.cast()?;
            vctx1.VideoProcessorSetStreamColorSpace1(&vp, 0, DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709);
            vctx1.VideoProcessorSetOutputColorSpace1(&vp, DXGI_COLOR_SPACE_YCBCR_STUDIO_G22_LEFT_P709);
            vctx.VideoProcessorSetStreamFrameFormat(&vp, 0, D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE);
            vctx.VideoProcessorSetStreamAutoProcessingMode(&vp, 0, false.into());

            let mut in_views = Vec::new();
            for t in inputs {
                let d = D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC {
                    FourCC: 0,
                    ViewDimension: D3D11_VPIV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_INPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPIV { MipSlice: 0, ArraySlice: 0 },
                    },
                };
                let mut v = None;
                vdev.CreateVideoProcessorInputView(t, &enumr, &d, Some(&mut v))?;
                in_views.push(v.unwrap());
            }
            let mut out_views = Vec::new();
            for t in outputs {
                let d = D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC {
                    ViewDimension: D3D11_VPOV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_VIDEO_PROCESSOR_OUTPUT_VIEW_DESC_0 {
                        Texture2D: D3D11_TEX2D_VPOV { MipSlice: 0 },
                    },
                };
                let mut v = None;
                vdev.CreateVideoProcessorOutputView(t, &enumr, &d, Some(&mut v))?;
                out_views.push(v.unwrap());
            }

            let mut query = None;
            dev.CreateQuery(
                &D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 },
                Some(&mut query),
            )?;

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
            let r = self.vctx.VideoProcessorBlt(
                &self.vp,
                &self.out_views[output],
                0,
                std::slice::from_ref(&stream),
            );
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
