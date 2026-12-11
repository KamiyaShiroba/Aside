//! End-to-end verification tool for Aside's `wintab32.dll` (M5.4).
//!
//! Loads `wintab32.dll` explicitly via `LoadLibraryW` (so it can be tested on machines that
//! already have a third-party driver like Wacom in System32 without touching System32).
//!
//! Usage:
//! - `cargo run -p aside-wintab --example wintab_check -- --self-test`
//!     Spawns a local `\\.\pipe\aside-wintab` mock server, opens a real Wintab context on a
//!     Win32 window, drives hover/down/move/eraser/up/leave packets through the pipe, and
//!     asserts `WT_PROXIMITY` and `WT_PACKET` + `WTPacketsGet` values.
//! - `cargo run -p aside-wintab --example wintab_check -- [path\to\wintab32.dll]`
//!     Opens a window and logs live Wintab packets coming from `aside-session` (with
//!     `ASIDE_PEN_INPUT=wintab` or installed System32 DLL).

use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use aside_proto::wintab::{
    tilt_to_orientation, WirePenPacket, BTN_BARREL_1, BTN_TIP, FLAG_INVERTED, FLAG_IN_CONTACT,
    FLAG_IN_PROXIMITY, FLAG_TILT_VALID, PIPE_NAME,
};
use windows::core::{BOOL, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, HMODULE, HWND, INVALID_HANDLE_VALUE, LPARAM,
    LRESULT, WPARAM,
};
use windows::Win32::Storage::FileSystem::{
    WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_OUTBOUND,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_MESSAGE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use wintab32::abi::*;

type FnWTInfoW = unsafe extern "system" fn(u32, u32, *mut c_void) -> u32;
type FnWTOpenW = unsafe extern "system" fn(HWND, *const LOGCONTEXTW, BOOL) -> HCTX;
type FnWTClose = unsafe extern "system" fn(HCTX) -> BOOL;
type FnWTPacketsGet = unsafe extern "system" fn(HCTX, i32, *mut c_void) -> i32;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct TestPacket {
    pk_context: HCTX,
    pk_status: u32,
    pk_time: u32,
    pk_changed: WTPKT,
    pk_serial: u32,
    pk_cursor: u32,
    pk_buttons: u32,
    pk_x: i32,
    pk_y: i32,
    pk_normal_pressure: u32,
    pk_orientation: ORIENTATION,
}

struct Api {
    _lib: HMODULE,
    wt_info: FnWTInfoW,
    wt_open: FnWTOpenW,
    wt_close: FnWTClose,
    wt_packets_get: FnWTPacketsGet,
}

unsafe fn load_api(path: &PathBuf) -> Api {
    let w: Vec<u16> = path.to_string_lossy().encode_utf16().chain(std::iter::once(0)).collect();
    let lib = LoadLibraryW(PCWSTR(w.as_ptr())).expect("LoadLibraryW failed");
    macro_rules! sym {
        ($name:literal, $ty:ty) => {{
            let p = GetProcAddress(lib, PCSTR(concat!($name, "\0").as_ptr())).expect($name);
            std::mem::transmute::<_, $ty>(p)
        }};
    }
    Api {
        _lib: lib,
        wt_info: sym!("WTInfoW", FnWTInfoW),
        wt_open: sym!("WTOpenW", FnWTOpenW),
        wt_close: sym!("WTClose", FnWTClose),
        wt_packets_get: sym!("WTPacketsGet", FnWTPacketsGet),
    }
}

struct Collector {
    wt_packets_get: FnWTPacketsGet,
    prox_enters: AtomicU32,
    prox_leaves: AtomicU32,
    packets: Mutex<Vec<TestPacket>>,
    live_print: bool,
}

static COLLECTOR: std::sync::OnceLock<Arc<Collector>> = std::sync::OnceLock::new();

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if let Some(col) = COLLECTOR.get() {
        if msg == WT_DEFBASE + WT_PROXIMITY_OFF {
            let enter = (lp.0 & 0xFFFF) != 0;
            if enter {
                col.prox_enters.fetch_add(1, Ordering::Relaxed);
            } else {
                col.prox_leaves.fetch_add(1, Ordering::Relaxed);
            }
            if col.live_print {
                println!("WT_PROXIMITY: {}", if enter { "ENTER" } else { "LEAVE" });
            }
            return LRESULT(0);
        }
        if msg == WT_DEFBASE + WT_PACKET_OFF {
            let hctx = lp.0 as HCTX;
            let mut buf = [TestPacket::default(); 16];
            let n = (col.wt_packets_get)(hctx, buf.len() as i32, buf.as_mut_ptr() as *mut c_void);
            let mut list = col.packets.lock().unwrap();
            for p in &buf[..n.max(0) as usize] {
                if col.live_print {
                    println!(
                        "PKT #{:<4} xy=({:5},{:5}) p={:4} cur={} btn=0x{:x} az={:4} alt={:4} st=0x{:x}",
                        p.pk_serial,
                        p.pk_x,
                        p.pk_y,
                        p.pk_normal_pressure,
                        p.pk_cursor,
                        p.pk_buttons,
                        p.pk_orientation.orAzimuth,
                        p.pk_orientation.orAltitude,
                        p.pk_status
                    );
                }
                list.push(*p);
            }
            return LRESULT(0);
        }
    }
    if msg == WM_DESTROY {
        PostQuitMessage(0);
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn default_dll_path() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    // target/<profile>/examples/wintab_check.exe -> target/<profile>/wintab32.dll
    exe.parent().unwrap().parent().unwrap().join("wintab32.dll")
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let self_test = args.iter().any(|a| a == "--self-test");
    let dll = args
        .iter()
        .find(|a| !a.starts_with('-'))
        .map(PathBuf::from)
        .unwrap_or_else(default_dll_path);

    println!("Loading {}", dll.display());
    let api = unsafe { load_api(&dll) };

    // 1. Query WTInfoW
    let mut id_buf = [0u16; 64];
    let n = unsafe { (api.wt_info)(WTI_INTERFACE, IFC_WINTABID, id_buf.as_mut_ptr() as *mut c_void) };
    let id = String::from_utf16_lossy(&id_buf[..(n as usize / 2).saturating_sub(1)]);
    let mut spec = 0u16;
    unsafe { (api.wt_info)(WTI_INTERFACE, IFC_SPECVERSION, &mut spec as *mut u16 as *mut c_void) };
    let mut pressure = AXIS::default();
    unsafe { (api.wt_info)(WTI_DEVICES, DVC_NPRESSURE, &mut pressure as *mut AXIS as *mut c_void) };
    let mut lc = unsafe { std::mem::zeroed::<LOGCONTEXTW>() };
    let lc_n = unsafe { (api.wt_info)(WTI_DEFSYSCTX, 0, &mut lc as *mut LOGCONTEXTW as *mut c_void) };
    println!("WTInfoW: id={id:?} spec={}.{} pressure={}..{} lc_bytes={lc_n} out=({},{} {}x{})",
        spec >> 8, spec & 0xFF, pressure.axMin, pressure.axMax, lc.lcOutOrgX, lc.lcOutOrgY, lc.lcOutExtX, lc.lcOutExtY);
    assert_eq!(id, "Aside Wintab 1.4");
    assert_eq!(spec, 0x0104);
    assert_eq!(pressure.axMax, MAX_PRESSURE);

    // 2. Register window and open Wintab context
    let col = Arc::new(Collector {
        wt_packets_get: api.wt_packets_get,
        prox_enters: AtomicU32::new(0),
        prox_leaves: AtomicU32::new(0),
        packets: Mutex::new(Vec::new()),
        live_print: !self_test,
    });
    let _ = COLLECTOR.set(col.clone());

    let hinst = unsafe { GetModuleHandleW(None).unwrap() };
    let cls: Vec<u16> = "AsideWintabCheck\0".encode_utf16().collect();
    let title: Vec<u16> = "Aside Wintab Check\0".encode_utf16().collect();
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinst.into(),
        lpszClassName: PCWSTR(cls.as_ptr()),
        ..Default::default()
    };
    unsafe { RegisterClassW(&wc) };
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            if self_test { WS_OVERLAPPEDWINDOW } else { WS_OVERLAPPEDWINDOW | WS_VISIBLE },
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            640,
            400,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .expect("CreateWindowExW failed")
    };

    lc.lcOptions |= CXO_MESSAGES | CXO_SYSTEM;
    lc.lcPktData = SUPPORTED_PKTDATA;
    lc.lcMoveMask = SUPPORTED_PKTDATA;
    if self_test {
        lc.lcOutOrgX = 0;
        lc.lcOutOrgY = 0;
        lc.lcOutExtX = 1920;
        lc.lcOutExtY = -1080;
    }

    let hctx = unsafe { (api.wt_open)(hwnd, &lc, BOOL(1)) };
    assert_ne!(hctx, 0, "WTOpenW failed");
    println!("WTOpenW -> hctx=0x{hctx:x}");

    if self_test {
        run_self_test(col.clone());
        unsafe {
            assert!((api.wt_close)(hctx).as_bool());
            let _ = DestroyWindow(hwnd);
        }
        println!("SELF-TEST PASSED");
        return;
    }

    println!("Listening for live Wintab packets on {PIPE_NAME} (close the window or Ctrl+C to quit)...");
    unsafe {
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = (api.wt_close)(hctx);
    }
}

fn run_self_test(col: Arc<Collector>) {
    let done = Arc::new(AtomicBool::new(false));
    let done_srv = done.clone();
    let srv = std::thread::spawn(move || {
        let wide: Vec<u16> = PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        let pipe = unsafe {
            CreateNamedPipeW(
                PCWSTR(wide.as_ptr()),
                PIPE_ACCESS_OUTBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_UNLIMITED_INSTANCES,
                16 * 1024,
                0,
                0,
                None,
            )
        };
        assert_ne!(pipe, INVALID_HANDLE_VALUE, "CreateNamedPipeW failed (is aside-session already running in Wintab mode?)");
        let ok = unsafe { ConnectNamedPipe(pipe, None) };
        assert!(ok.is_ok() || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED);

        let (az, alt) = tilt_to_orientation(30.0, 270.0, false);
        let samples = [
            // 1. Hover enter
            WirePenPacket {
                flags: FLAG_IN_PROXIMITY,
                x_px: 480.0,
                y_px: 270.0,
                desk_left: 0,
                desk_top: 0,
                desk_width: 1920,
                desk_height: 1080,
                pressure: 0,
                buttons: 0,
                azimuth: 0,
                altitude: 900,
                twist: 0,
                time_ms: 10,
            },
            // 2. Pen down with pressure + tilt + barrel button
            WirePenPacket {
                flags: FLAG_IN_PROXIMITY | FLAG_IN_CONTACT | FLAG_TILT_VALID,
                x_px: 960.0,
                y_px: 540.0,
                desk_left: 0,
                desk_top: 0,
                desk_width: 1920,
                desk_height: 1080,
                pressure: 5000,
                buttons: BTN_TIP | BTN_BARREL_1,
                azimuth: az,
                altitude: alt,
                twist: 0,
                time_ms: 20,
            },
            // 3. Eraser inverted
            WirePenPacket {
                flags: FLAG_IN_PROXIMITY | FLAG_IN_CONTACT | FLAG_INVERTED,
                x_px: 1440.0,
                y_px: 810.0,
                desk_left: 0,
                desk_top: 0,
                desk_width: 1920,
                desk_height: 1080,
                pressure: 7000,
                buttons: BTN_TIP,
                azimuth: 0,
                altitude: -900,
                twist: 0,
                time_ms: 30,
            },
            // 4. Proximity leave
            WirePenPacket {
                flags: 0,
                x_px: 1440.0,
                y_px: 810.0,
                desk_left: 0,
                desk_top: 0,
                desk_width: 1920,
                desk_height: 1080,
                pressure: 0,
                buttons: 0,
                azimuth: 0,
                altitude: 900,
                twist: 0,
                time_ms: 40,
            },
        ];
        for s in &samples {
            let bytes = s.to_bytes();
            let mut written = 0u32;
            unsafe { WriteFile(pipe, Some(&bytes), Some(&mut written), None).unwrap() };
            assert_eq!(written as usize, bytes.len());
        }
        // Keep pipe open briefly so the client drains all messages before EOF.
        let t0 = Instant::now();
        while !done_srv.load(Ordering::Acquire) && t0.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(10));
        }
        unsafe {
            let _ = CloseHandle(pipe);
        }
    });

    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        if col.prox_leaves.load(Ordering::Relaxed) >= 1 && col.packets.lock().unwrap().len() >= 3 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    done.store(true, Ordering::Release);
    srv.join().unwrap();

    assert_eq!(col.prox_enters.load(Ordering::Relaxed), 1, "expected 1 WT_PROXIMITY enter");
    assert_eq!(col.prox_leaves.load(Ordering::Relaxed), 1, "expected 1 WT_PROXIMITY leave");
    let pkts = col.packets.lock().unwrap();
    assert_eq!(pkts.len(), 3, "expected 3 data packets, got {}", pkts.len());
    // Packet 1: hover
    assert!((pkts[0].pk_x - 480).abs() <= 1 && (pkts[0].pk_y - 270).abs() <= 1);
    assert_eq!(pkts[0].pk_normal_pressure, 0);
    assert_eq!(pkts[0].pk_cursor, 1);
    // Packet 2: pen down with pressure 5000, tilt east (azimuth 900, altitude 600), tip + barrel1
    assert!((pkts[1].pk_x - 960).abs() <= 1 && (pkts[1].pk_y - 540).abs() <= 1);
    assert_eq!(pkts[1].pk_normal_pressure, 5000);
    assert_eq!(pkts[1].pk_buttons, BTN_TIP | BTN_BARREL_1);
    assert_eq!(pkts[1].pk_orientation, ORIENTATION { orAzimuth: 900, orAltitude: 600, orTwist: 0 });
    // Packet 3: eraser
    assert!((pkts[2].pk_x - 1440).abs() <= 1 && (pkts[2].pk_y - 810).abs() <= 1);
    assert_eq!(pkts[2].pk_normal_pressure, 7000);
    assert_eq!(pkts[2].pk_cursor, 2);
    assert_ne!(pkts[2].pk_status & TPS_INVERT, 0);
    println!("Verified {} packets over {} (proximity enter/leave, xy, pressure, tilt, buttons, eraser)", pkts.len(), PIPE_NAME);
}
