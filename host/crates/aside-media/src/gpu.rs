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

/// GDI device name (e.g. `\\.\DISPLAY55`) of the first active display whose adapter
/// description contains `needle` (e.g. "Virtual Display Driver").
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
        paths.iter().find_map(|p| {
            let mut name = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            name.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: p.sourceInfo.adapterId,
                id: p.sourceInfo.id,
            };
            (DisplayConfigGetDeviceInfo(&mut name.header) == 0 && wide_to_string(&name.viewGdiDeviceName).eq_ignore_ascii_case(device_name))
                .then_some((p.targetInfo.adapterId, p.targetInfo.id))
        })
    }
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
