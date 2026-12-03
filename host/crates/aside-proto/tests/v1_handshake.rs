//! Aside protocol v1 over loopback: host control server + client, no network or tablet needed.

use std::sync::Arc;

use aside_proto::identity::{pem_to_der, Identity};
use aside_proto::v1::client::{connect, probe, HelloInfo};
use aside_proto::v1::frame::{read_msg, write_msg};
use aside_proto::v1::identity::ClientIdentity;
use aside_proto::v1::msg::{ErrorCode, Msg};
use aside_proto::v1::server::{serve, HostInfo};
use aside_proto::v1::{fingerprint, tls};
use rsa::pkcs8::EncodePrivateKey;

struct TestHost {
    paired_cert: std::sync::Mutex<Option<Vec<u8>>>,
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
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("aside-v1-{tag}-{}", rand::random::<u64>()));
    std::fs::create_dir_all(&d).unwrap();
    d
}

async fn start_host() -> (std::net::SocketAddr, String, Arc<TestHost>) {
    let id = Identity::load_or_create(&temp_dir("host")).unwrap();
    let key = id.key.to_pkcs8_der().unwrap().as_bytes().to_vec();
    let cert = pem_to_der(&id.cert_pem).unwrap();
    let fp = fingerprint(&cert);
    let cfg = tls::server_config(cert, key).unwrap();
    let listener = aside_proto::v1::server::bind([127, 0, 0, 1].into(), 0).await.unwrap();
    let addr = listener.local_addr().unwrap();
    let info = Arc::new(TestHost { paired_cert: Default::default() });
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
