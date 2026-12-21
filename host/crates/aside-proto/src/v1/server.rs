//! Host side of the control connection: TLS accept, `hello` -> `welcome`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use std::future::Future;
use std::pin::Pin;

use anyhow::{Context, Result};
use tokio::sync::mpsc::{self, UnboundedSender};
use tokio::net::TcpListener;

use super::frame::{read_msg, write_msg};
use super::msg::{ErrorCode, Msg, StartRequest, StreamInfo};
use super::pairing::{confirm, macs_equal, Pake, PairingWindow};
use super::{fingerprint, PROTO};

/// What the server needs to know about the host and its paired devices.
pub trait HostInfo: Send + Sync + 'static {
    fn host_id(&self) -> String;
    fn host_name(&self) -> String;
    fn version(&self) -> String;
    /// (paired, trusted) for a client certificate (DER).
    fn client_status(&self, cert_der: &[u8]) -> (bool, bool);
    /// The user blocked input from this client on the PC.
    fn input_blocked(&self, _cert_der: &[u8]) -> bool {
        false
    }
    /// SHA-256 fingerprint (hex) of the host certificate.
    fn fingerprint(&self) -> String;
    /// The peer reaches us over USB tethering (design §7.2); None for LAN / unknown.
    /// The PC reaches `peer` through a Wi-Fi adapter.
    fn host_wifi(&self, _peer: SocketAddr) -> bool {
        false
    }
    fn usb_link(&self, _peer: SocketAddr) -> Option<super::msg::UsbInfo> {
        None
    }
    /// The open "add device" window, if any (docs/protocol-v1.md §4).
    fn pairing(&self) -> &std::sync::Mutex<Option<PairingWindow>>;
    /// Stores a newly paired client; returns whether it is trusted.
    fn add_paired(&self, cert_der: &[u8], device_id: &str, device_name: &str, peer: SocketAddr) -> Result<bool>;
    /// A paired client asked to stream (§5.1). Messages for the client go to `out` (`started`,
    /// `streamChanged`, `options`, `ended`). The returned link takes the client's messages;
    /// dropping it means the control connection closed.
    fn unpair(&self, _cert_der: &[u8], _device_name: &str) -> Result<bool> {
        Ok(false)
    }
    fn start_session(&self, _req: SessionRequest, _out: UnboundedSender<Msg>) -> StartFuture {
        Box::pin(async { Err((ErrorCode::Busy, "streaming is not supported by this host".to_string())) })
    }
    /// A paired client takes over its running session from a new connection (`resume`).
    fn resume_session(&self, _req: ResumeRequest, _out: UnboundedSender<Msg>) -> ResumeFuture {
        Box::pin(async { Err((ErrorCode::SessionGone, "no session to resume".to_string())) })
    }
}

/// A `resume` from a paired client.
pub struct ResumeRequest {
    pub cert: Vec<u8>,
    pub device_name: String,
    pub peer: SocketAddr,
    pub token: String,
}

pub type ResumeFuture = std::pin::Pin<Box<dyn std::future::Future<Output = std::result::Result<(Box<dyn SessionLink>, StreamInfo), (ErrorCode, String)>> + Send>>;

/// A `start` from a paired client.
pub struct SessionRequest {
    pub cert: Vec<u8>,
    pub device_name: String,
    pub peer: SocketAddr,
    pub trusted: bool,
    pub request: StartRequest,
}

/// Client -> session messages; dropping it ends the session.
pub trait SessionLink: Send {
    fn send(&self, m: Msg);
}

pub type StartFuture = Pin<Box<dyn Future<Output = std::result::Result<Box<dyn SessionLink>, (ErrorCode, String)>> + Send>>;

/// Binds the control port: `preferred`, or any free port if that one is taken.
pub async fn bind(ip: std::net::IpAddr, preferred: u16) -> Result<TcpListener> {
    match TcpListener::bind(SocketAddr::new(ip, preferred)).await {
        Ok(l) => Ok(l),
        Err(e) => {
            tracing::warn!("control port {preferred} unavailable ({e}); using a free port");
            Ok(TcpListener::bind(SocketAddr::new(ip, 0)).await?)
        }
    }
}

pub async fn serve(listener: TcpListener, tls: Arc<rustls::ServerConfig>, info: Arc<dyn HostInfo>) -> Result<()> {
    let acceptor = tokio_rustls::TlsAcceptor::from(tls);
    tracing::info!("Aside control listening on {}", listener.local_addr()?);
    loop {
        let (stream, peer) = listener.accept().await?;
        let (acceptor, info) = (acceptor.clone(), info.clone());
        tokio::spawn(async move {
            if let Err(e) = handle(acceptor, stream, peer, info).await {
                tracing::debug!("control connection from {peer}: {e:#}");
            }
        });
    }
}

async fn handle(acceptor: tokio_rustls::TlsAcceptor, stream: tokio::net::TcpStream, peer: SocketAddr, info: Arc<dyn HostInfo>) -> Result<()> {
    let _ = stream.set_nodelay(true);
    let mut tls = tokio::time::timeout(Duration::from_secs(10), acceptor.accept(stream)).await.context("TLS timeout")??;
    let cert = tls.get_ref().1.peer_certificates().and_then(|c| c.first()).map(|c| c.to_vec());
    let Some(cert) = cert else {
        write_msg(&mut tls, &Msg::Error { code: ErrorCode::BadRequest, message: "client certificate required".into() }).await?;
        return Ok(());
    };
    let first = tokio::time::timeout(Duration::from_secs(10), read_msg(&mut tls)).await.context("hello timeout")??;
    let Some(Msg::Hello { proto, app, device_id, device_name, .. }) = first else {
        write_msg(&mut tls, &Msg::Error { code: ErrorCode::BadRequest, message: "expected hello".into() }).await?;
        return Ok(());
    };
    if proto != PROTO {
        tracing::info!("{device_name} ({peer}) speaks protocol {proto}, we speak {PROTO}");
        let message = format!("protocol {proto} not supported (host speaks {PROTO})");
        write_msg(&mut tls, &Msg::Error { code: ErrorCode::ProtoUnsupported, message }).await?;
        return Ok(());
    }
    let (paired, trusted) = info.client_status(&cert);
    tracing::debug!("hello from {device_name} ({peer}, app {app}, id {}…): paired {paired}", &device_id.chars().take(8).collect::<String>());
    let welcome = Msg::Welcome { proto: PROTO, host: info.version(), host_id: info.host_id(), host_name: info.host_name(), paired, trusted, input_blocked: info.input_blocked(&cert), usb: info.usb_link(peer), host_wifi: info.host_wifi(peer), caps: vec![] };
    write_msg(&mut tls, &welcome).await?;
    let client_fp = fingerprint(&cert);
    let host_fp = info.fingerprint();
    // Code pairing in progress: (shared key, message A, message B).
    let mut pake: Option<(Vec<u8>, String, String)> = None;
    while let Some(m) = read_msg(&mut tls).await? {
        let reply = match m {
            Msg::PairQr { proof } => {
                let ok = {
                    let mut w = info.pairing().lock().unwrap();
                    match w.as_ref() {
                        Some(win) if !win.expired() && win.check_qr(&proof, &client_fp, &host_fp) => {
                            *w = None; // one-time
                            Some(true)
                        }
                        Some(win) if !win.expired() => Some(false),
                        _ => None,
                    }
                };
                match ok {
                    Some(true) => paired_reply(&*info, &cert, &device_id, &device_name, peer, None),
                    Some(false) => Msg::Error { code: ErrorCode::BadSecret, message: "QR code does not match".into() },
                    None => closed(),
                }
            }
            Msg::PakeStart { msg } => {
                let code = info.pairing().lock().unwrap().as_ref().filter(|w| w.code_usable()).map(|w| w.code.clone());
                match code {
                    Some(code) => {
                        let mut p = Pake::host(&code);
                        let b = p.outbound_b64();
                        match p.finish(&msg) {
                            Some(key) => {
                                pake = Some((key, msg, b.clone()));
                                Msg::PakeReply { msg: b }
                            }
                            None => Msg::Error { code: ErrorCode::BadRequest, message: "bad SPAKE2 message".into() },
                        }
                    }
                    None => closed(),
                }
            }
            Msg::PakeConfirm { mac } => match pake.take() {
                Some((key, a, b)) => {
                    let c = confirm(&key, &client_fp, &host_fp, &a, &b);
                    if macs_equal(&c.client, &mac) {
                        let still_open = info.pairing().lock().unwrap().take().is_some_and(|w| !w.expired());
                        if still_open {
                            paired_reply(&*info, &cert, &device_id, &device_name, peer, Some(c.host))
                        } else {
                            closed()
                        }
                    } else {
                        let left = info.pairing().lock().unwrap().as_mut().map(|w| w.code_failed()).unwrap_or(0);
                        tracing::warn!("{device_name} ({peer}) entered a wrong pairing code, {left} attempt(s) left");
                        Msg::Error { code: ErrorCode::BadCode, message: left.to_string() }
                    }
                }
                None => Msg::Error { code: ErrorCode::BadRequest, message: "pakeConfirm without pakeStart".into() },
            },
            Msg::Unpair => {
                match info.unpair(&cert, &device_name) {
                    Ok(removed) => tracing::info!("{device_name} ({peer}) removed this PC: unpaired here too ({removed})"),
                    Err(e) => tracing::warn!("{device_name}: could not unpair: {e:#}"),
                }
                write_msg(&mut tls, &Msg::Unpaired).await?;
                break;
            }
            Msg::Resume { token } => {
                let (paired, _) = info.client_status(&cert);
                if !paired {
                    write_msg(&mut tls, &Msg::Error { code: ErrorCode::NotPaired, message: "pair this device first".into() }).await?;
                    break;
                }
                let (out_tx, out_rx) = mpsc::unbounded_channel();
                let req = ResumeRequest { cert: cert.clone(), device_name: device_name.clone(), peer, token };
                match info.resume_session(req, out_tx).await {
                    Ok((link, stream)) => {
                        tracing::info!("{device_name} ({peer}) resumed its session");
                        write_msg(&mut tls, &Msg::Resumed(stream)).await?;
                        return relay(tls, link, out_rx, &device_name).await;
                    }
                    Err((code, message)) => {
                        tracing::info!("{device_name} ({peer}): resume refused ({code:?}: {message})");
                        write_msg(&mut tls, &Msg::Error { code, message }).await?;
                        break;
                    }
                }
            }
            Msg::Start(request) => {
                let (paired, trusted) = info.client_status(&cert);
                if !paired {
                    write_msg(&mut tls, &Msg::Error { code: ErrorCode::NotPaired, message: "pair this device first".into() }).await?;
                    break;
                }
                tracing::info!("{device_name} ({peer}) wants to stream: cap {}x{}@{}", request.width, request.height, request.fps);
                if !trusted {
                    write_msg(&mut tls, &Msg::AwaitingApproval).await?;
                }
                let (out_tx, out_rx) = mpsc::unbounded_channel();
                let req = SessionRequest { cert: cert.clone(), device_name: device_name.clone(), peer, trusted, request };
                match info.start_session(req, out_tx).await {
                    Ok(link) => return relay(tls, link, out_rx, &device_name).await,
                    Err((code, message)) => {
                        tracing::info!("{device_name}: session refused ({code:?}: {message})");
                        write_msg(&mut tls, &Msg::Error { code, message }).await?;
                        break;
                    }
                }
            }
            other => {
                tracing::debug!("{device_name}: unhandled {other:?}");
                continue;
            }
        };
        let done = matches!(reply, Msg::Error { .. });
        write_msg(&mut tls, &reply).await?;
        if done {
            break;
        }
    }
    Ok(())
}

/// While a session runs: client messages -> session, session messages -> client. Ends when
/// either side is done; dropping `link` stops the session.
async fn relay<S>(tls: S, link: Box<dyn SessionLink>, mut out: mpsc::UnboundedReceiver<Msg>, device: &str) -> Result<()>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(tls);
    // Reads run in their own task: read_msg isn't cancel-safe, so it can't sit in select!.
    let (in_tx, mut incoming) = mpsc::unbounded_channel::<Option<Msg>>();
    let reader = tokio::spawn(async move {
        loop {
            match read_msg(&mut rd).await {
                Ok(Some(m)) => {
                    if in_tx.send(Some(m)).is_err() {
                        break;
                    }
                }
                _ => {
                    let _ = in_tx.send(None);
                    break;
                }
            }
        }
    });
    let result = loop {
        tokio::select! {
            m = incoming.recv() => match m.flatten() {
                Some(Msg::Stop) => {
                    link.send(Msg::Stop);
                    break Ok(());
                }
                Some(m) => link.send(m),
                None => break Ok(()),
            },
            m = out.recv() => match m {
                Some(m) => {
                    let last = matches!(m, Msg::Ended { .. } | Msg::Error { .. });
                    if let Err(e) = write_msg(&mut wr, &m).await {
                        break Err(e);
                    }
                    if last {
                        break Ok(());
                    }
                }
                None => break Ok(()),
            },
        }
    };
    tracing::info!("{device}: control connection done");
    reader.abort();
    drop(link);
    result
}

fn closed() -> Msg {
    Msg::Error { code: ErrorCode::PairingClosed, message: "pairing is not open on this PC".into() }
}

fn paired_reply(info: &dyn HostInfo, cert: &[u8], device_id: &str, device_name: &str, peer: SocketAddr, mac: Option<String>) -> Msg {
    match info.add_paired(cert, device_id, device_name, peer) {
        Ok(trusted) => {
            tracing::info!("paired with {device_name} ({peer}) by {}", if mac.is_some() { "code" } else { "QR" });
            Msg::Paired { trusted, mac }
        }
        Err(e) => Msg::Error { code: ErrorCode::Busy, message: format!("could not save the pairing: {e:#}") },
    }
}
