//! Client side of the control connection.

use std::net::SocketAddr;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use tokio::net::TcpStream;

use super::frame::{read_msg, write_msg};
use super::identity::ClientIdentity;
use super::msg::Msg;

pub struct HelloInfo {
    pub app: String,
    pub device_id: String,
    pub device_name: String,
}

/// What the host told us in `welcome`.
#[derive(Clone, Debug, PartialEq)]
pub struct Welcome {
    pub host_version: String,
    pub host_id: String,
    pub host_name: String,
    pub paired: bool,
    pub trusted: bool,
    pub input_blocked: bool,
    /// The PC sees this connection arrive over USB tethering.
    pub usb: Option<super::msg::UsbInfo>,
    /// The PC is on Wi-Fi for this connection.
    pub host_wifi: bool,
}

pub type ControlStream = tokio_rustls::client::TlsStream<TcpStream>;

/// Connects, verifies the host certificate against `fingerprint`, and does the hello exchange.
/// Returns the open connection for further messages.
pub async fn connect(addr: SocketAddr, fingerprint: &str, id: &ClientIdentity, hello: &HelloInfo) -> Result<(ControlStream, Welcome)> {
    let cfg = super::tls::client_config(id.cert_der.clone(), id.key_pkcs8_der.clone(), fingerprint)?;
    let tcp = tokio::time::timeout(Duration::from_secs(2), TcpStream::connect(addr)).await.context("connect timeout")??;
    let _ = tcp.set_nodelay(true);
    // The name is not checked (pinned fingerprint instead), but rustls needs one.
    let name = rustls::pki_types::ServerName::try_from("aside-host").unwrap();
    let mut tls = tokio::time::timeout(Duration::from_secs(5), tokio_rustls::TlsConnector::from(cfg).connect(name, tcp)).await.context("TLS timeout")??;
    let m = Msg::Hello { proto: super::PROTO, app: hello.app.clone(), device_id: hello.device_id.clone(), device_name: hello.device_name.clone(), caps: vec![] };
    write_msg(&mut tls, &m).await?;
    match tokio::time::timeout(Duration::from_secs(5), read_msg(&mut tls)).await.context("welcome timeout")?? {
        Some(Msg::Welcome { host, host_id, host_name, paired, trusted, input_blocked, usb, host_wifi, .. }) => Ok((tls, Welcome { host_version: host, host_id, host_name, paired, trusted, input_blocked, usb, host_wifi })),
        Some(Msg::Error { code, message }) => bail!("host refused ({code:?}): {message}"),
        Some(other) => bail!("unexpected reply: {other:?}"),
        None => bail!("host closed the connection"),
    }
}

/// `connect` and close: just learn who the host is and whether we're paired.
pub async fn probe(addr: SocketAddr, fingerprint: &str, id: &ClientIdentity, hello: &HelloInfo) -> Result<Welcome> {
    let (mut tls, w) = connect(addr, fingerprint, id, hello).await?;
    let _ = tokio::io::AsyncWriteExt::shutdown(&mut tls).await;
    Ok(w)
}

/// Why pairing failed, for the UI.
#[derive(Debug)]
pub enum PairError {
    /// Wrong 6-digit code; attempts left before it is void.
    BadCode(u8),
    /// QR code from another pairing window (or tampered).
    BadSecret,
    /// No "add device" window open on the PC (or it expired / the code is used up).
    Closed,
    /// The host's key confirmation was wrong: not the PC that shows the code.
    HostNotVerified,
    Other(anyhow::Error),
}

impl std::fmt::Display for PairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            PairError::BadCode(n) => write!(f, "wrong code ({n} attempts left)"),
            PairError::BadSecret => write!(f, "QR code does not match"),
            PairError::Closed => write!(f, "pairing is not open on the PC"),
            PairError::HostNotVerified => write!(f, "host failed key confirmation"),
            PairError::Other(e) => write!(f, "{e:#}"),
        }
    }
}

impl From<anyhow::Error> for PairError {
    fn from(e: anyhow::Error) -> Self {
        PairError::Other(e)
    }
}

fn pair_error(code: super::msg::ErrorCode, message: String) -> PairError {
    use super::msg::ErrorCode as C;
    match code {
        C::BadCode => PairError::BadCode(message.parse().unwrap_or(0)),
        C::BadSecret => PairError::BadSecret,
        C::PairingClosed => PairError::Closed,
        _ => PairError::Other(anyhow::anyhow!("{code:?}: {message}")),
    }
}

async fn reply(s: &mut ControlStream) -> Result<Msg, PairError> {
    match tokio::time::timeout(Duration::from_secs(10), read_msg(s)).await.context("pairing timeout")?? {
        Some(Msg::Error { code, message }) => Err(pair_error(code, message)),
        Some(m) => Ok(m),
        None => Err(PairError::Other(anyhow::anyhow!("host closed the connection"))),
    }
}

/// Pairs with the QR secret. Returns whether the host trusts us.
pub async fn pair_qr(s: &mut ControlStream, secret: &[u8], client_fp: &str, host_fp: &str) -> Result<bool, PairError> {
    write_msg(s, &Msg::PairQr { proof: super::pairing::qr_proof(secret, client_fp, host_fp) }).await?;
    match reply(s).await? {
        Msg::Paired { trusted, .. } => Ok(trusted),
        other => Err(PairError::Other(anyhow::anyhow!("unexpected reply: {other:?}"))),
    }
}

/// Pairs with the 6-digit code (SPAKE2 + key confirmation). Returns whether the host trusts us.
pub async fn pair_code(s: &mut ControlStream, code: &str, client_fp: &str, host_fp: &str) -> Result<bool, PairError> {
    let mut pake = super::pairing::Pake::client(code);
    let a = pake.outbound_b64();
    write_msg(s, &Msg::PakeStart { msg: a.clone() }).await?;
    let b = match reply(s).await? {
        Msg::PakeReply { msg } => msg,
        other => return Err(PairError::Other(anyhow::anyhow!("unexpected reply: {other:?}"))),
    };
    let key = pake.finish(&b).ok_or_else(|| PairError::Other(anyhow::anyhow!("bad SPAKE2 reply")))?;
    let c = super::pairing::confirm(&key, client_fp, host_fp, &a, &b);
    write_msg(s, &Msg::PakeConfirm { mac: c.client.clone() }).await?;
    match reply(s).await? {
        Msg::Paired { trusted, mac: Some(mac) } if super::pairing::macs_equal(&mac, &c.host) => Ok(trusted),
        Msg::Paired { .. } => Err(PairError::HostNotVerified),
        other => Err(PairError::Other(anyhow::anyhow!("unexpected reply: {other:?}"))),
    }
}
