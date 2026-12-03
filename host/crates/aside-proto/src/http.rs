//! Minimal HTTP (47989) + HTTPS-with-client-cert (47984) servers for the nvhttp API.

use std::collections::HashMap;
use std::convert::Infallible;
use std::future::Future;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::Result;
use bytes::Bytes;
use http_body_util::Full;
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use rustls::client::danger::HandshakeSignatureValid;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer, UnixTime};
use rustls::server::danger::{ClientCertVerified, ClientCertVerifier};
use rustls::{DigitallySignedStruct, DistinguishedName, SignatureScheme};
use tokio::net::TcpListener;

pub struct Req {
    pub path: String,
    pub query: HashMap<String, String>,
    pub https: bool,
    /// DER of the TLS client certificate (HTTPS only, if the client sent one).
    pub peer_cert: Option<Vec<u8>>,
    pub peer: SocketAddr,
    pub local: SocketAddr,
}

pub struct Resp {
    pub status: u16,
    pub content_type: &'static str,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn xml(body: String) -> Self {
        Self { status: 200, content_type: "application/xml", body: body.into_bytes() }
    }
    pub fn not_found() -> Self {
        Self { status: 404, content_type: "text/plain", body: b"not found".to_vec() }
    }
}

pub type Handler = Arc<dyn Fn(Req) -> Pin<Box<dyn Future<Output = Resp> + Send>> + Send + Sync>;

fn parse_query(q: Option<&str>) -> HashMap<String, String> {
    url::form_urlencoded::parse(q.unwrap_or("").as_bytes()).into_owned().collect()
}

async fn handle(
    h: Handler,
    req: Request<hyper::body::Incoming>,
    https: bool,
    peer_cert: Option<Vec<u8>>,
    peer: SocketAddr,
    local: SocketAddr,
) -> Result<Response<Full<Bytes>>, Infallible> {
    let r = Req {
        path: req.uri().path().to_string(),
        query: parse_query(req.uri().query()),
        https,
        peer_cert,
        peer,
        local,
    };
    tracing::debug!(https, path = %r.path, peer = %peer, "request");
    let resp = h(r).await;
    Ok(Response::builder()
        .status(resp.status)
        .header("Content-Type", resp.content_type)
        .body(Full::new(Bytes::from(resp.body)))
        .unwrap())
}

pub async fn serve_http(addr: SocketAddr, h: Handler) -> Result<()> {
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("HTTP  listening on {addr}");
    loop {
        let (stream, peer) = listener.accept().await?;
        let local = stream.local_addr()?;
        let h = h.clone();
        tokio::spawn(async move {
            let svc = service_fn(move |req| handle(h.clone(), req, false, None, peer, local));
            if let Err(e) = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(stream), svc).await {
                tracing::debug!("http conn error: {e}");
            }
        });
    }
}

/// Accepts any client certificate at the TLS layer; authorisation is done per request
/// by matching the certificate against the paired-client list.
#[derive(Debug)]
pub(crate) struct AcceptAnyClientCert(pub(crate) Arc<CryptoProvider>);

impl ClientCertVerifier for AcceptAnyClientCert {
    fn offer_client_auth(&self) -> bool {
        true
    }
    fn client_auth_mandatory(&self) -> bool {
        false
    }
    fn root_hint_subjects(&self) -> &[DistinguishedName] {
        &[]
    }
    fn verify_client_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _now: UnixTime,
    ) -> Result<ClientCertVerified, rustls::Error> {
        Ok(ClientCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

pub async fn serve_https(addr: SocketAddr, cert_der: Vec<u8>, key_pkcs8_der: Vec<u8>, h: Handler) -> Result<()> {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let config = rustls::ServerConfig::builder_with_provider(provider.clone())
        .with_safe_default_protocol_versions()?
        .with_client_cert_verifier(Arc::new(AcceptAnyClientCert(provider)))
        .with_single_cert(
            vec![CertificateDer::from(cert_der)],
            PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(key_pkcs8_der)),
        )?;
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind(addr).await?;
    tracing::info!("HTTPS listening on {addr}");
    loop {
        let (stream, peer) = listener.accept().await?;
        let local = stream.local_addr()?;
        let acceptor = acceptor.clone();
        let h = h.clone();
        tokio::spawn(async move {
            let tls = match acceptor.accept(stream).await {
                Ok(t) => t,
                Err(e) => {
                    tracing::debug!("tls handshake failed from {peer}: {e}");
                    return;
                }
            };
            let peer_cert = tls.get_ref().1.peer_certificates().and_then(|c| c.first()).map(|c| c.to_vec());
            let svc = service_fn(move |req| handle(h.clone(), req, true, peer_cert.clone(), peer, local));
            if let Err(e) = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(tls), svc).await {
                tracing::debug!("https conn error: {e}");
            }
        });
    }
}
