//! Adapter / monitor enumeration and D3D11 device creation.

use std::sync::OnceLock;

use windows::core::{Interface, Result, PCWSTR};
use windows::Win32::Foundation::{HMODULE, LUID, RECT};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::{EnumDisplaySettingsW, DEVMODEW, ENUM_CURRENT_SETTINGS, HMONITOR};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};

/// Wrapper that lets us move COM pointers between threads.
/// D3D11 device/context are created multithread-protected, MF objects are free-threaded.
pub struct Shared<T>(pub T);
unsafe impl<T> Send for Shared<T> {}
unsafe impl<T> Sync for Shared<T> {}

pub struct AdapterInfo {
    pub index: u32,
    pub name: String,
    pub luid: LUID,
    pub software: bool,
    pub adapter: IDXGIAdapter1,
}

pub struct MonitorInfo {
    pub index: usize,
    pub device_name: String,
    pub hmonitor: HMONITOR,
    pub rect: RECT,
    pub adapter_index: u32,
    pub refresh_hz: u32,
}

pub fn wide_to_string(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

fn refresh_of(name: &[u16; 32]) -> u32 {
    unsafe {
        let mut dm = DEVMODEW {
            dmSize: std::mem::size_of::<DEVMODEW>() as u16,
            ..Default::default()
        };
        if EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm).as_bool() {
            dm.dmDisplayFrequency
        } else {
            0
        }
    }
}

pub fn enumerate() -> Result<(Vec<AdapterInfo>, Vec<MonitorInfo>)> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1()?;
        let mut adapters = Vec::new();
        let mut monitors = Vec::new();
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            let d = a.GetDesc1()?;
            let software = (d.Flags & DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0;
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                let od = o.GetDesc()?;
                if od.AttachedToDesktop.as_bool() {
                    monitors.push(MonitorInfo {
                        index: monitors.len(),
                        device_name: wide_to_string(&od.DeviceName),
                        hmonitor: od.Monitor,
                        rect: od.DesktopCoordinates,
                        adapter_index: i,
                        refresh_hz: refresh_of(&od.DeviceName),
                    });
                }
                j += 1;
            }
            adapters.push(AdapterInfo {
                index: i,
                name: wide_to_string(&d.Description),
                luid: d.AdapterLuid,
                software,
                adapter: a,
            });
            i += 1;
        }
        Ok((adapters, monitors))
    }
}

pub fn create_device(adapter: &IDXGIAdapter1) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    unsafe {
        let mut dev = None;
        let mut ctx = None;
        D3D11CreateDevice(
            adapter,
            D3D_DRIVER_TYPE_UNKNOWN,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT,
            Some(&[D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0]),
            D3D11_SDK_VERSION,
            Some(&mut dev),
            None,
            Some(&mut ctx),
        )?;
        let dev = dev.unwrap();
        let mt: ID3D11Multithread = dev.cast()?;
        let _ = mt.SetMultithreadProtected(true.into());
        Ok((dev, ctx.unwrap()))
    }
}

pub fn create_texture(
    dev: &ID3D11Device,
    w: u32,
    h: u32,
    format: windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT,
    bind: u32,
) -> Result<ID3D11Texture2D> {
    unsafe {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: bind,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let mut tex = None;
        dev.CreateTexture2D(&desc, None, Some(&mut tex))?;
        Ok(tex.unwrap())
    }
}

/// Current mode of a display (`\\.\DISPLAY3`): (width, height, refresh Hz).
pub fn display_mode(device_name: &str) -> Option<(u32, u32, u32)> {
    let name: Vec<u16> = device_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    if unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool() {
        Some((dm.dmPelsWidth, dm.dmPelsHeight, dm.dmDisplayFrequency))
    } else {
        None
    }
}

/// Rotates a display (0, 90, 180 or 270 degrees, as Windows' display orientation). Width and
/// height swap between landscape and portrait. Returns whether anything changed.
pub fn set_orientation(device_name: &str, degrees: u32) -> anyhow::Result<bool> {
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, CDS_UPDATEREGISTRY, DISP_CHANGE_SUCCESSFUL, DMDO_180, DMDO_270, DMDO_90, DMDO_DEFAULT,
        DM_DISPLAYORIENTATION, DM_PELSHEIGHT, DM_PELSWIDTH,
    };
    let name: Vec<u16> = device_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    if !unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool() {
        anyhow::bail!("display {device_name} not found");
    }
    let want = match degrees % 360 {
        90 => DMDO_90,
        180 => DMDO_180,
        270 => DMDO_270,
        _ => DMDO_DEFAULT,
    };
    let cur = unsafe { dm.Anonymous1.Anonymous2.dmDisplayOrientation };
    if cur == want {
        return Ok(false);
    }
    let portrait = |o| o == DMDO_90 || o == DMDO_270;
    if portrait(cur) != portrait(want) {
        std::mem::swap(&mut dm.dmPelsWidth, &mut dm.dmPelsHeight);
    }
    dm.Anonymous1.Anonymous2.dmDisplayOrientation = want;
    dm.dmFields = DM_DISPLAYORIENTATION | DM_PELSWIDTH | DM_PELSHEIGHT;
    let r = unsafe { ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(&dm), None, CDS_UPDATEREGISTRY, None) };
    if r != DISP_CHANGE_SUCCESSFUL {
        anyhow::bail!("rotating {device_name} to {degrees} failed ({})", r.0);
    }
    Ok(true)
}

/// GDI device name (e.g. `\\.\DISPLAY55`) of the first active display whose adapter
/// description contains `needle` (e.g. "Virtual Display Driver").
pub fn display_by_adapter_string(needle: &str) -> Option<String> {
    use windows::Win32::Graphics::Gdi::{EnumDisplayDevicesW, DISPLAY_DEVICEW, DISPLAY_DEVICE_ACTIVE};
    let needle = needle.to_lowercase();
    let mut i = 0;
    loop {
        let mut dd = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
        if !unsafe { EnumDisplayDevicesW(PCWSTR::null(), i, &mut dd, 0) }.as_bool() {
            return None;
        }
        let active = dd.StateFlags.0 & DISPLAY_DEVICE_ACTIVE.0 != 0;
        if active && wide_to_string(&dd.DeviceString).to_lowercase().contains(&needle) {
            return Some(wide_to_string(&dd.DeviceName));
        }
        i += 1;
    }
}

/// Display target (adapter, target id) of a GDI display name such as `\.\DISPLAY3`.
fn display_target(device_name: &str) -> Option<(LUID, u32)> {
    display_path(device_name).map(|p| (p.targetInfo.adapterId, p.targetInfo.id))
}

/// Active display path of a GDI display name.
fn display_path(device_name: &str) -> Option<windows::Win32::Devices::Display::DISPLAYCONFIG_PATH_INFO> {
    use windows::Win32::Devices::Display::*;
    unsafe {
        let (mut np, mut nm) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm).is_err() {
            return None;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); np as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); nm as usize];
        if QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), None).is_err() {
            return None;
        }
        paths.truncate(np as usize);
        paths.into_iter().find(|p| {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            name.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            };
            DisplayConfigGetDeviceInfo(&mut name.header) == 0 && wide_to_string(&name.viewGdiDeviceName).eq_ignore_ascii_case(device_name)
        })
    }
}

/// Scale steps of Settings > Display > Scale (%).
const SCALES: [u32; 12] = [100, 125, 150, 175, 200, 225, 250, 300, 350, 400, 450, 500];

// Undocumented DisplayConfig types used by Settings for the display scale; the values are
// steps relative to the recommended scale. Header ids are the path's *source*.
#[repr(C)]
struct DpiGet {
    header: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_HEADER,
    min_rel: i32,
    cur_rel: i32,
    max_rel: i32,
}
#[repr(C)]
struct DpiSet {
    header: windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_HEADER,
    rel: i32,
}

fn dpi_header(device_name: &str, ty: i32, size: usize) -> Option<windows::Win32::Devices::Display::DISPLAYCONFIG_DEVICE_INFO_HEADER> {
    use windows::Win32::Devices::Display::*;
    let p = display_path(device_name)?;
    Some(DISPLAYCONFIG_DEVICE_INFO_HEADER {
        r#type: DISPLAYCONFIG_DEVICE_INFO_TYPE(ty),
        size: size as u32,
        adapterId: p.sourceInfo.adapterId,
        id: p.sourceInfo.id,
    })
}

/// (current, recommended) display scale in %.
pub fn display_scale(device_name: &str) -> Option<(u32, u32)> {
    use windows::Win32::Devices::Display::DisplayConfigGetDeviceInfo;
    let mut g = DpiGet { header: dpi_header(device_name, -3, std::mem::size_of::<DpiGet>())?, min_rel: 0, cur_rel: 0, max_rel: 0 };
    if unsafe { DisplayConfigGetDeviceInfo(&mut g.header) } != 0 {
        return None;
    }
    // The minimum is always 100 %, so it sits -min_rel steps below the recommended scale.
    let rec = (-g.min_rel) as usize;
    let cur = (rec as i32 + g.cur_rel).clamp(0, SCALES.len() as i32 - 1) as usize;
    Some((SCALES[cur], SCALES[rec.min(SCALES.len() - 1)]))
}

pub fn set_display_scale(device_name: &str, percent: u32) -> anyhow::Result<()> {
    use windows::Win32::Devices::Display::DisplayConfigSetDeviceInfo;
    let (_, rec) = display_scale(device_name).ok_or_else(|| anyhow::anyhow!("scale of {device_name} unknown"))?;
    let idx = |p: u32| SCALES.iter().position(|&s| s >= p).unwrap_or(SCALES.len() - 1) as i32;
    let header = dpi_header(device_name, -4, std::mem::size_of::<DpiSet>()).ok_or_else(|| anyhow::anyhow!("display {device_name} not found"))?;
    let s = DpiSet { header, rel: idx(percent) - idx(rec) };
    let r = unsafe { DisplayConfigSetDeviceInfo(&s.header) };
    if r != 0 {
        anyhow::bail!("setting the scale of {device_name} to {percent}% failed ({r})");
    }
    Ok(())
}

/// What Windows remembers per display and resets when it sees a display as new (for example
/// after its EDID changed): mode, position, orientation, HDR switch and scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayLayout {
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub x: i32,
    pub y: i32,
    pub orientation: u32,
    pub hdr: bool,
    pub scale: Option<u32>,
}

pub fn display_layout(device_name: &str) -> Option<DisplayLayout> {
    let name: Vec<u16> = device_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    if !unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool() {
        return None;
    }
    let d = unsafe { dm.Anonymous1.Anonymous2 };
    Some(DisplayLayout {
        width: dm.dmPelsWidth,
        height: dm.dmPelsHeight,
        hz: dm.dmDisplayFrequency,
        x: d.dmPosition.x,
        y: d.dmPosition.y,
        orientation: d.dmDisplayOrientation.0,
        hdr: hdr_state(device_name).is_some_and(|(_, on)| on),
        scale: display_scale(device_name).map(|(cur, _)| cur),
    })
}

/// Puts a display back to `l`. Each part is tried on its own; the first error is returned.
pub fn restore_layout(device_name: &str, l: &DisplayLayout) -> anyhow::Result<()> {
    use windows::Win32::Graphics::Gdi::{
        ChangeDisplaySettingsExW, CDS_NORESET, CDS_TYPE, CDS_UPDATEREGISTRY, DEVMODE_DISPLAY_ORIENTATION, DISP_CHANGE_SUCCESSFUL,
        DM_DISPLAYFREQUENCY, DM_DISPLAYORIENTATION, DM_PELSHEIGHT, DM_PELSWIDTH, DM_POSITION,
    };
    let mut first: Option<anyhow::Error> = None;
    let name: Vec<u16> = device_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut dm = DEVMODEW { dmSize: std::mem::size_of::<DEVMODEW>() as u16, ..Default::default() };
    if unsafe { EnumDisplaySettingsW(PCWSTR(name.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool() {
        dm.dmPelsWidth = l.width;
        dm.dmPelsHeight = l.height;
        dm.dmDisplayFrequency = l.hz;
        // Writing a union field is safe.
        dm.Anonymous1.Anonymous2.dmPosition.x = l.x;
        dm.Anonymous1.Anonymous2.dmPosition.y = l.y;
        dm.Anonymous1.Anonymous2.dmDisplayOrientation = DEVMODE_DISPLAY_ORIENTATION(l.orientation);
        dm.dmFields = DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY | DM_POSITION | DM_DISPLAYORIENTATION;
        let r = unsafe { ChangeDisplaySettingsExW(PCWSTR(name.as_ptr()), Some(&dm), None, CDS_UPDATEREGISTRY | CDS_NORESET, None) };
        let apply = unsafe { ChangeDisplaySettingsExW(PCWSTR::null(), None, None, CDS_TYPE(0), None) };
        if r != DISP_CHANGE_SUCCESSFUL || apply != DISP_CHANGE_SUCCESSFUL {
            first.get_or_insert(anyhow::anyhow!("restoring the mode of {device_name} failed ({} / {})", r.0, apply.0));
        }
    } else {
        first.get_or_insert(anyhow::anyhow!("display {device_name} not found"));
    }
    if hdr_state(device_name).is_some_and(|(supported, on)| supported && on != l.hdr) {
        if let Err(e) = set_hdr(device_name, l.hdr) {
            first.get_or_insert(e);
        }
    }
    if let Some(p) = l.scale {
        if display_scale(device_name).is_some_and(|(cur, _)| cur != p) {
            if let Err(e) = set_display_scale(device_name, p) {
                first.get_or_insert(e);
            }
        }
    }
    first.map_or(Ok(()), Err)
}

/// Windows HDR on a display: (supported, on). None when the display isn't found.
pub fn hdr_state(device_name: &str) -> Option<(bool, bool)> {
    use windows::Win32::Devices::Display::*;
    let (adapter, id) = display_target(device_name)?;
    unsafe {
        let mut info = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
        info.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            size: std::mem::size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32,
            adapterId: adapter,
            id,
        };
        if DisplayConfigGetDeviceInfo(&mut info.header) != 0 {
            return None;
        }
        let v = info.Anonymous.value;
        // bit 0 advancedColorSupported, bit 1 advancedColorEnabled, bit 3 forceDisabled
        Some((v & 1 != 0 && v & 8 == 0, v & 2 != 0))
    }
}

/// Turns Windows HDR on or off for a display (the same switch as in Settings > Display).
pub fn set_hdr(device_name: &str, on: bool) -> anyhow::Result<()> {
    use windows::Win32::Devices::Display::*;
    let (adapter, id) = display_target(device_name).ok_or_else(|| anyhow::anyhow!("display {device_name} not found"))?;
    unsafe {
        let mut st = DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE::default();
        st.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE,
            size: std::mem::size_of::<DISPLAYCONFIG_SET_ADVANCED_COLOR_STATE>() as u32,
            adapterId: adapter,
            id,
        };
        st.Anonymous.value = on as u32;
        let r = DisplayConfigSetDeviceInfo(&st.header);
        if r != 0 {
            anyhow::bail!("switching HDR on {device_name} failed ({r})");
        }
    }
    Ok(())
}

/// Colour volume Windows has for a display (from its EDID): primaries R, G, B, white (CIE xy)
/// and luminance in nits.
#[derive(Clone, Copy, Debug)]
pub struct DisplayColor {
    pub primaries: [[f32; 2]; 4],
    pub min_nits: f32,
    pub max_nits: f32,
    pub max_full_frame_nits: f32,
}

pub fn display_color(device_name: &str) -> Option<DisplayColor> {
    unsafe {
        let factory: IDXGIFactory1 = CreateDXGIFactory1().ok()?;
        let mut i = 0;
        while let Ok(a) = factory.EnumAdapters1(i) {
            let mut j = 0;
            while let Ok(o) = a.EnumOutputs(j) {
                if let Ok(d) = o.cast::<IDXGIOutput6>().and_then(|o6| o6.GetDesc1()) {
                    if wide_to_string(&d.DeviceName).eq_ignore_ascii_case(device_name) {
                        return Some(DisplayColor {
                            primaries: [d.RedPrimary, d.GreenPrimary, d.BluePrimary, d.WhitePoint],
                            min_nits: d.MinLuminance,
                            max_nits: d.MaxLuminance,
                            max_full_frame_nits: d.MaxFullFrameLuminance,
                        });
                    }
                }
                j += 1;
            }
            i += 1;
        }
        None
    }
}

/// QPC time in 100 ns units (same time base as WGC `SystemRelativeTime`).
pub fn now_100ns() -> i64 {
    static FREQ: OnceLock<i64> = OnceLock::new();
    let f = *FREQ.get_or_init(|| {
        let mut f = 0i64;
        unsafe {
            let _ = QueryPerformanceFrequency(&mut f);
        }
        f
    });
    let mut c = 0i64;
    unsafe {
        let _ = QueryPerformanceCounter(&mut c);
    }
    (c as i128 * 10_000_000 / f as i128) as i64
}
