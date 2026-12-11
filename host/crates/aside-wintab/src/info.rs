//! `WTInfoA` / `WTInfoW` queries and default context construction.

use windows::core::BOOL;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::abi::*;

pub fn virtual_desktop() -> (i32, i32, i32, i32) {
    unsafe {
        let x = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let y = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        (x, y, w, h)
    }
}

fn wide_name(s: &str) -> [u16; LCNAMELEN] {
    let mut out = [0u16; LCNAMELEN];
    for (i, u) in s.encode_utf16().take(LCNAMELEN - 1).enumerate() {
        out[i] = u;
    }
    out
}

pub fn default_context(system: bool, desktop: (i32, i32, i32, i32)) -> LOGCONTEXTW {
    let (vx, vy, vw, vh) = desktop;
    LOGCONTEXTW {
        lcName: wide_name(if system { "Aside System Context" } else { "Aside Digitizing Context" }),
        lcOptions: if system { CXO_SYSTEM | CXO_MESSAGES } else { CXO_MESSAGES },
        lcStatus: 0,
        lcLocks: 0,
        lcMsgBase: WT_DEFBASE,
        lcDevice: 0,
        lcPktRate: PKT_RATE,
        lcPktData: SUPPORTED_PKTDATA,
        lcPktMode: 0,
        lcMoveMask: SUPPORTED_PKTDATA,
        lcBtnDnMask: 0xFFFF_FFFF,
        lcBtnUpMask: 0xFFFF_FFFF,
        lcInOrgX: 0,
        lcInOrgY: 0,
        lcInOrgZ: 0,
        lcInExtX: TABLET_EXT,
        lcInExtY: TABLET_EXT,
        lcInExtZ: 0,
        lcOutOrgX: if system { vx } else { 0 },
        lcOutOrgY: if system { vy } else { 0 },
        lcOutOrgZ: 0,
        lcOutExtX: if system { vw } else { TABLET_EXT },
        // System contexts map tablet Y-up onto Windows screen Y-down via a negative extent.
        lcOutExtY: if system { -vh } else { TABLET_EXT },
        lcOutExtZ: 0,
        lcSensX: make_fix32(1, 0),
        lcSensY: make_fix32(1, 0),
        lcSensZ: make_fix32(1, 0),
        lcSysMode: BOOL(0),
        lcSysOrgX: vx,
        lcSysOrgY: vy,
        lcSysExtX: vw,
        lcSysExtY: vh,
        lcSysSensX: make_fix32(1, 0),
        lcSysSensY: make_fix32(1, 0),
    }
}

fn write_bytes(dst: *mut u8, src: &[u8]) -> u32 {
    if !dst.is_null() && !src.is_empty() {
        unsafe {
            std::ptr::copy_nonoverlapping(src.as_ptr(), dst, src.len());
        }
    }
    src.len() as u32
}

fn write_val<T: Copy>(dst: *mut u8, val: T) -> u32 {
    let bytes = unsafe { std::slice::from_raw_parts(&val as *const T as *const u8, std::mem::size_of::<T>()) };
    write_bytes(dst, bytes)
}

fn write_str(dst: *mut u8, s: &str, wide: bool) -> u32 {
    if wide {
        let u: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes = unsafe { std::slice::from_raw_parts(u.as_ptr() as *const u8, u.len() * 2) };
        write_bytes(dst, bytes)
    } else {
        let mut b = s.as_bytes().to_vec();
        b.push(0);
        write_bytes(dst, &b)
    }
}

fn write_multi_str(dst: *mut u8, items: &[&str], wide: bool) -> u32 {
    if wide {
        let mut u = Vec::new();
        for s in items {
            u.extend(s.encode_utf16());
            u.push(0);
        }
        u.push(0);
        let bytes = unsafe { std::slice::from_raw_parts(u.as_ptr() as *const u8, u.len() * 2) };
        write_bytes(dst, bytes)
    } else {
        let mut b = Vec::new();
        for s in items {
            b.extend_from_slice(s.as_bytes());
            b.push(0);
        }
        b.push(0);
        write_bytes(dst, &b)
    }
}

fn query_context(idx: u32, dst: *mut u8, wide: bool, system: bool) -> u32 {
    let ctx = default_context(system, virtual_desktop());
    match idx {
        0 => {
            if wide {
                write_val(dst, ctx)
            } else {
                write_val(dst, ctx.to_ansi())
            }
        }
        CTX_NAME => write_str(dst, if system { "Aside System Context" } else { "Aside Digitizing Context" }, wide),
        CTX_OPTIONS => write_val(dst, ctx.lcOptions),
        CTX_STATUS => write_val(dst, ctx.lcStatus),
        CTX_LOCKS => write_val(dst, ctx.lcLocks),
        CTX_MSGBASE => write_val(dst, ctx.lcMsgBase),
        CTX_DEVICE => write_val(dst, ctx.lcDevice),
        CTX_PKTRATE => write_val(dst, ctx.lcPktRate),
        CTX_PKTDATA => write_val(dst, ctx.lcPktData),
        CTX_PKTMODE => write_val(dst, ctx.lcPktMode),
        CTX_MOVEMASK => write_val(dst, ctx.lcMoveMask),
        CTX_BTNDNMASK => write_val(dst, ctx.lcBtnDnMask),
        CTX_BTNUPMASK => write_val(dst, ctx.lcBtnUpMask),
        CTX_INORGX => write_val(dst, ctx.lcInOrgX),
        CTX_INORGY => write_val(dst, ctx.lcInOrgY),
        CTX_INORGZ => write_val(dst, ctx.lcInOrgZ),
        CTX_INEXTX => write_val(dst, ctx.lcInExtX),
        CTX_INEXTY => write_val(dst, ctx.lcInExtY),
        CTX_INEXTZ => write_val(dst, ctx.lcInExtZ),
        CTX_OUTORGX => write_val(dst, ctx.lcOutOrgX),
        CTX_OUTORGY => write_val(dst, ctx.lcOutOrgY),
        CTX_OUTORGZ => write_val(dst, ctx.lcOutOrgZ),
        CTX_OUTEXTX => write_val(dst, ctx.lcOutExtX),
        CTX_OUTEXTY => write_val(dst, ctx.lcOutExtY),
        CTX_OUTEXTZ => write_val(dst, ctx.lcOutExtZ),
        CTX_SENSX => write_val(dst, ctx.lcSensX),
        CTX_SENSY => write_val(dst, ctx.lcSensY),
        CTX_SENSZ => write_val(dst, ctx.lcSensZ),
        CTX_SYSMODE => write_val(dst, ctx.lcSysMode),
        CTX_SYSORGX => write_val(dst, ctx.lcSysOrgX),
        CTX_SYSORGY => write_val(dst, ctx.lcSysOrgY),
        CTX_SYSEXTX => write_val(dst, ctx.lcSysExtX),
        CTX_SYSEXTY => write_val(dst, ctx.lcSysExtY),
        CTX_SYSSENSX => write_val(dst, ctx.lcSysSensX),
        CTX_SYSSENSY => write_val(dst, ctx.lcSysSensY),
        _ => 0,
    }
}

fn query_device(idx: u32, dst: *mut u8, wide: bool) -> u32 {
    match idx {
        DVC_NAME => write_str(dst, "Aside Tablet", wide),
        DVC_HARDWARE => write_val(dst, HWC_INTEGRATED | HWC_HARDPROX | HWC_PHYSID_CURSORS),
        DVC_NCSRTYPES => write_val(dst, 3u32),
        DVC_FIRSTCSR => write_val(dst, 0u32),
        DVC_PKTRATE => write_val(dst, PKT_RATE),
        DVC_PKTDATA | DVC_CSRDATA => write_val(dst, SUPPORTED_PKTDATA),
        DVC_PKTMODE => write_val(dst, 0u32),
        DVC_XMARGIN | DVC_YMARGIN | DVC_ZMARGIN => write_val(dst, 0i32),
        DVC_X | DVC_Y => write_val(
            dst,
            AXIS { axMin: 0, axMax: TABLET_EXT, axUnits: TU_INCHES, axResolution: make_fix32(1000, 0) },
        ),
        DVC_Z => write_val(dst, AXIS::default()),
        DVC_NPRESSURE => write_val(dst, AXIS { axMin: 0, axMax: MAX_PRESSURE, axUnits: TU_NONE, axResolution: 0 }),
        DVC_TPRESSURE => write_val(dst, AXIS::default()),
        DVC_ORIENTATION => {
            let axes = [
                AXIS { axMin: 0, axMax: 3599, axUnits: TU_CIRCLE, axResolution: make_fix32(3600, 0) },
                AXIS { axMin: -900, axMax: 900, axUnits: TU_CIRCLE, axResolution: make_fix32(3600, 0) },
                AXIS { axMin: 0, axMax: 3599, axUnits: TU_CIRCLE, axResolution: make_fix32(3600, 0) },
            ];
            write_val(dst, axes)
        }
        DVC_ROTATION => write_val(dst, [AXIS::default(); 3]),
        DVC_PNPID => write_str(dst, "ASIDE0001", wide),
        _ => 0,
    }
}

fn query_cursor(cursor: u32, idx: u32, dst: *mut u8, wide: bool) -> u32 {
    // Cursor 0 = generic/puck, 1 = stylus, 2 = eraser (matches Wacom CSR_TYPE conventions).
    let (name, csr_type, phys_id) = match cursor {
        0 => ("Aside Cursor", 0x0802u32, 0u32),
        1 => ("Aside Pen", 0x0822u32, 1u32),
        2 => ("Aside Eraser", 0x082Au32, 2u32),
        _ => return 0,
    };
    match idx {
        CSR_NAME => write_str(dst, name, wide),
        CSR_ACTIVE => write_val(dst, BOOL(1)),
        CSR_PKTDATA => write_val(dst, SUPPORTED_PKTDATA),
        CSR_BUTTONS => write_val(dst, 3u8),
        CSR_BUTTONBITS => write_val(dst, 3u8),
        CSR_BTNNAMES => write_multi_str(dst, &["Tip", "Barrel 1", "Barrel 2"], wide),
        CSR_BUTTONMAP => write_bytes(dst, &[0, 1, 2]),
        CSR_SYSBTNMAP => write_bytes(dst, &[SBN_LCLICK, SBN_RCLICK, SBN_MCLICK]),
        CSR_NPBUTTON => write_val(dst, 0u8),
        CSR_NPBTNMARKS => write_val(dst, [1u32, 1u32]),
        CSR_NPRESPONSE => {
            let mut curve = [0u32; 16];
            for (i, slot) in curve.iter_mut().enumerate() {
                *slot = (i as u32 * MAX_PRESSURE as u32) / 15;
            }
            write_val(dst, curve)
        }
        CSR_TPBUTTON => write_val(dst, 0u8),
        CSR_TPBTNMARKS => write_val(dst, [0u32, 0u32]),
        CSR_TPRESPONSE => write_val(dst, [0u32; 16]),
        CSR_PHYSID => write_val(dst, phys_id),
        CSR_MODE => write_val(dst, 0u32),
        CSR_MINPKTDATA => write_val(dst, 0u32),
        CSR_MINBUTTONS => write_val(dst, 0u32),
        CSR_CAPABILITIES => write_val(dst, 0u32),
        CSR_TYPE => write_val(dst, csr_type),
        _ => 0,
    }
}

pub fn wt_info(cat: u32, idx: u32, dst: *mut u8, wide: bool, open_ctxs: u32, open_sys_ctxs: u32) -> u32 {
    if cat == 0 && idx == 0 {
        // Spec: returns the largest buffer size required by any single WTInfo call.
        return std::mem::size_of::<LOGCONTEXTW>().max(256) as u32;
    }
    match cat {
        WTI_INTERFACE => match idx {
            IFC_WINTABID => write_str(dst, "Aside Wintab 1.4", wide),
            IFC_SPECVERSION => write_val(dst, 0x0104u16),
            IFC_IMPLVERSION => write_val(dst, 0x0100u16),
            IFC_NDEVICES => write_val(dst, 1u32),
            IFC_NCURSORS => write_val(dst, 3u32),
            IFC_NCONTEXTS => write_val(dst, 64u32),
            IFC_CTXOPTIONS => write_val(dst, CXO_SYSTEM | CXO_PEN | CXO_MESSAGES | CXO_MARGIN | CXO_MGNINSIDE | CXO_CSRMESSAGES),
            IFC_CTXSAVESIZE => write_val(dst, std::mem::size_of::<LOGCONTEXTW>() as u32),
            IFC_NEXTENSIONS => write_val(dst, 0u32),
            IFC_NMANAGERS => write_val(dst, 1u32),
            _ => 0,
        },
        WTI_STATUS => match idx {
            STA_CONTEXTS => write_val(dst, open_ctxs),
            STA_SYSCTXS => write_val(dst, open_sys_ctxs),
            STA_PKTRATE => write_val(dst, PKT_RATE),
            STA_PKTDATA => write_val(dst, SUPPORTED_PKTDATA),
            STA_MANAGERS => write_val(dst, 0u32),
            STA_SYSTEM => write_val(dst, BOOL(1)),
            STA_BUTTONUSE | STA_SYSBTNUSE => write_val(dst, 0u32),
            _ => 0,
        },
        WTI_DEFCONTEXT | WTI_DDCTXS => query_context(idx, dst, wide, false),
        WTI_DEFSYSCTX | WTI_DSCTXS => query_context(idx, dst, wide, true),
        WTI_DEVICES => query_device(idx, dst, wide),
        c if (WTI_CURSORS..WTI_CURSORS + 3).contains(&c) => query_cursor(c - WTI_CURSORS, idx, dst, wide),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_queries_work() {
        assert!(wt_info(0, 0, std::ptr::null_mut(), true, 0, 0) >= 212);

        let mut ver = 0u16;
        let n = wt_info(WTI_INTERFACE, IFC_SPECVERSION, &mut ver as *mut u16 as *mut u8, true, 0, 0);
        assert_eq!(n, 2);
        assert_eq!(ver, 0x0104);

        let mut pressure = AXIS::default();
        let n = wt_info(WTI_DEVICES, DVC_NPRESSURE, &mut pressure as *mut AXIS as *mut u8, true, 0, 0);
        assert_eq!(n, 16);
        assert_eq!((pressure.axMin, pressure.axMax), (0, MAX_PRESSURE));

        let mut lc = unsafe { std::mem::zeroed::<LOGCONTEXTW>() };
        let n = wt_info(WTI_DEFSYSCTX, 0, &mut lc as *mut LOGCONTEXTW as *mut u8, true, 0, 0);
        assert_eq!(n as usize, std::mem::size_of::<LOGCONTEXTW>());
        assert!(lc.lcOutExtY < 0);
        assert_eq!(lc.lcMsgBase, WT_DEFBASE);
    }
}
