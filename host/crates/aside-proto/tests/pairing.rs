//! Simulated Moonlight client, following moonlight-android PairingManager.java step by step.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use aside_proto::clients::ClientStore;
use aside_proto::http::Req;
use aside_proto::identity::{cert_signature, generate_self_signed, pem_to_der, Identity};
use aside_proto::nvhttp::{HostConfig, NvHttp, SCM_H264};
use aside_proto::pairing::{derive_key, ecb_decrypt, ecb_encrypt, random16, sha256, sign, verify};
use rsa::pkcs8::DecodePrivateKey;
use rsa::RsaPrivateKey;

fn tag(body: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let close = format!("</{name}>");
    let s = body.find(&open)? + open.len();
    let e = body[s..].find(&close)? + s;
    Some(body[s..e].to_string())
}

fn status(body: &str) -> String {
    let s = body.find("status_code=\"").unwrap() + 13;
    body[s..s + 3].to_string()
}

fn req(path: &str, https: bool, peer_cert: Option<Vec<u8>>, q: &[(&str, String)]) -> Req {
    let mut query: HashMap<String, String> = q.iter().map(|(k, v)| (k.to_string(), v.clone())).collect();
    query.insert("uniqueid".into(), "0123456789ABCDEF".into());
    query.insert("uuid".into(), "00000000-0000-0000-0000-000000000000".into());
    query.insert("devicename".into(), "roth".into());
    query.insert("updateState".into(), "1".into());
    Req {
        path: path.into(),
        query,
        https,
        peer_cert,
        peer: SocketAddr::from(([192, 168, 1, 50], 50000)),
        local: SocketAddr::from(([192, 168, 1, 10], 47989)),
    }
}

async fn call(nv: &Arc<NvHttp>, r: Req) -> String {
    String::from_utf8(nv.clone().handle(r).await.body).unwrap()
}

struct Setup {
    nv: Arc<NvHttp>,
    _dir: std::path::PathBuf,
}

fn setup(operator_pin: &'static str) -> Setup {
    let dir = std::env::temp_dir().join(format!("aside-pair-test-{}", rand::random::<u64>()));
    let identity = Arc::new(Identity::load_or_create(&dir).unwrap());
    let clients = Arc::new(ClientStore::load(dir.join("paired.json")).unwrap());
    let cfg = HostConfig { hostname: "TEST".into(), http_port: 47989, https_port: 47984, codec_support: SCM_H264 };
    let (nv, mut pin_rx) = NvHttp::new(cfg, identity, clients);
    tokio::spawn(async move {
        while let Some(r) = pin_rx.recv().await {
            let _ = r.reply.send(operator_pin.to_string());
        }
    });
    Setup { nv, _dir: dir }
}

/// Returns (client paired according to the server, client-side PIN check passed).
async fn run_pairing(nv: &Arc<NvHttp>, client_pin: &str) -> (bool, bool, Vec<u8>) {
    let (client_pem, client_key_pem) = generate_self_signed("NVIDIA GameStream Client").unwrap();
    let client_key = RsaPrivateKey::from_pkcs8_pem(&client_key_pem).unwrap();
    let client_der = pem_to_der(&client_pem).unwrap();
    let client_sig = cert_signature(&client_der).unwrap();

    // Phase 1
    let salt = random16();
    let key = derive_key(&salt, client_pin);
    let b = call(
        nv,
        req("/pair", false, None, &[
            ("phrase", "getservercert".into()),
            ("salt", hex::encode_upper(salt)),
            ("clientcert", hex::encode_upper(client_pem.as_bytes())),
        ]),
    )
    .await;
    assert_eq!(status(&b), "200", "{b}");
    assert_eq!(tag(&b, "paired").as_deref(), Some("1"));
    let server_pem = String::from_utf8(hex::decode(tag(&b, "plaincert").unwrap()).unwrap()).unwrap();
    let server_der = pem_to_der(&server_pem).unwrap();
    let server_sig = cert_signature(&server_der).unwrap();

    // Phase 2
    let rc = random16();
    let b = call(nv, req("/pair", false, None, &[("clientchallenge", hex::encode_upper(ecb_encrypt(&key, &rc).unwrap()))])).await;
    assert_eq!(tag(&b, "paired").as_deref(), Some("1"), "{b}");
    let dec = ecb_decrypt(&key, &hex::decode(tag(&b, "challengeresponse").unwrap()).unwrap()).unwrap();
    assert_eq!(dec.len(), 48);
    let (server_response, server_challenge) = dec.split_at(32);

    // Phase 3
    let client_secret = random16();
    let h = sha256(&[server_challenge, &client_sig, &client_secret]);
    let b = call(nv, req("/pair", false, None, &[("serverchallengeresp", hex::encode_upper(ecb_encrypt(&key, &h).unwrap()))])).await;
    assert_eq!(tag(&b, "paired").as_deref(), Some("1"), "{b}");
    let ps = hex::decode(tag(&b, "pairingsecret").unwrap()).unwrap();
    assert_eq!(ps.len(), 16 + 256);
    let (server_secret, server_sign) = ps.split_at(16);
    assert!(verify(&server_der, server_secret, server_sign), "server signature must verify");
    let pin_ok = sha256(&[&rc, &server_sig, server_secret]).as_slice() == server_response;

    // Phase 4 (a real client stops here when pin_ok is false; we continue to check the server rejects it)
    let mut cps = client_secret.to_vec();
    cps.extend(sign(&client_key, &client_secret).unwrap());
    let b = call(nv, req("/pair", false, None, &[("clientpairingsecret", hex::encode_upper(&cps))])).await;
    assert_eq!(status(&b), "200", "{b}");
    let paired = tag(&b, "paired").as_deref() == Some("1");
    (paired, pin_ok, client_der)
}

#[tokio::test]
async fn pairing_correct_pin() {
    let s = setup("1234");
    let (paired, pin_ok, client_der) = run_pairing(&s.nv, "1234").await;
    assert!(pin_ok, "client-side PIN check");
    assert!(paired, "server says paired");

    // Phase 5 over HTTPS with the now-paired certificate.
    let b = call(&s.nv, req("/pair", true, Some(client_der.clone()), &[("phrase", "pairchallenge".into())])).await;
    assert_eq!(tag(&b, "paired").as_deref(), Some("1"), "{b}");

    // HTTPS serverinfo now reports PairStatus=1.
    let b = call(&s.nv, req("/serverinfo", true, Some(client_der), &[])).await;
    assert_eq!(tag(&b, "PairStatus").as_deref(), Some("1"), "{b}");
    assert_eq!(tag(&b, "appversion").as_deref(), Some("7.1.431.-1"));
}

#[tokio::test]
async fn pairing_wrong_pin() {
    let s = setup("1234");
    let (paired, pin_ok, client_der) = run_pairing(&s.nv, "9999").await;
    assert!(!pin_ok, "client must detect the wrong PIN");
    assert!(!paired, "server must refuse");
    let b = call(&s.nv, req("/serverinfo", true, Some(client_der), &[])).await;
    assert_eq!(status(&b), "401", "{b}");
}

#[tokio::test]
async fn unpaired_http_serverinfo_and_unknown_https() {
    let s = setup("1234");
    let b = call(&s.nv, req("/serverinfo", false, None, &[])).await;
    assert_eq!(tag(&b, "PairStatus").as_deref(), Some("0"));
    assert_eq!(tag(&b, "state").as_deref(), Some("SUNSHINE_SERVER_FREE"));
    assert_eq!(tag(&b, "LocalIP").as_deref(), Some("192.168.1.10"));
    let b = call(&s.nv, req("/applist", true, None, &[])).await;
    assert_eq!(status(&b), "401");
}
