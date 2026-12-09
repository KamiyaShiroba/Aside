//! M5.0 HDR feasibility on this PC, without touching Windows settings:
//! 1. FP16 scRGB -> P010 BT.2020 PQ (the video processor can't; our shader does), bars read
//!    back and compared with the PQ curve;
//! 2. the hardware HEVC encoder takes that and writes BT.2020 / PQ in the VUI, and whether it
//!    adds the HDR10 SEI (mastering display 137, content light level 144);
//! 3. WGC captures the virtual display as FP16.
//!
//! `cargo run --example hdr_check -p aside-media -- [out.h265]` writes the stream for the tablet.
use std::sync::mpsc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aside_media::capture::{BgraRing, Capture};
use aside_media::shader::{Mode, ShaderConverter};
use aside_media::encode::{Encoder, Event, Hdr10};
use aside_media::gpu::{self, create_texture, Shared};
use aside_media::Codec;
use windows::core::Interface;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const W: u32 = 1920;
const H: u32 = 1080;
/// Bars in nits (scRGB 1.0 = 80 nits); the last one is BT.709 red at 80 nits.
const BARS: [f32; 8] = [0.0, 1.0, 80.0, 203.0, 400.0, 1000.0, 4000.0, -80.0];

fn main() -> anyhow::Result<()> {
    let out_path = std::env::args().nth(1);
    if let Some(name) = gpu::display_by_adapter_string("Virtual Display Driver") {
        println!("virtual display {name}: HDR (supported, on) = {:?}", gpu::hdr_state(&name));
        println!("  colour from EDID: {:?}", gpu::display_color(&name));
    }
    aside_media::encode::startup()?;
    let (adapters, monitors) = gpu::enumerate()?;
    let adapter = adapters.iter().find(|a| a.name.contains("NVIDIA")).unwrap_or(&adapters[0]);
    println!("adapter: {}", adapter.name);
    let (dev, ctx) = gpu::create_device(&adapter.adapter)?;

    // --- 1. video processor FP16 scRGB -> P010 BT.2020 PQ
    unsafe {
        let vdev: ID3D11VideoDevice = dev.cast()?;
        let rate = DXGI_RATIONAL { Numerator: 60, Denominator: 1 };
        let desc = D3D11_VIDEO_PROCESSOR_CONTENT_DESC {
            InputFrameFormat: D3D11_VIDEO_FRAME_FORMAT_PROGRESSIVE,
            InputFrameRate: rate,
            InputWidth: W,
            InputHeight: H,
            OutputFrameRate: rate,
            OutputWidth: W,
            OutputHeight: H,
            Usage: D3D11_VIDEO_USAGE_OPTIMAL_SPEED,
        };
        let e: ID3D11VideoProcessorEnumerator1 = vdev.CreateVideoProcessorEnumerator(&desc)?.cast()?;
        let ok = e.CheckVideoProcessorFormatConversion(
            DXGI_FORMAT_R16G16B16A16_FLOAT,
            DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709,
            DXGI_FORMAT_P010,
            DXGI_COLOR_SPACE_YCBCR_STUDIO_G2084_LEFT_P2020,
        )?;
        println!("video processor FP16 scRGB -> P010 BT.2020 PQ supported: {}", ok.as_bool());
    }

    let src = create_texture(&dev, W, H, DXGI_FORMAT_R16G16B16A16_FLOAT, (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32)?;
    let mut pixels = vec![0u16; (W * H * 4) as usize];
    for y in 0..H {
        for x in 0..W {
            let nits = BARS[(x * BARS.len() as u32 / W) as usize];
            let rgb = if nits < 0.0 { [-nits / 80.0, 0.0, 0.0] } else { [nits / 80.0; 3] };
            let i = ((y * W + x) * 4) as usize;
            for c in 0..3 {
                pixels[i + c] = f16(rgb[c]);
            }
            pixels[i + 3] = f16(1.0);
        }
    }
    unsafe { ctx.UpdateSubresource(&src, 0, None, pixels.as_ptr().cast(), W * 8, 0) };
    let p010 = create_texture(&dev, W, H, DXGI_FORMAT_P010, D3D11_BIND_RENDER_TARGET.0 as u32)?;
    let conv = ShaderConverter::new(&dev, &ctx, Mode::Hdr10, W, H, W, H, std::slice::from_ref(&src), std::slice::from_ref(&p010))?;
    conv.convert(0, 0)?;
    let (y, uv) = read_p010(&dev, &ctx, &p010)?;
    println!("bar        nits   Y  (PQ expect)   Cb   Cr");
    for (i, &nits) in BARS.iter().enumerate() {
        let x = (W as usize / BARS.len()) * i + W as usize / BARS.len() / 2;
        let row = H as usize / 2;
        let yy = y[row * W as usize + x];
        let c = (row / 2) * W as usize + (x & !1);
        let expect = if nits < 0.0 { "-".to_string() } else { format!("{:.0}", 64.0 + 876.0 * pq(nits.min(10000.0))) };
        println!("{i:>3} {:>12} {yy:>4}  ({expect:>4})      {:>4} {:>4}", if nits < 0.0 { "red 80".into() } else { format!("{nits}") }, uv[c], uv[c + 1]);
    }

    // --- timing at the tablet's size: HDR shader vs the SDR video processor
    {
        let (tw, th) = (3200, 2136);
        let bind = (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32;
        let f16src = create_texture(&dev, tw, th, DXGI_FORMAT_R16G16B16A16_FLOAT, bind)?;
        let bgra = create_texture(&dev, tw, th, DXGI_FORMAT_B8G8R8A8_UNORM, bind)?;
        let out = create_texture(&dev, tw, th, DXGI_FORMAT_P010, D3D11_BIND_RENDER_TARGET.0 as u32)?;
        let hc = ShaderConverter::new(&dev, &ctx, Mode::Hdr10, tw, th, tw, th, std::slice::from_ref(&f16src), std::slice::from_ref(&out))?;
        let sc = aside_media::convert::Converter::new(&dev, &ctx, tw, th, tw, th, 60, aside_media::convert::Range::Limited, std::slice::from_ref(&bgra), std::slice::from_ref(&out))?;
        let time = |f: &dyn Fn() -> windows::core::Result<()>| -> anyhow::Result<f64> {
            for _ in 0..10 { f()?; }
            let t = Instant::now();
            for _ in 0..200 { f()?; }
            Ok(t.elapsed().as_secs_f64() * 1000.0 / 200.0)
        };
        let copy_f16 = create_texture(&dev, tw, th, DXGI_FORMAT_R16G16B16A16_FLOAT, bind)?;
        let copy_bgra = create_texture(&dev, tw, th, DXGI_FORMAT_B8G8R8A8_UNORM, bind)?;
        let q = unsafe {
            let mut q = None;
            dev.CreateQuery(&D3D11_QUERY_DESC { Query: D3D11_QUERY_EVENT, MiscFlags: 0 }, Some(&mut q))?;
            q.unwrap()
        };
        let copy = |dst: &ID3D11Texture2D, src: &ID3D11Texture2D| -> windows::core::Result<()> {
            unsafe {
                ctx.CopyResource(dst, src);
                ctx.End(&q);
                ctx.Flush();
                let mut done = 0i32;
                while done == 0 {
                    let _ = ctx.GetData(&q, Some(&mut done as *mut i32 as *mut std::ffi::c_void), 4, 0);
                }
            }
            Ok(())
        };
        println!("{tw}x{th} per frame: HDR shader {:.2} ms, SDR video processor {:.2} ms, FP16 copy {:.2} ms, BGRA copy {:.2} ms",
            time(&|| hc.convert(0, 0))?, time(&|| sc.convert(0, 0))?, time(&|| copy(&copy_f16, &f16src))?, time(&|| copy(&copy_bgra, &bgra))?);
    }

    // --- 2. encoder
    let meta = Hdr10 { max_nits: 1000, min_nits_x10000: 7000, max_cll: 1000, max_fall: 400, primaries: [[0.68, 0.32], [0.265, 0.69], [0.15, 0.06], [0.3127, 0.329]] };
    let enc = Encoder::new(&dev, adapter.luid, Codec::Hevc, W, H, 60, 20_000_000, false, true, Some(meta))?;
    println!("encoder: {}", enc.name);
    let mut out = Vec::<(bool, Vec<u8>)>::new();
    let (mut fed, t0) = (0i64, Instant::now());
    while out.len() < 30 && t0.elapsed() < Duration::from_secs(5) {
        while let Some(ev) = enc.poll_event()? {
            match ev {
                Event::NeedInput if fed < 30 => {
                    enc.feed(&p010, fed * 166_667, 166_667)?;
                    fed += 1;
                }
                Event::HaveOutput => {
                    if let Some(f) = enc.take_output()? {
                        out.push((f.keyframe, f.data));
                    }
                }
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    println!("{} frames encoded", out.len());
    if let Some((_, k)) = out.iter().find(|f| f.0) {
        for (t, nal) in nals(k) {
            match t {
                33 => println!("SPS: {}", sps_vui(&rbsp(&nal[2..])).unwrap_or_else(|| "could not parse".into())),
                39 => println!("prefix SEI payload types: {:?}", sei_types(&rbsp(&nal[2..]))),
                _ => {}
            }
        }
        println!("NAL types in keyframe: {:?}", nals(k).iter().map(|n| n.0).collect::<Vec<_>>());
    }
    if let Some(p) = &out_path {
        let all: Vec<u8> = out.iter().flat_map(|f| f.1.iter().copied()).collect();
        std::fs::write(p, all)?;
        println!("wrote {p}");
    }
    enc.shutdown();

    // --- 3. WGC FP16 capture of the virtual display
    let Some(name) = gpu::display_by_adapter_string("Virtual Display Driver") else {
        println!("no virtual display; skipping capture");
        return Ok(());
    };
    let mon = monitors.iter().find(|m| m.device_name.eq_ignore_ascii_case(&name)).unwrap();
    let (cw, ch) = Capture::item_size(mon.hmonitor)?;
    let ring = Arc::new(Shared(BgraRing::with_format(&dev, cw, ch, 2, true)?));
    let (tx, rx) = mpsc::channel();
    let cap = Capture::start(&dev, &ctx, mon.hmonitor, ring.clone(), tx, 60, true)?;
    let got = rx.recv_timeout(Duration::from_secs(3));
    cap.stop();
    match got {
        Ok(f) => {
            let mut d = D3D11_TEXTURE2D_DESC::default();
            unsafe { ring.0.tex[f.slot].GetDesc(&mut d) };
            let (lo, hi, mean) = fp16_stats(&dev, &ctx, &ring.0.tex[f.slot])?;
            println!("WGC FP16 capture {cw}x{ch} format {:?}: min {lo:.3} max {hi:.3} mean {mean:.3} (scRGB, 1.0 = 80 nits)", d.Format);
        }
        Err(_) => println!("WGC FP16 capture: no frame within 3 s (nothing changed on screen?)"),
    }
    Ok(())
}

fn pq(nits: f32) -> f32 {
    let (m1, m2, c1, c2, c3) = (0.159_301_76f32, 78.843_75f32, 0.835_937_5f32, 18.851_563f32, 18.6875f32);
    let y = (nits / 10000.0).powf(m1);
    ((c1 + c2 * y) / (1.0 + c3 * y)).powf(m2)
}

fn f16(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32 - 127 + 15;
    if v == 0.0 {
        return sign;
    }
    if exp >= 31 {
        return sign | 0x7bff;
    }
    if exp <= 0 {
        return sign;
    }
    sign | ((exp as u16) << 10) | (((b >> 13) & 0x3ff) as u16)
}

fn f32_of(h: u16) -> f32 {
    let (s, e, m) = ((h >> 15) as u32, ((h >> 10) & 0x1f) as u32, (h & 0x3ff) as u32);
    if e == 0 {
        return if s == 1 { -1.0 } else { 1.0 } * (m as f32) * 2f32.powi(-24);
    }
    f32::from_bits((s << 31) | ((e + 112) << 23) | (m << 13))
}

fn staging(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D) -> windows::core::Result<ID3D11Texture2D> {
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
        Ok(s)
    }
}

/// P010 -> (Y plane, interleaved CbCr plane) as 10-bit values.
fn read_p010(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D) -> windows::core::Result<(Vec<u16>, Vec<u16>)> {
    let s = staging(dev, ctx, tex)?;
    unsafe {
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&s, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let base = m.pData as *const u8;
        let pitch = m.RowPitch as usize;
        let (mut y, mut uv) = (Vec::new(), Vec::new());
        for r in 0..H as usize {
            let row = std::slice::from_raw_parts(base.add(r * pitch) as *const u16, W as usize);
            y.extend(row.iter().map(|v| v >> 6));
        }
        for r in 0..H as usize / 2 {
            let row = std::slice::from_raw_parts(base.add((H as usize + r) * pitch) as *const u16, W as usize);
            uv.extend(row.iter().map(|v| v >> 6));
        }
        ctx.Unmap(&s, 0);
        Ok((y, uv))
    }
}

fn fp16_stats(dev: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D) -> windows::core::Result<(f32, f32, f32)> {
    let s = staging(dev, ctx, tex)?;
    unsafe {
        let mut d = D3D11_TEXTURE2D_DESC::default();
        s.GetDesc(&mut d);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&s, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        let (mut lo, mut hi, mut sum, mut n) = (f32::MAX, f32::MIN, 0f64, 0u64);
        for r in (0..d.Height as usize).step_by(4) {
            let row = std::slice::from_raw_parts((m.pData as *const u8).add(r * m.RowPitch as usize) as *const u16, d.Width as usize * 4);
            for px in row.chunks(4).step_by(4) {
                for &c in &px[..3] {
                    let v = f32_of(c);
                    lo = lo.min(v);
                    hi = hi.max(v);
                    sum += v as f64;
                    n += 1;
                }
            }
        }
        ctx.Unmap(&s, 0);
        Ok((lo, hi, (sum / n.max(1) as f64) as f32))
    }
}

/// Annex-B NAL units: (type, bytes from the NAL header on).
fn nals(d: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= d.len() {
        if d[i] == 0 && d[i + 1] == 0 && d[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    starts
        .iter()
        .enumerate()
        .map(|(k, &s)| {
            let mut e = starts.get(k + 1).map(|n| n - 3).unwrap_or(d.len());
            while e > s && d[e - 1] == 0 {
                e -= 1;
            }
            ((d[s] >> 1) & 0x3f, d[s..e].to_vec())
        })
        .collect()
}

fn rbsp(d: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(d.len());
    let mut zeros = 0;
    for &b in d {
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

fn sei_types(d: &[u8]) -> Vec<(u32, usize)> {
    let mut v = Vec::new();
    let mut i = 0;
    while i < d.len() && d[i] != 0x80 {
        let mut t = 0u32;
        while i < d.len() && d[i] == 0xff {
            t += 255;
            i += 1;
        }
        t += *d.get(i).unwrap_or(&0) as u32;
        i += 1;
        let mut s = 0usize;
        while i < d.len() && d[i] == 0xff {
            s += 255;
            i += 1;
        }
        s += *d.get(i).unwrap_or(&0) as usize;
        i += 1 + s;
        v.push((t, s));
    }
    v
}

struct Bits<'a> {
    d: &'a [u8],
    p: usize,
}
impl Bits<'_> {
    fn u(&mut self, n: u32) -> Option<u32> {
        let mut v = 0;
        for _ in 0..n {
            let b = (self.d.get(self.p / 8)? >> (7 - self.p % 8)) & 1;
            v = (v << 1) | b as u32;
            self.p += 1;
        }
        Some(v)
    }
    fn ue(&mut self) -> Option<u32> {
        let mut z = 0;
        while self.u(1)? == 0 {
            z += 1;
            if z > 31 {
                return None;
            }
        }
        Some((1u32 << z) - 1 + self.u(z)?)
    }
}

/// Parses an HEVC SPS (after the 2-byte NAL header) up to the VUI colour description.
fn sps_vui(d: &[u8]) -> Option<String> {
    let mut b = Bits { d, p: 0 };
    b.u(4)?;
    let max_sub = b.u(3)?;
    b.u(1)?;
    // profile_tier_level
    b.u(2)?;
    b.u(1)?;
    let profile = b.u(5)?;
    b.u(32)?;
    b.u(48)?;
    let level = b.u(8)?;
    let mut sub = Vec::new();
    for _ in 0..max_sub {
        sub.push((b.u(1)?, b.u(1)?));
    }
    if max_sub > 0 {
        for _ in max_sub..8 {
            b.u(2)?;
        }
    }
    for (pp, lp) in sub {
        if pp == 1 {
            b.u(88)?;
        }
        if lp == 1 {
            b.u(8)?;
        }
    }
    b.ue()?;
    let chroma = b.ue()?;
    if chroma == 3 {
        b.u(1)?;
    }
    let (w, h) = (b.ue()?, b.ue()?);
    if b.u(1)? == 1 {
        for _ in 0..4 {
            b.ue()?;
        }
    }
    let (bd_l, bd_c) = (b.ue()? + 8, b.ue()? + 8);
    let poc_bits = b.ue()? + 4;
    let ordering_all = b.u(1)?;
    for _ in (if ordering_all == 1 { 0 } else { max_sub })..=max_sub {
        b.ue()?;
        b.ue()?;
        b.ue()?;
    }
    for _ in 0..6 {
        b.ue()?;
    }
    if b.u(1)? == 1 && b.u(1)? == 1 {
        return Some(format!("profile {profile} level {level} {w}x{h} {bd_l}/{bd_c}-bit; scaling lists present, VUI not parsed"));
    }
    b.u(1)?;
    b.u(1)?;
    if b.u(1)? == 1 {
        b.u(8)?;
        b.ue()?;
        b.ue()?;
        b.u(1)?;
    }
    let n_st = b.ue()?;
    let mut num_delta = Vec::new();
    for idx in 0..n_st {
        let inter = if idx > 0 { b.u(1)? } else { 0 };
        if inter == 1 {
            b.u(1)?;
            b.ue()?;
            let prev: u32 = num_delta[idx as usize - 1];
            let mut n = 0;
            for _ in 0..=prev {
                if b.u(1)? == 1 {
                    n += 1;
                } else if b.u(1)? == 1 {
                    n += 1;
                }
            }
            num_delta.push(n);
        } else {
            let (neg, pos) = (b.ue()?, b.ue()?);
            for _ in 0..neg + pos {
                b.ue()?;
                b.u(1)?;
            }
            num_delta.push(neg + pos);
        }
    }
    if b.u(1)? == 1 {
        for _ in 0..b.ue()? {
            b.u(poc_bits)?;
            b.u(1)?;
        }
    }
    b.u(1)?;
    b.u(1)?;
    let head = format!("profile {profile} level {level} {w}x{h} {bd_l}/{bd_c}-bit");
    if b.u(1)? == 0 {
        return Some(format!("{head}; no VUI"));
    }
    if b.u(1)? == 1 && b.u(8)? == 255 {
        b.u(32)?;
    }
    if b.u(1)? == 1 {
        b.u(1)?;
    }
    if b.u(1)? == 0 {
        return Some(format!("{head}; VUI without video signal type"));
    }
    b.u(3)?;
    let full = b.u(1)?;
    if b.u(1)? == 0 {
        return Some(format!("{head}; full_range {full}, no colour description"));
    }
    let (prim, tf, mat) = (b.u(8)?, b.u(8)?, b.u(8)?);
    Some(format!("{head}; full_range {full}, primaries {prim} transfer {tf} matrix {mat} (HDR10 = 9/16/9, BT.709 = 1/1/1)"))
}
