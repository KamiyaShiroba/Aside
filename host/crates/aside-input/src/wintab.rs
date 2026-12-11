//! Wintab pen output (M5.4): broadcasts pen packets to connected `wintab32.dll` clients over
//! `\\.\pipe\aside-wintab` and drives the system mouse cursor via `SendInput` (no four-point star).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use aside_proto::wintab::{
    tilt_to_orientation, WirePenPacket, BTN_BARREL_1, BTN_BARREL_2, BTN_TIP, FLAG_INVERTED, FLAG_IN_CONTACT,
    FLAG_IN_PROXIMITY, FLAG_TILT_VALID, MAX_PRESSURE, PIPE_NAME,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_PIPE_CONNECTED, HANDLE, INVALID_HANDLE_VALUE,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, WriteFile, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_GENERIC_READ,
    FILE_SHARE_NONE, OPEN_EXISTING, PIPE_ACCESS_OUTBOUND,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, SetNamedPipeHandleState, PIPE_NOWAIT, PIPE_READMODE_MESSAGE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_MESSAGE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
};

use crate::{mouse_button, mouse_move_abs, Button, Phase};

/// Pen input in Wintab mode: mouse cursor/clicks via `SendInput`, pressure and tilt over the
/// local Wintab pipe (`\\.\pipe\aside-wintab`).
pub struct WintabPen {
    stop: Arc<AtomicBool>,
    clients: Arc<Mutex<Vec<usize>>>,
    accept: Option<JoinHandle<()>>,
    in_proximity: bool,
    in_contact: bool,
    mouse_down: bool,
    last_xy: (f32, f32),
    last_eraser: bool,
    last_buttons: u8,
}

fn wide_pipe() -> Vec<u16> {
    PIPE_NAME.encode_utf16().chain(std::iter::once(0)).collect()
}

fn create_pipe_instance(first: bool) -> Option<HANDLE> {
    let name = wide_pipe();
    let mut open_mode = PIPE_ACCESS_OUTBOUND;
    if first {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let pipe_mode = PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            open_mode,
            pipe_mode,
            PIPE_UNLIMITED_INSTANCES,
            32 * 1024,
            0,
            0,
            None,
        )
    };
    if h == INVALID_HANDLE_VALUE {
        None
    } else {
        Some(h)
    }
}

fn accept_loop(stop: Arc<AtomicBool>, clients: Arc<Mutex<Vec<usize>>>) {
    let mut first = true;
    while !stop.load(Ordering::Acquire) {
        let Some(pipe) = create_pipe_instance(first) else {
            // Another instance may still be tearing down; retry without FIRST_PIPE_INSTANCE.
            first = false;
            std::thread::sleep(std::time::Duration::from_millis(100));
            continue;
        };
        first = false;
        let ok = unsafe { ConnectNamedPipe(pipe, None) };
        let connected = ok.is_ok() || unsafe { GetLastError() } == ERROR_PIPE_CONNECTED;
        if !connected || stop.load(Ordering::Acquire) {
            unsafe {
                let _ = CloseHandle(pipe);
            }
            continue;
        }
        // Switch connected handle to non-blocking so a stalled drawing app can never stall input.
        let mut mode = PIPE_READMODE_MESSAGE | PIPE_NOWAIT;
        unsafe {
            let _ = SetNamedPipeHandleState(pipe, Some(&mut mode), None, None);
        }
        clients.lock().unwrap().push(pipe.0 as usize);
        tracing::debug!("wintab client connected");
    }
}

impl WintabPen {
    pub fn new() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let clients = Arc::new(Mutex::new(Vec::new()));
        let s = stop.clone();
        let c = clients.clone();
        let accept = std::thread::Builder::new()
            .name("aside-wintab-pipe".into())
            .spawn(move || accept_loop(s, c))
            .ok();
        Self {
            stop,
            clients,
            accept,
            in_proximity: false,
            in_contact: false,
            mouse_down: false,
            last_xy: (0.0, 0.0),
            last_eraser: false,
            last_buttons: 0,
        }
    }

    pub fn active(&self) -> bool {
        self.in_proximity
    }

    pub fn in_contact(&self) -> bool {
        self.in_contact
    }

    fn broadcast(&self, pkt: &WirePenPacket) {
        let bytes = pkt.to_bytes();
        let mut list = self.clients.lock().unwrap();
        if list.is_empty() {
            return;
        }
        list.retain(|&raw| {
            let h = HANDLE(raw as *mut std::ffi::c_void);
            let mut written = 0u32;
            match unsafe { WriteFile(h, Some(&bytes), Some(&mut written), None) } {
                Ok(()) => true,
                Err(e) => {
                    // ERROR_NO_DATA (232) / ERROR_BROKEN_PIPE (109) = client closed the pipe.
                    // In PIPE_NOWAIT a full buffer returns ERROR_PIPE_BUSY (231) or 0 bytes.
                    let code = e.code().0 as u32 & 0xFFFF;
                    if code == 231 {
                        true
                    } else {
                        unsafe {
                            let _ = CloseHandle(h);
                        }
                        tracing::debug!("wintab client disconnected (err {code})");
                        false
                    }
                }
            }
        });
    }

    fn build_packet(
        &self,
        in_proximity: bool,
        in_contact: bool,
        eraser: bool,
        x_px: f32,
        y_px: f32,
        pressure: u32,
        raw_buttons: u8,
        tilt_rot: Option<(f64, f64)>,
    ) -> WirePenPacket {
        let (desk_left, desk_top, desk_width, desk_height) = unsafe {
            (
                GetSystemMetrics(SM_XVIRTUALSCREEN),
                GetSystemMetrics(SM_YVIRTUALSCREEN),
                GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
                GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
            )
        };
        let mut flags = 0u16;
        if in_proximity {
            flags |= FLAG_IN_PROXIMITY;
        }
        if in_contact {
            flags |= FLAG_IN_CONTACT;
        }
        if eraser {
            flags |= FLAG_INVERTED;
        }
        let (azimuth, altitude) = match tilt_rot {
            Some((t, r)) => {
                flags |= FLAG_TILT_VALID;
                tilt_to_orientation(t, r, eraser)
            }
            None => (0, if eraser { -900 } else { 900 }),
        };
        let mut buttons = 0u32;
        if in_contact {
            buttons |= BTN_TIP;
        }
        if raw_buttons & 0x01 != 0 {
            buttons |= BTN_BARREL_1;
        }
        if raw_buttons & 0x02 != 0 {
            buttons |= BTN_BARREL_2;
        }
        WirePenPacket {
            flags,
            x_px,
            y_px,
            desk_left,
            desk_top,
            desk_width,
            desk_height,
            pressure: if in_contact { pressure.clamp(1, MAX_PRESSURE) } else { 0 },
            buttons,
            azimuth,
            altitude,
            twist: 0,
            time_ms: unsafe { GetTickCount() },
        }
    }

    /// Handles one pen event: broadcasts a Wintab packet and injects corresponding mouse motion/clicks.
    #[allow(clippy::too_many_arguments)]
    pub fn event(
        &mut self,
        phase: Phase,
        x_px: f32,
        y_px: f32,
        pressure_01: f32,
        eraser: bool,
        raw_buttons: u8,
        tilt_rot: Option<(f64, f64)>,
    ) {
        let p_wintab = (pressure_01.clamp(0.0, 1.0) * MAX_PRESSURE as f32).round() as u32;
        let (mx, my) = (x_px.round() as i32, y_px.round() as i32);
        self.last_xy = (x_px, y_px);
        self.last_eraser = eraser;
        self.last_buttons = raw_buttons;

        match phase {
            Phase::Down => {
                mouse_move_abs(mx, my);
                let pkt = self.build_packet(true, true, eraser, x_px, y_px, p_wintab.max(1), raw_buttons, tilt_rot);
                // Send the Wintab packet before the mouse press so apps reading WTPacketsGet inside
                // WM_LBUTTONDOWN already see the initial pressure.
                self.broadcast(&pkt);
                if !self.mouse_down {
                    mouse_button(Button::Left, true);
                    self.mouse_down = true;
                }
                self.in_proximity = true;
                self.in_contact = true;
            }
            Phase::Move if self.in_contact => {
                let pkt = self.build_packet(true, true, eraser, x_px, y_px, p_wintab.max(1), raw_buttons, tilt_rot);
                self.broadcast(&pkt);
                mouse_move_abs(mx, my);
                self.in_proximity = true;
            }
            Phase::Move | Phase::Hover => {
                let pkt = self.build_packet(true, false, eraser, x_px, y_px, 0, raw_buttons, tilt_rot);
                self.broadcast(&pkt);
                mouse_move_abs(mx, my);
                self.in_proximity = true;
                self.in_contact = false;
            }
            Phase::Up => {
                let pkt = self.build_packet(true, false, eraser, x_px, y_px, 0, raw_buttons, tilt_rot);
                self.broadcast(&pkt);
                if self.mouse_down {
                    mouse_button(Button::Left, false);
                    self.mouse_down = false;
                }
                mouse_move_abs(mx, my);
                self.in_proximity = true;
                self.in_contact = false;
            }
            Phase::Cancel => self.leave(),
        }
    }

    pub fn button_only(&mut self, eraser: bool, raw_buttons: u8) {
        if !self.in_proximity {
            return;
        }
        self.last_eraser = eraser;
        self.last_buttons = raw_buttons;
        let pkt = self.build_packet(
            true,
            self.in_contact,
            eraser,
            self.last_xy.0,
            self.last_xy.1,
            if self.in_contact { 1 } else { 0 },
            raw_buttons,
            None,
        );
        self.broadcast(&pkt);
    }

    pub fn leave(&mut self) {
        if self.mouse_down {
            mouse_button(Button::Left, false);
            self.mouse_down = false;
        }
        if self.in_proximity {
            let pkt = self.build_packet(
                false,
                false,
                self.last_eraser,
                self.last_xy.0,
                self.last_xy.1,
                0,
                0,
                None,
            );
            self.broadcast(&pkt);
            self.in_proximity = false;
        }
        self.in_contact = false;
    }
}

impl Default for WintabPen {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for WintabPen {
    fn drop(&mut self) {
        self.leave();
        self.stop.store(true, Ordering::Release);
        // Poke the blocking ConnectNamedPipe call so the accept thread exits immediately.
        let name = wide_pipe();
        if let Ok(h) = unsafe {
            CreateFileW(
                PCWSTR(name.as_ptr()),
                FILE_GENERIC_READ.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        } {
            unsafe {
                let _ = CloseHandle(h);
            }
        }
        if let Some(t) = self.accept.take() {
            let _ = t.join();
        }
        for raw in self.clients.lock().unwrap().drain(..) {
            unsafe {
                let _ = CloseHandle(HANDLE(raw as *mut std::ffi::c_void));
            }
        }
    }
}
