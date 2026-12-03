//! VirtualDisplayDriver (MttVDD) management: mode list and render GPU in vdd_settings.xml,
//! applied with RELOAD_DRIVER over the driver's named pipe.
//!
//! A reload briefly re-creates the virtual display (it flickers), so we only reload when a
//! setting actually changes: a mode a tablet asked for is missing, or the render GPU is wrong
//! (design §4.5, §4.6).

use std::io::Write;

use anyhow::{Context, Result};

pub const SETTINGS: &str = r"C:\VirtualDisplayDriver\vdd_settings.xml";
const PIPE: &str = r"\\.\pipe\MTTVirtualDisplayPipe";

fn tag_values<'a>(xml: &'a str, tag: &str) -> Vec<&'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(s) = rest.find(&open) {
        let after = &rest[s + open.len()..];
        let Some(e) = after.find(&close) else { break };
        out.push(after[..e].trim());
        rest = &after[e + close.len()..];
    }
    out
}

fn section<'a>(xml: &'a str, tag: &str) -> &'a str {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    match (xml.find(&open), xml.find(&close)) {
        (Some(s), Some(e)) if e > s => &xml[s..e],
        _ => "",
    }
}

/// (width, height, refresh) entries of <resolutions>.
pub fn resolutions(xml: &str) -> Vec<(u32, u32, u32)> {
    tag_values(section(xml, "resolutions"), "resolution")
        .into_iter()
        .filter_map(|r| {
            let n = |t: &str| tag_values(r, t).first().and_then(|v| v.parse().ok());
            Some((n("width")?, n("height")?, n("refresh_rate").unwrap_or(60)))
        })
        .collect()
}

/// Refresh rates replicated to every resolution.
pub fn global_rates(xml: &str) -> Vec<u32> {
    tag_values(section(xml, "global"), "g_refresh_rate").into_iter().filter_map(|v| v.parse().ok()).collect()
}

pub fn has_mode(xml: &str, w: u32, h: u32, hz: u32) -> bool {
    let rates = global_rates(xml);
    resolutions(xml).iter().any(|&(rw, rh, rr)| rw == w && rh == h && (rr == hz || rates.contains(&hz)))
}

/// Adds the resolution (and the refresh rate to the global list) if missing.
pub fn add_mode(xml: &str, w: u32, h: u32, hz: u32) -> String {
    let mut out = xml.to_string();
    if !resolutions(&out).iter().any(|&(rw, rh, _)| rw == w && rh == h) {
        let entry = format!("<resolution><width>{w}</width><height>{h}</height><refresh_rate>{hz}</refresh_rate></resolution>\n    ");
        if let Some(p) = out.find("</resolutions>") {
            out.insert_str(p, &entry);
        }
    }
    if !global_rates(&out).contains(&hz) {
        let entry = format!("<g_refresh_rate>{hz}</g_refresh_rate>\n    ");
        if let Some(p) = out.find("</global>") {
            out.insert_str(p, &entry);
        }
    }
    out
}

pub fn gpu_name(xml: &str) -> Option<String> {
    tag_values(section(xml, "gpu"), "friendlyname").first().map(|s| s.to_string())
}

pub fn set_gpu(xml: &str, name: &str) -> String {
    let (open, close) = ("<friendlyname>", "</friendlyname>");
    match (xml.find(open), xml.find(close)) {
        (Some(s), Some(e)) if e > s => format!("{}{}{}", &xml[..s + open.len()], name, &xml[e..]),
        _ => xml.to_string(),
    }
}

/// Asks the driver to re-read its settings (re-creates the virtual display).
pub fn reload() -> Result<()> {
    let mut pipe = std::fs::OpenOptions::new().write(true).open(PIPE).context("opening the VDD control pipe")?;
    let msg: Vec<u8> = "RELOAD_DRIVER".encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    pipe.write_all(&msg)?;
    Ok(())
}

fn read() -> Result<String> {
    std::fs::read_to_string(SETTINGS).with_context(|| format!("reading {SETTINGS}"))
}

fn write(xml: &str) -> Result<()> {
    std::fs::write(SETTINGS, xml).with_context(|| format!("writing {SETTINGS}"))
}

/// Makes sure `w x h @ hz` is selectable on the virtual display. Returns true if the driver
/// had to be reloaded.
pub fn ensure_mode(w: u32, h: u32, hz: u32) -> Result<bool> {
    if w == 0 || h == 0 || hz == 0 {
        return Ok(false);
    }
    let xml = read()?;
    if has_mode(&xml, w, h, hz) {
        return Ok(false);
    }
    write(&add_mode(&xml, w, h, hz))?;
    reload()?;
    tracing::info!("VDD: added mode {w}x{h}@{hz} and reloaded the driver");
    Ok(true)
}

/// Makes sure the virtual display renders on `gpu` (design §4.6: same GPU as the encoder).
pub fn ensure_gpu(gpu: &str) -> Result<bool> {
    let xml = read()?;
    if gpu_name(&xml).as_deref() == Some(gpu) {
        return Ok(false);
    }
    write(&set_gpu(&xml, gpu))?;
    reload()?;
    tracing::info!("VDD: render GPU set to {gpu} and driver reloaded");
    Ok(true)
}

/// The GPU with the most dedicated video memory (the discrete GPU on hybrid laptops).
pub fn best_gpu() -> Option<String> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut best: Option<(usize, String)> = None;
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            i += 1;
            let Ok(d) = a.GetDesc1() else { continue };
            if d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32 != 0 {
                continue;
            }
            let end = d.Description.iter().position(|&c| c == 0).unwrap_or(d.Description.len());
            let name = String::from_utf16_lossy(&d.Description[..end]);
            if best.as_ref().map(|(m, _)| d.DedicatedVideoMemory > *m).unwrap_or(true) {
                best = Some((d.DedicatedVideoMemory, name));
            }
        }
        best.map(|(_, n)| n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = "<vdd_settings>\n<gpu>\n<friendlyname>default</friendlyname>\n</gpu>\n<global>\n<g_refresh_rate>60</g_refresh_rate>\n<g_refresh_rate>120</g_refresh_rate>\n</global>\n<resolutions>\n<resolution><width>1920</width><height>1080</height><refresh_rate>60</refresh_rate></resolution>\n<resolution>\n<width>2560</width>\n<height>1600</height>\n<refresh_rate>60</refresh_rate>\n</resolution>\n</resolutions>\n</vdd_settings>";

    #[test]
    fn parse_and_query() {
        assert_eq!(resolutions(XML), vec![(1920, 1080, 60), (2560, 1600, 60)]);
        assert_eq!(global_rates(XML), vec![60, 120]);
        assert!(has_mode(XML, 2560, 1600, 120), "global rates apply to every resolution");
        assert!(!has_mode(XML, 2560, 1600, 144));
        assert!(!has_mode(XML, 2800, 1752, 60));
        assert_eq!(gpu_name(XML).as_deref(), Some("default"));
    }

    #[test]
    fn add_mode_and_gpu() {
        let x = add_mode(XML, 2800, 1752, 144);
        assert!(has_mode(&x, 2800, 1752, 144));
        assert!(has_mode(&x, 1920, 1080, 144), "144 became global");
        assert_eq!(add_mode(&x, 2800, 1752, 144), x, "idempotent");
        let g = set_gpu(&x, "NVIDIA GeForce RTX 4070 Laptop GPU");
        assert_eq!(gpu_name(&g).as_deref(), Some("NVIDIA GeForce RTX 4070 Laptop GPU"));
    }
}
