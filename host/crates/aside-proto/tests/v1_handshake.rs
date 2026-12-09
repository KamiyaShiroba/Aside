//! Aside protocol v1 over loopback: host control server + client, no network or tablet needed.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use aside_proto::identity::{pem_to_der, Identity};
use aside_proto::v1::client::{connect, pair_code, pair_qr, probe, HelloInfo, PairError};
use aside_proto::v1::frame::{read_msg, write_msg};
use aside_proto::v1::identity::ClientIdentity;
use aside_proto::v1::msg::{ErrorCode, Msg, StartRequest, StreamChange, StreamInfo};
use aside_proto::v1::pairing::{PairingWindow, MAX_CODE_ATTEMPTS};
use aside_proto::v1::server::{serve, HostInfo, SessionLink, SessionRequest, StartFuture};
use aside_proto::v1::{fingerprint, tls};
use rsa::pkcs8::EncodePrivateKey;

struct TestHost {
    fp: String,
    paired_cert: Mutex<Option<Vec<u8>>>,
    window: Mutex<Option<PairingWindow>>,
    /// Messages the session received from the client; `None` once the link was dropped.
    session_log: Arc<Mutex<Vec<Option<Msg>>>>,
}

/// Fake session: records what the client sends; holds the outgoing channel like the daemon's
/// session manager does (dropping it would end the connection).
struct TestLink(Arc<Mutex<Vec<Option<Msg>>>>, #[allow(dead_code)] tokio::sync::mpsc::UnboundedSender<Msg>);

impl SessionLink for TestLink {
    fn send(&self, m: Msg) {
        self.0.lock().unwrap().push(Some(m));
    }
}

impl Drop for TestLink {
    fn drop(&mut self) {
        self.0.lock().unwrap().push(None);
    }
}

fn info(epoch: u16) -> StreamInfo {
    StreamInfo { width: 1600, height: 1000, fps: 60, bitrate_kbps: 20000, codec: "hevc".into(), udp_port: 47160, input_port: 0, key: "AAAAAAAAAAAAAAAAAAAAAA==".into(), epoch, bit_depth: 8, full_range: false, hdr: None, resume: String::new() }
}

impl HostInfo for TestHost {
    fn host_id(&self) -> String {
        "HOST-ID".into()
    }
    fn host_name(&self) -> String {
        "TEST-PC".into()
    }
    fn version(&self) -> String {
        "9.9.9".into()
    }
    fn client_status(&self, cert_der: &[u8]) -> (bool, bool) {
        let paired = self.paired_cert.lock().unwrap().as_deref() == Some(cert_der);
        (paired, paired)
    }
    fn fingerprint(&self) -> String {
        self.fp.clone()
    }
    fn pairing(&self) -> &Mutex<Option<PairingWindow>> {
        &self.window
    }
    fn add_paired(&self, cert_der: &[u8], _id: &str, _name: &str, _peer: SocketAddr) -> anyhow::Result<bool> {
        *self.paired_cert.lock().unwrap() = Some(cert_der.to_vec());
        Ok(true)
    }
    fn start_session(&self, req: SessionRequest, out: tokio::sync::mpsc::UnboundedSender<Msg>) -> StartFuture {
        let log = self.session_log.clone();
        Box::pin(async move {
            if req.request.width == 0 {
                return Err((ErrorCode::Denied, "no".to_string()));
            }
            out.send(Msg::Started(info(1))).unwrap();
            // A host-side stream change, as after a display mode change.
            out.send(Msg::StreamChanged(info(2))).unwrap();
            Ok(Box::new(TestLink(log, out)) as Box<dyn SessionLink>)
        })
    }
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("aside-v1-{tag}-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn start_host() -> (SocketAddr, String, Arc<TestHost>) {
    let id = Identity::load_or_create(&temp_dir("host")).unwrap();
    let key = id.key.to_pkcs8_der().unwrap().as_bytes().to_vec();
    let cert = pem_to_der(&id.cert_pem).unwrap();
    let fp = fingerprint(&cert);
    let cfg = tls::server_config(cert, key).unwrap();
    let listener = aside_proto::v1::server::bind([127, 0, 0, 1].into(), 0).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let info = Arc::new(TestHost { fp: fp.clone(), paired_cert: Default::default(), window: Default::default(), session_log: Default::default() });
    tokio::spawn(serve(listener, cfg, info.clone()));
    (addr, fp, info)
}

fn hello() -> HelloInfo {
    HelloInfo { app: "0.1.0".into(), device_id: "dev-1".into(), device_name: "Test Pad".into() }
}

#[tokio::test]
async fn handshake_pinning_and_version() {
    let (addr, fp, host) = start_host().await;
    let client_dir = temp_dir("client");
    let client = ClientIdentity::load_or_create(&client_dir).unwrap();
    // Reloading gives the same identity (it is generated once and kept).
    assert_eq!(ClientIdentity::load_or_create(&client_dir).unwrap().cert_der, client.cert_der);

    // 1. Normal handshake, not paired yet.
    let w = probe(addr, &fp, &client, &hello()).await.unwrap();
    assert_eq!((w.host_name.as_str(), w.host_id.as_str(), w.host_version.as_str(), w.paired), ("TEST-PC", "HOST-ID", "9.9.9", false));

    // 2. The host recognises the client by its certificate.
    *host.paired_cert.lock().unwrap() = Some(client.cert_der.clone());
    assert!(probe(addr, &fp, &client, &hello()).await.unwrap().paired);

    // 3. Wrong pinned fingerprint: TLS fails, no hello is ever sent.
    let wrong = "00".repeat(32);
    let err = probe(addr, &wrong, &client, &hello()).await.unwrap_err();
    assert!(format!("{err:#}").contains("fingerprint"), "{err:#}");

    // 4. Other protocol major: explicit error.
    let cfg = tls::client_config(client.cert_der.clone(), client.key_pkcs8_der.clone(), &fp).unwrap();
    let tcp = tokio::net::TcpStream::connect(addr).await.unwrap();
    let mut s = tokio_rustls::TlsConnector::from(cfg).connect(rustls::pki_types::ServerName::try_from("x").unwrap(), tcp).await.unwrap();
    write_msg(&mut s, &Msg::Hello { proto: 2, app: "9".into(), device_id: "d".into(), device_name: "n".into(), caps: vec![] }).await.unwrap();
    match read_msg(&mut s).await.unwrap() {
        Some(Msg::Error { code, .. }) => assert_eq!(code, ErrorCode::ProtoUnsupported),
        other => panic!("expected error, got {other:?}"),
    }

    // 5. The connection stays usable after welcome (pairing/session will follow on it).
    let (_stream, w) = connect(addr, &fp, &client, &hello()).await.unwrap();
    assert!(w.trusted);
}

#[tokio::test]
async fn pairing_qr_and_code() {
    let (addr, fp, host) = start_host().await;
    let client = ClientIdentity::load_or_create(&temp_dir("client")).unwrap();
    let cfp = fingerprint(&client.cert_der);

    // No window open: refused.
    let (mut s, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
    assert!(matches!(pair_code(&mut s, "123456", &cfp, &fp).await, Err(PairError::Closed)));

    // QR: works once, then the window is gone.
    let win = PairingWindow::new();
    let secret = win.secret;
    *host.window.lock().unwrap() = Some(win);
    let (mut s, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
    assert!(matches!(pair_qr(&mut s, &[0u8; 16], &cfp, &fp).await, Err(PairError::BadSecret)), "wrong secret");
    let (mut s, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
    assert!(pair_qr(&mut s, &secret, &cfp, &fp).await.unwrap());
    assert!(probe(addr, &fp, &client, &hello()).await.unwrap().paired);
    let (mut s, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
    assert!(matches!(pair_qr(&mut s, &secret, &cfp, &fp).await, Err(PairError::Closed)), "one-time");

    // Code: a wrong guess costs an attempt; the right one pairs.
    *host.paired_cert.lock().unwrap() = None;
    let win = PairingWindow::new();
    let code = win.code.clone();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    *host.window.lock().unwrap() = Some(win);
    let (mut s, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
    assert!(matches!(pair_code(&mut s, wrong, &cfp, &fp).await, Err(PairError::BadCode(n)) if n == MAX_CODE_ATTEMPTS - 1));
    let (mut s, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
    assert!(pair_code(&mut s, &code, &cfp, &fp).await.unwrap());
    assert!(probe(addr, &fp, &client, &hello()).await.unwrap().paired);

    // Code: void after too many wrong guesses, even the right code is then refused.
    let win = PairingWindow::new();
    let code = win.code.clone();
    let wrong = if code == "000000" { "000001" } else { "000000" };
    *host.window.lock().unwrap() = Some(win);
    for _ in 0..MAX_CODE_ATTEMPTS {
        let (mut s, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
        assert!(matches!(pair_code(&mut s, wrong, &cfp, &fp).await, Err(PairError::BadCode(_))));
    }
    let (mut s, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
    assert!(matches!(pair_code(&mut s, &code, &cfp, &fp).await, Err(PairError::Closed)));
}

#[tokio::test]
async fn session_start_relay_and_stop() {
    let (addr, fp, host) = start_host().await;
    let client = ClientIdentity::load_or_create(&temp_dir("client")).unwrap();
    let req = StartRequest { width: 1600, height: 1000, fps: 60, bitrate_kbps: 20000, codecs: vec!["hevc".into()], udp_port: 5000, view_only: false, ten_bit: false, orientation: None, probe_kbps: None, hdr: None };

    // Not paired: refused.
    let (mut tls, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
    write_msg(&mut tls, &Msg::Start(req.clone())).await.unwrap();
    assert!(matches!(read_msg(&mut tls).await.unwrap(), Some(Msg::Error { code: ErrorCode::NotPaired, .. })));

    *host.paired_cert.lock().unwrap() = Some(client.cert_der.clone());
    // Refused by the host (stands in for "denied on the PC").
    let (mut tls, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
    write_msg(&mut tls, &Msg::Start(StartRequest { width: 0, ..req.clone() })).await.unwrap();
    assert!(matches!(read_msg(&mut tls).await.unwrap(), Some(Msg::Error { code: ErrorCode::Denied, .. })));

    // Running session: host messages reach the client, client messages reach the session.
    let (mut tls, _) = connect(addr, &fp, &client, &hello()).await.unwrap();
    write_msg(&mut tls, &Msg::Start(req)).await.unwrap();
    assert_eq!(read_msg(&mut tls).await.unwrap(), Some(Msg::Started(info(1))));
    assert_eq!(read_msg(&mut tls).await.unwrap(), Some(Msg::StreamChanged(info(2))));
    let change = Msg::Stream(StreamChange { fps: Some(120), ..Default::default() });
    write_msg(&mut tls, &change).await.unwrap();
    write_msg(&mut tls, &Msg::Stop).await.unwrap();
    // The host closes the connection after `stop`.
    assert_eq!(read_msg(&mut tls).await.ok().flatten(), None);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let log = host.session_log.lock().unwrap().clone();
    assert_eq!(log, vec![Some(change), Some(Msg::Stop), None], "change, stop, then the link is dropped");
}
