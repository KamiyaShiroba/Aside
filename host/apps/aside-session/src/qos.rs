//! Marks the video flow as audio/video traffic through qWAVE, as Sunshine does. Windows then
//! sets DSCP on the packets (CS5 on networks that honour it), and access points with WMM put
//! them in the Wi-Fi video queue instead of best effort. Failure only means unmarked packets.

use std::net::{SocketAddr, UdpSocket};
use std::os::windows::io::AsRawSocket;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::NetworkManagement::QoS::{
    QOSAddSocketToFlow, QOSCloseHandle, QOSCreateHandle, QOSRemoveSocketFromFlow, QOSTrafficTypeAudioVideo, QOS_NON_ADAPTIVE_FLOW, QOS_VERSION,
};
use windows::Win32::Networking::WinSock::{SOCKADDR, SOCKET};

pub struct QosFlow {
    handle: HANDLE,
    socket: SOCKET,
    flow: u32,
}

// The handle and socket are plain kernel handles, usable from any thread.
unsafe impl Send for QosFlow {}

impl QosFlow {
    /// Adds `sock`'s traffic to `dest` to an audio/video flow.
    pub fn new(sock: &UdpSocket, dest: SocketAddr) -> Option<Self> {
        unsafe {
            let version = QOS_VERSION { MajorVersion: 1, MinorVersion: 0 };
            let mut handle = HANDLE::default();
            if !QOSCreateHandle(&version, &mut handle).as_bool() {
                tracing::warn!("QoS: qWAVE unavailable ({})", windows::core::Error::from_win32());
                return None;
            }
            let socket = SOCKET(sock.as_raw_socket() as usize);
            let addr = socket2::SockAddr::from(dest);
            let mut flow = 0u32;
            if !QOSAddSocketToFlow(handle, socket, Some(addr.as_ptr() as *const SOCKADDR), QOSTrafficTypeAudioVideo, Some(QOS_NON_ADAPTIVE_FLOW), &mut flow).as_bool() {
                tracing::warn!("QoS: could not mark the video flow ({})", windows::core::Error::from_win32());
                let _ = QOSCloseHandle(handle);
                return None;
            }
            tracing::info!("QoS: video to {dest} marked as audio/video traffic");
            Some(Self { handle, socket, flow })
        }
    }
}

impl Drop for QosFlow {
    fn drop(&mut self) {
        unsafe {
            let _ = QOSRemoveSocketFromFlow(self.handle, Some(self.socket), self.flow, None);
            let _ = QOSCloseHandle(self.handle);
        }
    }
}
