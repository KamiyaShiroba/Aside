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
        Some(Msg::Welcome { host, host_id, host_name, paired, trusted, .. }) => Ok((tls, Welcome { host_version: host, host_id, host_name, paired, trusted })),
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
