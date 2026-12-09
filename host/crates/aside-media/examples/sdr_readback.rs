//! M5.3: what the SDR converter (BGRA sRGB -> BT.709 limited range) writes, read back from the
//! GPU and compared with the BT.709 formulas: the video processor (NV12, P010) and our shader (P010).
use aside_media::convert::{Converter, Range};
use aside_media::gpu::{self, create_texture};
use aside_media::shader::{Mode, ShaderConverter};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const W: u32 = 1920;
const H: u32 = 1080;
const BARS: [[u8; 3]; 16] = [
    [0, 0, 0], [16, 16, 16], [64, 64, 64], [128, 128, 128], [192, 192, 192], [240, 240, 240], [255, 255, 255],
    [255, 0, 0], [0, 255, 0], [0, 0, 255], [128, 0, 0], [0, 128, 0], [0, 0, 128], [255, 255, 0], [0, 255, 255], [255, 0, 255],
];

fn main() -> anyhow::Result<()> {
    let (adapters, _) = gpu::enumerate()?;
    let adapter = adapters.iter().find(|a| a.name.contains("NVIDIA")).unwrap_or(&adapters[0]);
    println!("adapter: {}", adapter.name);
    let (dev, ctx) = gpu::create_device(&adapter.adapter)?;
    let bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
    let src = create_texture(&dev, W, H, DXGI_FORMAT_B8G8R8A8_UNORM, bind)?;
    let mut px = vec![0u8; (W * H * 4) as usize];
    for y in 0..H {
        for x in 0..W {
            let c = BARS[(x * BARS.len() as u32 / W) as usize];
            let i = ((y * W + x) * 4) as usize;
            px[i..i + 4].copy_from_slice(&[c[2], c[1], c[0], 255]);
        }
    }
    unsafe { ctx.UpdateSubresource(&src, 0, None, px.as_ptr().cast(), W * 4, 0) };

    for (name, fmt, bits, shader) in [
        ("video processor NV12", DXGI_FORMAT_NV12, 8u32, false),
        ("video processor P010", DXGI_FORMAT_P010, 10, false),
        ("shader P010 (used for 10-bit)", DXGI_FORMAT_P010, 10, true),
    ] {
        let out = create_texture(&dev, W, H, fmt, D3D11_BIND_RENDER_TARGET.0 as u32)?;
        if shader {
            let conv = ShaderConverter::new(&dev, &ctx, Mode::Sdr { full_range: false }, W, H, W, H, std::slice::from_ref(&src), std::slice::from_ref(&out))?;
            conv.convert(0, 0)?;
        } else {
            let conv = Converter::new(&dev, &ctx, W, H, W, H, 60, Range::Limited, std::slice::from_ref(&src), std::slice::from_ref(&out))?;
            conv.convert(0, 0)?;
        }
        let (y, uv) = read_yuv(&dev, &ctx, &out, bits)?;
        let s = (1u32 << (bits - 8)) as f64;
        println!("\n{name}:\n   RGB in          Y  (expect)   Cb (expect)   Cr (expect)");
        for (i, c) in BARS.iter().enumerate() {
            let x = (W as usize / BARS.len()) * i + W as usize / BARS.len() / 2;
            let row = H as usize / 2;
            let yy = y[row * W as usize + x];
            let k = (row / 2) * W as usize + (x & !1);
            let [r, g, b] = c.map(|v| v as f64 / 255.0);
            let ey = 0.2126 * r + 0.7152 * g + 0.0722 * b;
            let (ecb, ecr) = ((b - ey) / 1.8556, (r - ey) / 1.5748);
            let (ey, ecb, ecr) = ((16.0 + 219.0 * ey) * s, (128.0 + 224.0 * ecb) * s, (128.0 + 224.0 * ecr) * s);
            println!(
                "     {:>3} {:>3} {:>3}     {yy:>4} ({ey:>6.1})  {:>4} ({ecb:>6.1})  {:>4} ({ecr:>6.1})",
                c[0], c[1], c[2], uv[k], uv[k + 1]
            );
        }
    }
    hdr_round_trip(&dev, &ctx)?;
    Ok(())
}

/// HDR10: the same sRGB colours as Windows hands them over with HDR on (scRGB, SDR white at
/// 200 nits), through the HDR10 shader, decoded back (BT.2020 PQ -> linear BT.709) and compared.
fn hdr_round_trip(dev: &ID3D11Device, ctx: &ID3D11DeviceContext) -> anyhow::Result<()> {
    const WHITE: f64 = 200.0;
    let lin = |v: u8| {
        let v = v as f64 / 255.0;
        if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
    };
    let bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
    let src = create_texture(dev, W, H, DXGI_FORMAT_R16G16B16A16_FLOAT, bind)?;
    let mut px = vec![0u16; (W * H * 4) as usize];
    for y in 0..H {
        for x in 0..W {
            let c = BARS[(x * BARS.len() as u32 / W) as usize];
            let i = ((y * W + x) * 4) as usize;
            for k in 0..3 {
                px[i + k] = half::f16_bits((lin(c[k]) * WHITE / 80.0) as f32);
            }
            px[i + 3] = half::f16_bits(1.0);
        }
    }
    unsafe { ctx.UpdateSubresource(&src, 0, None, px.as_ptr().cast(), W * 8, 0) };
    let out = create_texture(dev, W, H, DXGI_FORMAT_P010, D3D11_BIND_RENDER_TARGET.0 as u32)?;
    let conv = ShaderConverter::new(dev, ctx, Mode::Hdr10, W, H, W, H, std::slice::from_ref(&src), std::slice::from_ref(&out))?;
    conv.convert(0, 0)?;
    let (y, uv) = read_yuv(dev, ctx, &out, 10)?;
    // BT.2020 -> BT.709 (linear).
    const M: [[f64; 3]; 3] = [[1.6604910, -0.5876411, -0.0728499], [-0.1245505, 1.1328999, -0.0083494], [-0.0181508, -0.1005789, 1.1187297]];
    let pq_inv = |e: f64| {
        let p = e.clamp(0.0, 1.0).powf(1.0 / 78.84375);
        10000.0 * ((p - 0.8359375).max(0.0) / (18.8515625 - 18.6875 * p)).powf(1.0 / 0.1593017578125)
    };
    println!("\nHDR10 shader round trip (sRGB at {WHITE} nits SDR white):\n   RGB in        nits in (R G B)            nits back (R G B)          worst");
    let mut worst = 0f64;
    for (i, c) in BARS.iter().enumerate() {
        let x = (W as usize / BARS.len()) * i + W as usize / BARS.len() / 2;
        let row = H as usize / 2;
        let k = (row / 2) * W as usize + (x & !1);
        let (yy, cb, cr) = ((y[row * W as usize + x] as f64 - 64.0) / 876.0, (uv[k] as f64 - 512.0) / 896.0, (uv[k + 1] as f64 - 512.0) / 896.0);
        let e = [yy + 1.4746 * cr, yy - 0.16455 * cb - 0.57135 * cr, yy + 1.8814 * cb];
        let n2020 = e.map(pq_inv);
        let back: Vec<f64> = (0..3).map(|r| M[r][0] * n2020[0] + M[r][1] * n2020[1] + M[r][2] * n2020[2]).collect();
        let want: Vec<f64> = c.iter().map(|&v| lin(v) * WHITE).collect();
        // Error relative to white, so dark colours aren't judged on noise-level nits.
        let err = (0..3).map(|k| (back[k] - want[k]).abs() / WHITE).fold(0.0, f64::max);
        worst = worst.max(err);
        println!(
            "   {:>3} {:>3} {:>3}   {:>7.2} {:>7.2} {:>7.2}    {:>7.2} {:>7.2} {:>7.2}    {:.2}%",
            c[0], c[1], c[2], want[0], want[1], want[2], back[0], back[1], back[2], err * 100.0
        );
    }
    println!("worst error {:.2}% of SDR white", worst * 100.0);
    Ok(())
}

mod half {
    pub fn f16_bits(v: f32) -> u16 {
        let b = v.to_bits();
        let s = ((b >> 16) & 0x8000) as u16;
        let e = ((b >> 23) & 0xff) as i32 - 127 + 15;
        let m = b & 0x7fffff;
        if v == 0.0 || e <= 0 {
            return s;
        }
        if e >= 31 {
            return s | 0x7c00;
        }
        s | ((e as u16) << 10) | ((m + 0x1000) >> 13) as u16
    }
}

fn read_yuv(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D, bits: u32) -> windows::core::Result<(Vec<u16>, Vec<u16>)> {
    unsafe {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        tex.GetDesc(&mut d);
        d.Usage = D3D11_USAGE_STAGING;
        d.BindFlags = 0;
        d.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
        d.MiscFlags = 0;
        let mut s = None;
        dev.CreateTexture2D(&d, None, Some(&mut s))?;
        let s = s.unwrap();
        ctx.CopyResource(&s, tex);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&s, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let base = m.pData as *const u8;
        let pitch = m.RowPitch as usize;
        let row = |r: usize| -> Vec<u16> {
            if bits == 8 {
                std::slice::from_raw_parts(base.add(r * pitch), W as usize).iter().map(|&v| v as u16).collect()
            } else {
                std::slice::from_raw_parts(base.add(r * pitch) as *const u16, W as usize).iter().map(|v| v >> 6).collect()
            }
        };
        let mut y = Vec::new();
        let mut uv = Vec::new();
        for r in 0..H as usize {
            y.extend(row(r));
        }
        for r in 0..H as usize / 2 {
            uv.extend(row(H as usize + r));
        }
        ctx.Unmap(&s, 0);
        Ok((y, uv))
    }
}
