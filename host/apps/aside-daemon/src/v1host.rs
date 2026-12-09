//! Host side of the Aside protocol (docs/protocol-v1.md): facts for the control server and the
//! "add device" pairing window (QR code + 6-digit code) shown by the settings app.

use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicU16, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use aside_proto::clients::{ClientStore, PairedClient};
use aside_proto::nvhttp::Approval;
use aside_proto::v1::msg::{ErrorCode, Msg};
use aside_proto::v1::pairing::{PairingWindow, QrPayload};
use aside_proto::v1::server::{SessionLink, SessionRequest, StartFuture};
use tokio::sync::mpsc::UnboundedSender;

use crate::sessions::ManagerCmd;

use crate::strings as s;
use crate::tray::{Tray, TrayCmd};

pub struct V1Host {
    pub id: String,
    pub name: String,
    pub fingerprint: String,
    pub port: AtomicU16,
    clients: Arc<ClientStore>,
    tray: Tray,
    window: Mutex<Option<PairingWindow>>,
    /// Name and time (unix s) of the last device paired over the Aside protocol.
    last_paired: Mutex<Option<(String, u64)>>,
    sessions: UnboundedSender<ManagerCmd>,
    next_session: AtomicU64,
}

/// A running session's end of the control connection.
struct Link {
    id: u64,
    sessions: UnboundedSender<ManagerCmd>,
}

impl SessionLink for Link {
    fn send(&self, msg: Msg) {
        let _ = self.sessions.send(ManagerCmd::AsideMsg { id: self.id, msg });
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.sessions.send(ManagerCmd::AsideClosed { id: self.id });
    }
}

/// What the settings app shows while pairing is open.
pub struct PairingView {
    pub qr: String,
    pub code: String,
    /// Unix seconds.
    pub expires_at: u64,
    pub code_usable: bool,
}

fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// IPv4 addresses a tablet can reach (LAN, USB tethering); no loopback or link-local.
fn lan_addrs() -> Vec<IpAddr> {
    let mut v: Vec<IpAddr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter(|i| !i.is_loopback())
        .map(|i| i.ip())
        .filter(|ip| matches!(ip, IpAddr::V4(v4) if !v4.is_link_local()))
        .collect();
    v.sort();
    v.dedup();
    v
}

impl V1Host {
    pub fn new(id: String, name: String, fingerprint: String, clients: Arc<ClientStore>, tray: Tray, sessions: UnboundedSender<ManagerCmd>) -> Self {
        Self {
            id,
            name,
            fingerprint,
            port: AtomicU16::new(0),
            clients,
            tray,
            window: Mutex::new(None),
            last_paired: Mutex::new(None),
            sessions,
            next_session: AtomicU64::new(1),
        }
    }

    /// Opens (or renews) the pairing window.
    pub fn start_pairing(&self) {
        *self.window.lock().unwrap() = Some(PairingWindow::new());
        tracing::info!("pairing window open");
    }

    pub fn stop_pairing(&self) {
        if self.window.lock().unwrap().take().is_some() {
            tracing::info!("pairing window closed");
        }
    }

    pub fn pairing_view(&self) -> Option<PairingView> {
        let mut w = self.window.lock().unwrap();
        if w.as_ref().is_some_and(|x| x.expired()) {
            *w = None;
        }
        let win = w.as_ref()?;
        let qr = QrPayload {
            host_id: self.id.clone(),
            name: self.name.clone(),
            addrs: lan_addrs(),
            port: self.port.load(Ordering::Relaxed),
            fingerprint: self.fingerprint.clone(),
            secret: win.secret.to_vec(),
        };
        let left = win.expires.saturating_duration_since(Instant::now()).as_secs();
        Some(PairingView { qr: qr.to_uri(), code: win.code.clone(), expires_at: unix_now() + left, code_usable: win.code_usable() })
    }

    pub fn last_paired(&self) -> Option<(String, u64)> {
        self.last_paired.lock().unwrap().clone()
    }
}

impl aside_proto::v1::server::HostInfo for V1Host {
    fn host_id(&self) -> String {
        self.id.clone()
    }
    fn host_name(&self) -> String {
        self.name.clone()
    }
    fn version(&self) -> String {
        env!("CARGO_PKG_VERSION").to_string()
    }
    fn input_blocked(&self, cert_der: &[u8]) -> bool {
        self.clients.is_paired_cert(cert_der).is_some_and(|c| c.block_input)
    }
    fn host_wifi(&self, peer: std::net::SocketAddr) -> bool {
        crate::usblink::wifi_for_peer(peer.ip())
    }
    fn usb_link(&self, peer: std::net::SocketAddr) -> Option<aside_proto::v1::msg::UsbInfo> {
        crate::usblink::for_peer(peer.ip()).map(|l| aside_proto::v1::msg::UsbInfo { mbps: l.mbps, capable_mbps: l.capable_mbps })
    }

    fn client_status(&self, cert_der: &[u8]) -> (bool, bool) {
        match self.clients.is_paired_cert(cert_der) {
            Some(c) => (true, c.trusted),
            None => (false, false),
        }
    }
    fn fingerprint(&self) -> String {
        self.fingerprint.clone()
    }
    fn pairing(&self) -> &Mutex<Option<PairingWindow>> {
        &self.window
    }
    fn start_session(&self, req: SessionRequest, out: UnboundedSender<Msg>) -> StartFuture {
        let (tray, clients, sessions) = (self.tray.clone(), self.clients.clone(), self.sessions.clone());
        let id = self.next_session.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            // Untrusted devices need an OK on the PC every time (design §11.2).
            if !req.trusted {
                tracing::info!("untrusted device {} ({}) wants to connect", req.device_name, req.peer.ip());
                match tray.ask_connect(req.device_name.clone(), req.peer.ip().to_string()).await {
                    Approval::Deny => return Err((ErrorCode::Denied, "refused on the PC".to_string())),
                    Approval::AllowOnce => {}
                    Approval::AllowAndTrust => {
                        let hex = hex::encode(&req.cert);
                        let _ = clients.set_trusted(&hex, true);
                    }
                }
            }
            let _ = clients.set_hdr(&hex::encode(&req.cert), req.request.hdr.is_some());
            let device = clients.is_paired_cert(&req.cert).map(|c| c.name).unwrap_or(req.device_name);
            let client = SocketAddr::new(req.peer.ip(), req.request.udp_port);
            sessions
                .send(ManagerCmd::StartAside { id, device, cert: req.cert, client, request: req.request, out })
                .map_err(|_| (ErrorCode::Busy, "host is shutting down".to_string()))?;
            Ok(Box::new(Link { id, sessions }) as Box<dyn SessionLink>)
        })
    }

    fn resume_session(&self, req: aside_proto::v1::server::ResumeRequest, out: tokio::sync::mpsc::UnboundedSender<aside_proto::v1::Msg>) -> aside_proto::v1::server::ResumeFuture {
        let sessions = self.sessions.clone();
        let id = self.next_session.fetch_add(1, Ordering::Relaxed);
        Box::pin(async move {
            let (reply, rx) = tokio::sync::oneshot::channel();
            sessions
                .send(ManagerCmd::ResumeAside { id, cert: req.cert, token: req.token, client_ip: req.peer.ip(), out, reply })
                .map_err(|_| (ErrorCode::Busy, "host is shutting down".to_string()))?;
            match rx.await {
                Ok(Ok(info)) => Ok((Box::new(Link { id, sessions }) as Box<dyn SessionLink>, info)),
                _ => Err((ErrorCode::SessionGone, "no session to resume".to_string())),
            }
        })
    }

    fn unpair(&self, cert_der: &[u8], device_name: &str) -> Result<bool> {
        let removed = self.clients.unpair(&hex::encode(cert_der))?;
        if removed {
            self.tray.send(crate::tray::TrayCmd::Notify { title: crate::strings::s("notify-unpaired").into(), body: device_name.to_string() });
        }
        Ok(removed)
    }
    fn add_paired(&self, cert_der: &[u8], device_id: &str, device_name: &str, peer: SocketAddr) -> Result<bool> {
        let cert_pem = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            base64_lines(cert_der)
        );
        // Seeing the QR code / code means the user is at this PC: trusted (design §11.3).
        self.clients.add(PairedClient {
            name: device_name.to_string(),
            unique_id: device_id.to_string(),
            cert_pem,
            cert_der_hex: hex::encode(cert_der),
            paired_at: unix_now().to_string(),
            trusted: true,
            block_input: false, hdr: false,
        })?;
        tracing::info!("paired {device_name} ({peer}) over the Aside protocol");
        *self.last_paired.lock().unwrap() = Some((device_name.to_string(), unix_now()));
        self.tray.send(TrayCmd::Notify { title: s::s("notify-paired"), body: device_name.to_string() });
        Ok(true)
    }
}

fn base64_lines(der: &[u8]) -> String {
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.encode(der);
    b.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect::<Vec<_>>().join("\n")
}
