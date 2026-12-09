//! Untrusted devices must be allowed by the operator before /launch succeeds (design §11.2).

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use aside_proto::clients::{ClientStore, PairedClient};
use aside_proto::http::Req;
use aside_proto::identity::Identity;
use aside_proto::nvhttp::{Approval, HostConfig, NvHttp, SCM_H264};

fn status(body: &str) -> String {
    let s = body.find("status_code=\"").unwrap() + 13;
    body[s..s + 3].to_string()
}

fn launch_req(path: &str, cert: &[u8]) -> Req {
    let mut q: HashMap<String, String> = HashMap::new();
    for (k, v) in [("uniqueid", "0123456789ABCDEF"), ("rikey", "00112233445566778899AABBCCDDEEFF"), ("rikeyid", "7"), ("localAudioPlayMode", "0"), ("appid", "1"), ("mode", "1920x1080x60")] {
        q.insert(k.into(), v.into());
    }
    Req {
        path: path.into(),
        query: q,
        https: true,
        peer_cert: Some(cert.to_vec()),
        peer: SocketAddr::from(([192, 168, 1, 50], 50000)),
        local: SocketAddr::from(([192, 168, 1, 10], 47984)),
    }
}

async fn call(nv: &Arc<NvHttp>, r: Req) -> String {
    String::from_utf8(nv.clone().handle(r).await.body).unwrap()
}

fn setup(trusted: bool) -> (Arc<NvHttp>, Vec<u8>) {
    let dir = std::env::temp_dir().join(format!("aside-trust-test-{}", rand::random::<u64>()));
    let identity = Arc::new(Identity::load_or_create(&dir).unwrap());
    let clients = Arc::new(ClientStore::load(dir.join("paired.json")).unwrap());
    let cert = vec![1u8, 2, 3, 4];
    clients
        .add(PairedClient {
            name: "tablet".into(),
            unique_id: "0123456789ABCDEF".into(),
            cert_pem: String::new(),
            cert_der_hex: hex::encode(&cert),
            paired_at: String::new(),
            trusted,
            block_input: false, hdr: false,
        })
        .unwrap();
    let cfg = HostConfig { hostname: "T".into(), http_port: 47989, https_port: 47984, codec_support: SCM_H264 };
    let (nv, _pin) = NvHttp::new(cfg, identity, clients);
    (nv, cert)
}

#[tokio::test]
async fn trusted_device_launches_directly() {
    let (nv, cert) = setup(true);
    let b = call(&nv, launch_req("/launch", &cert)).await;
    assert_eq!(status(&b), "200", "{b}");
}

#[tokio::test]
async fn untrusted_device_waits_for_allow() {
    let (nv, cert) = setup(false);
    let mut rx = nv.approval_requests();
    let nv2 = nv.clone();
    tokio::spawn(async move {
        let r = rx.recv().await.unwrap();
        assert_eq!(r.device_name, "tablet");
        tokio::time::sleep(Duration::from_millis(300)).await;
        nv2.resolve_approval(&r.cert_der_hex, Approval::AllowOnce);
    });
    let b = call(&nv, launch_req("/launch", &cert)).await;
    assert_eq!(status(&b), "200", "allowed within the wait: {b}");
}

#[tokio::test]
async fn untrusted_device_denied() {
    let (nv, cert) = setup(false);
    let mut rx = nv.approval_requests();
    let nv2 = nv.clone();
    tokio::spawn(async move {
        let r = rx.recv().await.unwrap();
        nv2.resolve_approval(&r.cert_der_hex, Approval::Deny);
    });
    let b = call(&nv, launch_req("/launch", &cert)).await;
    assert_eq!(status(&b), "403", "{b}");
}

#[tokio::test]
async fn late_allow_works_on_retry_and_is_consumed() {
    let (nv, cert) = setup(false);
    let mut rx = nv.approval_requests();
    // Nobody answers within the 5 s wait -> 403, dialog stays pending.
    let b = call(&nv, launch_req("/launch", &cert)).await;
    assert_eq!(status(&b), "403");
    let r = rx.recv().await.unwrap();
    // Operator clicks "allow" later; the retry goes straight through.
    nv.resolve_approval(&r.cert_der_hex, Approval::AllowOnce);
    let b = call(&nv, launch_req("/launch", &cert)).await;
    assert_eq!(status(&b), "200", "{b}");
    // The one-time allow was used up: cancel and launch again -> asks again (no receiver answer -> 403).
    call(&nv, launch_req("/cancel", &cert)).await;
    let b = call(&nv, launch_req("/launch", &cert)).await;
    assert_eq!(status(&b), "403");
}

#[tokio::test]
async fn allow_and_trust_persists() {
    let (nv, cert) = setup(false);
    let mut rx = nv.approval_requests();
    let nv2 = nv.clone();
    tokio::spawn(async move {
        let r = rx.recv().await.unwrap();
        nv2.resolve_approval(&r.cert_der_hex, Approval::AllowAndTrust);
    });
    assert_eq!(status(&call(&nv, launch_req("/launch", &cert)).await), "200");
    call(&nv, launch_req("/cancel", &cert)).await;
    // Now trusted: no request needed.
    assert_eq!(status(&call(&nv, launch_req("/launch", &cert)).await), "200");
}
