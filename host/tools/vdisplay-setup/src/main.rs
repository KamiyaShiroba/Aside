//! Create / remove a root-enumerated display-class device and install an IddCx driver on it.
//! This is the piece of the future Aside installer that replaces devcon/nefcon.
//!
//! Usage (elevated):
//!   vdisplay-setup install <path\to\driver.inf> <HardwareId>    e.g. Root\MttVDD
//!   vdisplay-setup remove  <HardwareId>
//!   vdisplay-setup status  <HardwareId>

use windows::core::{w, Result, BOOL, GUID, HSTRING, PCWSTR};
use windows::Win32::Devices::DeviceAndDriverInstallation::*;

const GUID_DEVCLASS_DISPLAY: GUID = GUID::from_u128(0x4d36e968_e325_11ce_bfc1_08002be10318);

fn multi_sz(s: &str) -> Vec<u8> {
    let mut v: Vec<u16> = s.encode_utf16().collect();
    v.extend([0, 0]);
    v.iter().flat_map(|c| c.to_le_bytes()).collect()
}

/// Hardware IDs (REG_MULTI_SZ) of a device, lower-cased.
unsafe fn hardware_ids(set: HDEVINFO, dev: &SP_DEVINFO_DATA) -> Vec<String> {
    let mut buf = vec![0u8; 2048];
    let mut need = 0u32;
    if SetupDiGetDeviceRegistryPropertyW(set, dev, SPDRP_HARDWAREID, None, Some(&mut buf), Some(&mut need)).is_err() {
        return Vec::new();
    }
    let wide: Vec<u16> = buf.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    wide.split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf16_lossy(s).to_lowercase())
        .collect()
}

/// Calls `f` for every display-class device (present or not) whose hardware IDs contain `hwid`.
unsafe fn for_each_matching(hwid: &str, mut f: impl FnMut(HDEVINFO, &mut SP_DEVINFO_DATA) -> Result<()>) -> Result<usize> {
    let set = SetupDiGetClassDevsW(Some(&GUID_DEVCLASS_DISPLAY), PCWSTR::null(), None, SETUP_DI_GET_CLASS_DEVS_FLAGS(0))?;
    let want = hwid.to_lowercase();
    let mut n = 0;
    let mut i = 0;
    loop {
        let mut dev = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
        if SetupDiEnumDeviceInfo(set, i, &mut dev).is_err() {
            break;
        }
        if hardware_ids(set, &dev).iter().any(|h| *h == want) {
            f(set, &mut dev)?;
            n += 1;
        }
        i += 1;
    }
    let _ = SetupDiDestroyDeviceInfoList(set);
    Ok(n)
}

fn install(inf: &str, hwid: &str) -> Result<()> {
    let inf_full = std::fs::canonicalize(inf).expect("inf path not found");
    let inf_full = inf_full.to_string_lossy().trim_start_matches(r"\\?\").to_string();
    unsafe {
        let existing = for_each_matching(hwid, |_, _| Ok(()))?;
        if existing == 0 {
            let set = SetupDiCreateDeviceInfoList(Some(&GUID_DEVCLASS_DISPLAY), None)?;
            let mut dev = SP_DEVINFO_DATA { cbSize: std::mem::size_of::<SP_DEVINFO_DATA>() as u32, ..Default::default() };
            SetupDiCreateDeviceInfoW(set, w!("Display"), &GUID_DEVCLASS_DISPLAY, PCWSTR::null(), None, DICD_GENERATE_ID, Some(&mut dev))?;
            SetupDiSetDeviceRegistryPropertyW(set, &mut dev, SPDRP_HARDWAREID, Some(&multi_sz(hwid)))?;
            SetupDiCallClassInstaller(DIF_REGISTERDEVICE, set, Some(&dev))?;
            let _ = SetupDiDestroyDeviceInfoList(set);
            println!("created device node {hwid}");
        } else {
            println!("device node {hwid} already exists ({existing}), updating driver");
        }
        let mut reboot = BOOL(0);
        UpdateDriverForPlugAndPlayDevicesW(
            None,
            &HSTRING::from(hwid),
            &HSTRING::from(inf_full.as_str()),
            INSTALLFLAG_FORCE,
            Some(&mut reboot),
        )?;
        println!("driver installed from {inf_full}{}", if reboot.as_bool() { " (reboot required)" } else { "" });
    }
    Ok(())
}

fn remove(hwid: &str) -> Result<()> {
    let n = unsafe { for_each_matching(hwid, |set, dev| SetupDiCallClassInstaller(DIF_REMOVE, set, Some(dev)))? };
    println!("removed {n} device node(s) with hardware id {hwid}");
    Ok(())
}

fn status(hwid: &str) -> Result<()> {
    let n = unsafe { for_each_matching(hwid, |_, _| Ok(()))? };
    println!("{n} device node(s) with hardware id {hwid}");
    Ok(())
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    let r = match a.iter().map(String::as_str).collect::<Vec<_>>().as_slice() {
        ["install", inf, hwid] => install(inf, hwid),
        ["remove", hwid] => remove(hwid),
        ["status", hwid] => status(hwid),
        _ => {
            eprintln!("usage: vdisplay-setup install <inf> <hwid> | remove <hwid> | status <hwid>");
            std::process::exit(2);
        }
    };
    if let Err(e) = r {
        eprintln!("error: {e} (run as administrator?)");
        std::process::exit(1);
    }
}
