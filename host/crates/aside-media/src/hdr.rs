//! FP16 scRGB -> P010 BT.2020 PQ (HDR10, limited range) with scaling, on the GPU.
//! The D3D11 video processor can't do this conversion on NVIDIA (M5.0), so it is two pixel-shader
//! passes into the P010 planes: luma at full size, chroma at half size (average of four samples).
//! scRGB is linear with BT.709 primaries and 1.0 = 80 nits; Windows has already placed SDR
//! content at the SDR white level, so values are absolute and only need PQ encoding.

use std::ffi::c_void;

use windows::core::{s, Result, PCSTR};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{ID3DBlob, D3D11_SRV_DIMENSION_TEXTURE2D, D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::convert::fit_rect;

const HLSL: &str = r#"
Texture2D<float4> src : register(t0);
SamplerState smp : register(s0);
cbuffer C : register(b0) { float2 texel; float2 pad; };
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
V vs(uint id : SV_VertexID) {
    V o; float2 t = float2((id << 1) & 2, id & 2);
    o.uv = t; o.pos = float4(t * float2(2, -2) + float2(-1, 1), 0, 1); return o;
}
static const float3x3 to2020 = {
    0.6274040, 0.3292820, 0.0433136,
    0.0690970, 0.9195400, 0.0113612,
    0.0163916, 0.0880132, 0.8955950 };
float3 pq(float3 nits) {
    float3 y = pow(saturate(nits / 10000.0), 0.1593017578125);
    return pow((0.8359375 + 18.8515625 * y) / (1.0 + 18.6875 * y), 78.84375);
}
// 10-bit limited-range code k, stored in the top bits of a 16-bit UNORM: k * 64 / 65535.
float3 ycbcr(float3 rgb) {
    float3 e = pq(max(mul(to2020, rgb), 0) * 80.0);
    float y = dot(e, float3(0.2627, 0.6780, 0.0593));
    float3 k = float3(64 + 876 * y, 512 + 896 * (e.b - y) / 1.8814, 512 + 896 * (e.r - y) / 1.4746);
    return round(k) * (64.0 / 65535.0);
}
float ps_y(V i) : SV_Target { return ycbcr(src.Sample(smp, i.uv).rgb).x; }
float2 ps_uv(V i) : SV_Target {
    float2 d = texel * 0.5;
    float2 c = ycbcr(src.Sample(smp, i.uv + float2(-d.x, -d.y)).rgb).yz
             + ycbcr(src.Sample(smp, i.uv + float2( d.x, -d.y)).rgb).yz
             + ycbcr(src.Sample(smp, i.uv + float2(-d.x,  d.y)).rgb).yz
             + ycbcr(src.Sample(smp, i.uv + float2( d.x,  d.y)).rgb).yz;
    return c * 0.25;
}
"#;

pub struct HdrConverter {
    ctx: ID3D11DeviceContext,
    vs: ID3D11VertexShader,
    ps_y: ID3D11PixelShader,
    ps_uv: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    cbuf: ID3D11Buffer,
    srvs: Vec<ID3D11ShaderResourceView>,
    /// Per output: (luma RTV, chroma RTV).
    rtvs: Vec<(ID3D11RenderTargetView, ID3D11RenderTargetView)>,
    fit: windows::Win32::Foundation::RECT,
    query: ID3D11Query,
}

fn compile(entry: PCSTR, target: PCSTR) -> Result<ID3DBlob> {
    unsafe {
        let mut code = None;
        let mut errors = None;
        let r = D3DCompile(HLSL.as_ptr().cast(), HLSL.len(), None, None, None, entry, target, 0, 0, &mut code, Some(&mut errors));
        if let Err(e) = r {
            if let Some(b) = errors {
                let msg = std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize());
                tracing::error!("HDR shader: {}", String::from_utf8_lossy(msg));
            }
            return Err(e);
        }
        Ok(code.unwrap())
    }
}

fn bytes(b: &ID3DBlob) -> &[u8] {
    unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()) }
}

impl HdrConverter {
    /// `inputs`: R16G16B16A16_FLOAT with SHADER_RESOURCE; `outputs`: P010 with RENDER_TARGET.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        dev: &ID3D11Device,
        ctx: &ID3D11DeviceContext,
        in_w: u32,
        in_h: u32,
        out_w: u32,
        out_h: u32,
        inputs: &[ID3D11Texture2D],
        outputs: &[ID3D11Texture2D],
    ) -> Result<Self> {
        unsafe {
            let vsb = compile(s!("vs"), s!("vs_5_0"))?;
            let pyb = compile(s!("ps_y"), s!("ps_5_0"))?;
            let puvb = compile(s!("ps_uv"), s!("ps_5_0"))?;
            let (mut vs, mut ps_y, mut ps_uv) = (None, None, None);
            dev.CreateVertexShader(bytes(&vsb), None, Some(&mut vs))?;
            dev.CreatePixelShader(bytes(&pyb), None, Some(&mut ps_y))?;
            dev.CreatePixelShader(bytes(&puvb), None, Some(&mut ps_uv))?;

            let sd = D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                MaxLOD: f32::MAX,
                ..Default::default()
            };
            let mut sampler = None;
            dev.CreateSamplerState(&sd, Some(&mut sampler))?;

            // One output luma pixel in source texture coordinates (for the chroma taps).
            let fit = fit_rect(in_w, in_h, out_w, out_h);
            let texel = [1.0 / (fit.right - fit.left) as f32, 1.0 / (fit.bottom - fit.top) as f32, 0.0, 0.0];
            let bd = D3D11_BUFFER_DESC { ByteWidth: 16, Usage: D3D11_USAGE_IMMUTABLE, BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32, ..Default::default() };
            let init = D3D11_SUBRESOURCE_DATA { pSysMem: texel.as_ptr() as *const c_void, ..Default::default() };
            let mut cbuf = None;
            dev.CreateBuffer(&bd, Some(&init), Some(&mut cbuf))?;

            let mut srvs = Vec::new();
            for t in inputs {
                let d = D3D11_SHADER_RESOURCE_VIEW_DESC {
                    Format: DXGI_FORMAT_R16G16B16A16_FLOAT,
                    ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
                    Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 } },
                };
                let mut v = None;
                dev.CreateShaderResourceView(t, Some(&d), Some(&mut v))?;
                srvs.push(v.unwrap());
            }
            let mut rtvs = Vec::new();
            for t in outputs {
                let view = |format| -> Result<ID3D11RenderTargetView> {
                    let d = D3D11_RENDER_TARGET_VIEW_DESC {
                        Format: format,
                        ViewDimension: D3D11_RTV_DIMENSION_TEXTURE2D,
                        Anonymous: D3D11_RENDER_TARGET_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_RTV { MipSlice: 0 } },
                    };
                    let mut v = None;
                    dev.CreateRenderTargetView(t, Some(&d), Some(&mut v))?;
                    Ok(v.unwrap())
                };
                rtvs.push((view(DXGI_FORMAT_R16_UNORM)?, view(DXGI_FORMAT_R16G16_UNORM)?));
            }
            let mut query = None;
            dev.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut query))?;
            Ok(Self {
                ctx: ctx.clone(),
                vs: vs.unwrap(),
                ps_y: ps_y.unwrap(),
                ps_uv: ps_uv.unwrap(),
                sampler: sampler.unwrap(),
                cbuf: cbuf.unwrap(),
                srvs,
                rtvs,
                fit,
                query: query.unwrap(),
            })
        }
    }

    /// Convert input slot -> output slot and wait until the GPU has finished.
    pub fn convert(&self, input: usize, output: usize) -> Result<()> {
        unsafe {
            let c = &self.ctx;
            let (y, uv) = &self.rtvs[output];
            // PQ black: Y 64, Cb/Cr 512 (10-bit codes in the top bits).
            c.ClearRenderTargetView(y, &[64.0 * 64.0 / 65535.0, 0.0, 0.0, 0.0]);
            c.ClearRenderTargetView(uv, &[512.0 * 64.0 / 65535.0, 512.0 * 64.0 / 65535.0, 0.0, 0.0]);
            c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            c.IASetInputLayout(None);
            c.VSSetShader(&self.vs, None);
            c.PSSetShaderResources(0, Some(&[Some(self.srvs[input].clone())]));
            c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            c.PSSetConstantBuffers(0, Some(&[Some(self.cbuf.clone())]));
            let f = self.fit;
            for (rtv, ps, div) in [(y, &self.ps_y, 1.0f32), (uv, &self.ps_uv, 2.0)] {
                let vp = D3D11_VIEWPORT {
                    TopLeftX: f.left as f32 / div,
                    TopLeftY: f.top as f32 / div,
                    Width: (f.right - f.left) as f32 / div,
                    Height: (f.bottom - f.top) as f32 / div,
                    MinDepth: 0.0,
                    MaxDepth: 1.0,
                };
                c.RSSetViewports(Some(&[vp]));
                c.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                c.PSSetShader(ps, None);
                c.Draw(3, 0);
            }
            c.OMSetRenderTargets(None, None);
            c.PSSetShaderResources(0, Some(&[None]));
            c.End(&self.query);
            c.Flush();
            loop {
                let mut done: i32 = 0;
                let _ = c.GetData(&self.query, Some(&mut done as *mut i32 as *mut c_void), 4, 0);
                if done != 0 {
                    break;
                }
                std::hint::spin_loop();
            }
            Ok(())
        }
    }
}
