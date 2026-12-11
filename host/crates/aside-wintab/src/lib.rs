//! Aside Wintab 1.4 provider (`wintab32.dll`, M5.4).
//!
//! Exported entry points follow the Wintab 1.4 specification and standard ordinals (`wintab32.def`).
//! Pen samples arrive from `aside-session` over the local named pipe `\\.\pipe\aside-wintab`.

#![allow(non_snake_case, clippy::missing_safety_doc)]

pub mod abi;
pub mod info;
pub mod packet;
pub mod state;

use std::ffi::c_void;
use std::panic::catch_unwind;

use windows::core::BOOL;
use windows::Win32::Foundation::HWND;

use crate::abi::*;

fn guard<T>(default: T, f: impl FnOnce() -> T + std::panic::UnwindSafe) -> T {
    catch_unwind(f).unwrap_or(default)
}

#[no_mangle]
pub unsafe extern "system" fn WTInfoA(wCategory: u32, nIndex: u32, lpOutput: *mut c_void) -> u32 {
    guard(0, || {
        let (total, sys) = state::counts();
        info::wt_info(wCategory, nIndex, lpOutput as *mut u8, false, total, sys)
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTInfoW(wCategory: u32, nIndex: u32, lpOutput: *mut c_void) -> u32 {
    guard(0, || {
        let (total, sys) = state::counts();
        info::wt_info(wCategory, nIndex, lpOutput as *mut u8, true, total, sys)
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTOpenA(hWnd: HWND, lpLogCtx: *const LOGCONTEXTA, fEnable: BOOL) -> HCTX {
    guard(0, || {
        if lpLogCtx.is_null() {
            return 0;
        }
        let lc = LOGCONTEXTW::from_ansi(&*lpLogCtx);
        state::open(hWnd, lc, fEnable.as_bool())
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTOpenW(hWnd: HWND, lpLogCtx: *const LOGCONTEXTW, fEnable: BOOL) -> HCTX {
    guard(0, || {
        if lpLogCtx.is_null() {
            return 0;
        }
        state::open(hWnd, *lpLogCtx, fEnable.as_bool())
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTClose(hCtx: HCTX) -> BOOL {
    guard(BOOL(0), || BOOL(state::close(hCtx) as i32))
}

#[no_mangle]
pub unsafe extern "system" fn WTPacketsGet(hCtx: HCTX, cMaxPkts: i32, lpPkts: *mut c_void) -> i32 {
    guard(0, || state::packets_read(hCtx, cMaxPkts, lpPkts as *mut u8, true))
}

#[no_mangle]
pub unsafe extern "system" fn WTPacketsPeek(hCtx: HCTX, cMaxPkts: i32, lpPkts: *mut c_void) -> i32 {
    guard(0, || state::packets_read(hCtx, cMaxPkts, lpPkts as *mut u8, false))
}

#[no_mangle]
pub unsafe extern "system" fn WTPacket(hCtx: HCTX, wSerial: u32, lpPkt: *mut c_void) -> BOOL {
    guard(BOOL(0), || BOOL(state::packet_by_serial(hCtx, wSerial, lpPkt as *mut u8) as i32))
}

#[no_mangle]
pub unsafe extern "system" fn WTEnable(hCtx: HCTX, fEnable: BOOL) -> BOOL {
    guard(BOOL(0), || BOOL(state::enable(hCtx, fEnable.as_bool()) as i32))
}

#[no_mangle]
pub unsafe extern "system" fn WTOverlap(hCtx: HCTX, fToTop: BOOL) -> BOOL {
    guard(BOOL(0), || BOOL(state::overlap(hCtx, fToTop.as_bool()) as i32))
}

#[no_mangle]
pub unsafe extern "system" fn WTConfig(_hCtx: HCTX, _hWnd: HWND) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTGetA(hCtx: HCTX, lpLogCtx: *mut LOGCONTEXTA) -> BOOL {
    guard(BOOL(0), || {
        if lpLogCtx.is_null() {
            return BOOL(0);
        }
        let Some(lc) = state::get_context(hCtx) else {
            return BOOL(0);
        };
        *lpLogCtx = lc.to_ansi();
        BOOL(1)
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTGetW(hCtx: HCTX, lpLogCtx: *mut LOGCONTEXTW) -> BOOL {
    guard(BOOL(0), || {
        if lpLogCtx.is_null() {
            return BOOL(0);
        }
        let Some(lc) = state::get_context(hCtx) else {
            return BOOL(0);
        };
        *lpLogCtx = lc;
        BOOL(1)
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTSetA(hCtx: HCTX, lpLogCtx: *const LOGCONTEXTA) -> BOOL {
    guard(BOOL(0), || {
        if lpLogCtx.is_null() {
            return BOOL(0);
        }
        BOOL(state::set_context(hCtx, LOGCONTEXTW::from_ansi(&*lpLogCtx)) as i32)
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTSetW(hCtx: HCTX, lpLogCtx: *const LOGCONTEXTW) -> BOOL {
    guard(BOOL(0), || {
        if lpLogCtx.is_null() {
            return BOOL(0);
        }
        BOOL(state::set_context(hCtx, *lpLogCtx) as i32)
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTExtGet(_hCtx: HCTX, _wExt: u32, _lpData: *mut c_void) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTExtSet(_hCtx: HCTX, _wExt: u32, _lpData: *const c_void) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTSave(hCtx: HCTX, lpData: *mut c_void) -> BOOL {
    guard(BOOL(0), || {
        if lpData.is_null() {
            return BOOL(0);
        }
        let Some(lc) = state::get_context(hCtx) else {
            return BOOL(0);
        };
        *(lpData as *mut LOGCONTEXTW) = lc;
        BOOL(1)
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTRestore(hWnd: HWND, lpSaveInfo: *const c_void, fEnable: BOOL) -> HCTX {
    guard(0, || {
        if lpSaveInfo.is_null() {
            return 0;
        }
        let lc = *(lpSaveInfo as *const LOGCONTEXTW);
        state::open(hWnd, lc, fEnable.as_bool())
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTDataGet(
    hCtx: HCTX,
    wBegin: u32,
    wEnd: u32,
    cMaxPkts: i32,
    lpPkts: *mut c_void,
    lpNPkts: *mut i32,
) -> i32 {
    guard(0, || {
        let (copied, total) = state::data_range(hCtx, wBegin, wEnd, cMaxPkts, lpPkts as *mut u8, true);
        if !lpNPkts.is_null() {
            *lpNPkts = total;
        }
        copied
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTDataPeek(
    hCtx: HCTX,
    wBegin: u32,
    wEnd: u32,
    cMaxPkts: i32,
    lpPkts: *mut c_void,
    lpNPkts: *mut i32,
) -> i32 {
    guard(0, || {
        let (copied, total) = state::data_range(hCtx, wBegin, wEnd, cMaxPkts, lpPkts as *mut u8, false);
        if !lpNPkts.is_null() {
            *lpNPkts = total;
        }
        copied
    })
}

#[no_mangle]
pub unsafe extern "system" fn WTQueueSizeGet(hCtx: HCTX) -> i32 {
    guard(0, || state::queue_size_get(hCtx))
}

#[no_mangle]
pub unsafe extern "system" fn WTQueueSizeSet(hCtx: HCTX, nPkts: i32) -> BOOL {
    guard(BOOL(0), || BOOL(state::queue_size_set(hCtx, nPkts) as i32))
}

#[no_mangle]
pub unsafe extern "system" fn WTQueuePacketsEx(hCtx: HCTX, lpOld: *mut u32, lpNew: *mut u32) -> BOOL {
    guard(BOOL(0), || match state::queue_packets_ex(hCtx) {
        Some((old, new)) => {
            if !lpOld.is_null() {
                *lpOld = old;
            }
            if !lpNew.is_null() {
                *lpNew = new;
            }
            BOOL(1)
        }
        None => BOOL(0),
    })
}

// Manager API stubs (not used by drawing apps, exported so GetProcAddress checks succeed)

#[no_mangle]
pub unsafe extern "system" fn WTMgrOpen(_hWnd: HWND, _wMsgBase: u32) -> HMGR {
    1
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrClose(_hMgr: HMGR) -> BOOL {
    BOOL(1)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrContextEnum(_hMgr: HMGR, _lpEnumFunc: *const c_void, _lParam: isize) -> BOOL {
    BOOL(1)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrContextOwner(_hMgr: HMGR, _hCtx: HCTX) -> HWND {
    HWND::default()
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrDefContext(_hMgr: HMGR, _fSystem: BOOL) -> HCTX {
    0
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrDefContextEx(_hMgr: HMGR, _wDevice: u32, _fSystem: BOOL) -> HCTX {
    0
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrDeviceConfig(_hMgr: HMGR, _wDevice: u32, _hWnd: HWND) -> u32 {
    0
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrExt(_hMgr: HMGR, _wExt: u32, _lpData: *mut c_void) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrCsrEnable(_hMgr: HMGR, _wCursor: u32, _fEnable: BOOL) -> BOOL {
    BOOL(1)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrCsrButtonMap(
    _hMgr: HMGR,
    _wCursor: u32,
    _lpLogBtns: *const u8,
    _lpSysBtns: *const u8,
) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrCsrPressureBtnMarks(_hMgr: HMGR, _wCursor: u32, _dwNMarks: u32, _dwTMarks: u32) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrCsrPressureResponse(_hMgr: HMGR, _wCursor: u32, _lpNResp: *const u32, _lpTResp: *const u32) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrCsrExt(_hMgr: HMGR, _wCursor: u32, _wExt: u32, _lpData: *mut c_void) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrConfigReplaceExA(
    _hMgr: HMGR,
    _fInstall: BOOL,
    _lpszModule: *const u8,
    _lpszCfgProc: *const u8,
) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrConfigReplaceExW(
    _hMgr: HMGR,
    _fInstall: BOOL,
    _lpszModule: *const u16,
    _lpszCfgProc: *const u16,
) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrPacketHookExA(
    _hMgr: HMGR,
    _nType: i32,
    _lpszModule: *const u8,
    _lpszHookProc: *const u8,
) -> usize {
    0
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrPacketHookExW(
    _hMgr: HMGR,
    _nType: i32,
    _lpszModule: *const u16,
    _lpszHookProc: *const u16,
) -> usize {
    0
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrPacketUnhook(_hHook: usize) -> BOOL {
    BOOL(0)
}

#[no_mangle]
pub unsafe extern "system" fn WTMgrPacketHookNext(_hHook: usize, _nCode: i32, _wParam: usize, _lParam: isize) -> isize {
    0
}
