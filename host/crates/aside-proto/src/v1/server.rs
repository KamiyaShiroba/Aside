//! Host side of the control connection: TLS accept, `hello` -> `welcome`.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio::net::TcpListener;

use super::frame::{read_msg, write_msg};
use super::msg::{ErrorCode, Msg};
use super::PROTO;

/// What the server needs to know about the host and its paired devices.
pub trait HostInfo: Send + Sync + 'static {
    fn host_id(&self) -> String;
    fn host_name(&self) -> String;
    fn version(&self) -> String;
    /// (paired, trusted) for a client certificate (DER).
    fn client_status(&self, cert_der: &[u8]) -> (bool, bool);
}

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
    tracing::info!("hello from {device_name} ({peer}, app {app}, id {}…): paired {paired}", &device_id.chars().take(8).collect::<String>());
    let welcome = Msg::Welcome { proto: PROTO, host: info.version(), host_id: info.host_id(), host_name: info.host_name(), paired, trusted, caps: vec![] };
    write_msg(&mut tls, &welcome).await?;
    // Pairing (M3.2) and sessions (M3.3) continue on this connection; for now wait for close.
    while let Some(m) = read_msg(&mut tls).await? {
        tracing::debug!("{device_name}: unhandled {m:?}");
    }
    Ok(())
}
