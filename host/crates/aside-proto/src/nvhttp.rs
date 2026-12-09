//! nvhttp API (GameStream-compatible): /serverinfo, /pair, /unpair, /applist.
//! Reference: Sunshine src/nvhttp.cpp. Conventions: HTTP status is always 200, errors go into
//! <root status_code=.. status_message=..>; hex is uppercase.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot};

use crate::clients::{ClientStore, PairedClient};
use crate::http::{Req, Resp};
use crate::identity::{pem_to_der, Identity};
use crate::pairing::{derive_key, PairSession, Phase};
use crate::session::{iv_from_rikeyid, new_ping_payload, parse_mode, LaunchSession, SharedSession};

/// Must be >= 7 (SHA-256 pairing) with a negative 4th field (clients detect "Sunshine" by it).
pub const APP_VERSION: &str = "7.1.431.-1";
pub const GFE_VERSION: &str = "3.23.0.74";
pub const PAIRING_TIMEOUT: Duration = Duration::from_secs(300);

pub const SCM_H264: u32 = 0x1;
pub const SCM_HEVC: u32 = 0x100;
pub const SCM_HEVC_MAIN10: u32 = 0x200;
pub const SCM_AV1_MAIN8: u32 = 0x10000;

pub struct HostConfig {
    pub hostname: String,
    pub http_port: u16,
    pub https_port: u16,
    pub codec_support: u32,
}

/// Asks the operator for the PIN shown on the client.
pub struct PinRequest {
    pub device_name: String,
    pub peer: SocketAddr,
    pub reply: oneshot::Sender<String>,
}

/// An untrusted (but paired) device wants to start streaming; the operator must allow it.
pub struct ApprovalRequest {
    pub device_name: String,
    pub peer: SocketAddr,
    pub cert_der_hex: String,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Approval {
    AllowOnce,
    AllowAndTrust,
    Deny,
}

/// How long an "allow" stays valid for the device to (re)try.
pub const APPROVAL_VALID: Duration = Duration::from_secs(120);
/// How long /launch waits for the operator before telling the client to retry
/// (Moonlight's read timeout is ~7 s).
pub const APPROVAL_WAIT: Duration = Duration::from_secs(5);

pub struct NvHttp {
    cfg: HostConfig,
    identity: Arc<Identity>,
    clients: Arc<ClientStore>,
    sessions: Mutex<HashMap<String, PairSession>>,
    pin_tx: mpsc::UnboundedSender<PinRequest>,
    /// The running stream session (shared with the RTSP/stream side).
    pub stream: SharedSession,
    approve_tx: Mutex<Option<mpsc::UnboundedSender<ApprovalRequest>>>,
    /// cert hex -> when the operator allowed it
    approvals: Mutex<HashMap<String, std::time::Instant>>,
    /// cert hex of devices with a dialog currently open
    pending_approvals: Mutex<std::collections::HashSet<String>>,
}

pub const RTSP_PORT: u16 = 48010;
/// Shown by the client when an untrusted device has not been allowed yet.
pub const APPROVAL_MESSAGE: &str = "请在电脑上允许此设备连接，然后重试 / Allow this device on the PC, then retry";
pub const DESKTOP_APP_ID: u32 = 1;

fn ip_for_url(ip: IpAddr) -> String {
    match ip {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => format!("[{v6}]"),
        },
    }
}

fn canon_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// <root status_code=..[ status_message=..]>children</root>
fn root(code: u16, msg: Option<&str>, children: &[(&str, String)]) -> Resp {
    let mut s = String::from(r#"<?xml version="1.0" encoding="utf-8"?>"#);
    s.push_str(&format!(r#"<root status_code="{code}""#));
    if let Some(m) = msg {
        s.push_str(&format!(r#" status_message="{}""#, esc(m)));
    }
    if children.is_empty() {
        s.push_str("/>");
    } else {
        s.push('>');
        for (k, v) in children {
            s.push_str(&format!("<{k}>{}</{k}>", esc(v)));
        }
        s.push_str("</root>");
    }
    Resp::xml(s)
}

fn fail_pair(msg: &str) -> Resp {
    tracing::warn!("pairing failed: {msg}");
    root(400, Some(msg), &[("paired", "0".into())])
}

fn hex_up(b: &[u8]) -> String {
    hex::encode_upper(b)
}

impl NvHttp {
    pub fn new(cfg: HostConfig, identity: Arc<Identity>, clients: Arc<ClientStore>) -> (Arc<Self>, mpsc::UnboundedReceiver<PinRequest>) {
        let (pin_tx, pin_rx) = mpsc::unbounded_channel();
        let stream: SharedSession = Default::default();
        (
            Arc::new(Self {
                cfg,
                identity,
                clients,
                sessions: Mutex::new(HashMap::new()),
                pin_tx,
                stream,
                approve_tx: Mutex::new(None),
                approvals: Mutex::new(HashMap::new()),
                pending_approvals: Mutex::new(Default::default()),
            }),
            pin_rx,
        )
    }

    /// Connection requests from untrusted devices. Without a receiver they are denied.
    pub fn approval_requests(&self) -> mpsc::UnboundedReceiver<ApprovalRequest> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.approve_tx.lock().unwrap() = Some(tx);
        rx
    }

    /// The operator's answer to an `ApprovalRequest`.
    pub fn resolve_approval(&self, cert_der_hex: &str, decision: Approval) {
        self.pending_approvals.lock().unwrap().remove(cert_der_hex);
        match decision {
            Approval::Deny => {}
            Approval::AllowOnce | Approval::AllowAndTrust => {
                if decision == Approval::AllowAndTrust {
                    let _ = self.clients.set_trusted(cert_der_hex, true);
                }
                self.approvals.lock().unwrap().insert(cert_der_hex.to_string(), std::time::Instant::now());
            }
        }
    }

    fn approved_recently(&self, cert_der_hex: &str) -> bool {
        self.approvals.lock().unwrap().get(cert_der_hex).map(|t| t.elapsed() < APPROVAL_VALID).unwrap_or(false)
    }

    /// Trusted -> Ok. Untrusted -> ask the operator and wait briefly. Returns false if not allowed (yet).
    async fn connection_allowed(&self, req: &Req) -> bool {
        let Some(client) = req.peer_cert.as_deref().and_then(|c| self.clients.is_paired_cert(c)) else {
            return false;
        };
        if client.trusted {
            return true;
        }
        let key = client.cert_der_hex.clone();
        if self.approved_recently(&key) {
            self.approvals.lock().unwrap().remove(&key); // "allow once" is consumed
            return true;
        }
        let newly_pending = self.pending_approvals.lock().unwrap().insert(key.clone());
        if newly_pending {
            let tx = self.approve_tx.lock().unwrap().clone();
            match tx {
                Some(tx) => {
                    let _ = tx.send(ApprovalRequest { device_name: client.name.clone(), peer: req.peer, cert_der_hex: key.clone() });
                }
                None => {
                    self.pending_approvals.lock().unwrap().remove(&key);
                    return false;
                }
            }
        }
        let deadline = std::time::Instant::now() + APPROVAL_WAIT;
        while std::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if self.approved_recently(&key) {
                self.approvals.lock().unwrap().remove(&key);
                return true;
            }
            if !self.pending_approvals.lock().unwrap().contains(&key) {
                return false; // denied
            }
        }
        false
    }

    pub async fn handle(self: Arc<Self>, req: Req) -> Resp {
        // HTTPS: the client certificate is the identity; unknown certs get 401 so Moonlight
        // falls back to HTTP and offers to pair.
        if req.https {
            let known = req.peer_cert.as_deref().and_then(|c| self.clients.is_paired_cert(c));
            if known.is_none() {
                tracing::info!("HTTPS {} from {}: client not authorized", req.path, req.peer);
                let s = format!(
                    r#"<?xml version="1.0" encoding="utf-8"?><root status_code="401" query="{}" status_message="The client is not authorized. Certificate verification failed."/>"#,
                    esc(&req.path)
                );
                return Resp::xml(s);
            }
        }
        match req.path.as_str() {
            "/serverinfo" => self.serverinfo(&req),
            "/pair" => self.pair(req).await,
            "/unpair" => root(200, None, &[]),
            "/applist" if req.https => self.applist(),
            "/launch" | "/resume" if req.https => {
                let resume = req.path == "/resume";
                if !self.connection_allowed(&req).await {
                    tracing::info!("{} from {} not allowed (untrusted device, waiting for the operator)", req.path, req.peer);
                    let tag = if resume { "resume" } else { "gamesession" };
                    return root(403, Some(APPROVAL_MESSAGE), &[(tag, "0".into())]);
                }
                self.launch(&req, resume)
            }
            "/cancel" if req.https => {
                if self.stream.lock().unwrap().take().is_some() {
                    tracing::info!("session cancelled by client");
                }
                root(200, None, &[("cancel", "1".into())])
            }
            _ => {
                tracing::info!("unhandled {} {}", if req.https { "HTTPS" } else { "HTTP" }, req.path);
                root(404, None, &[])
            }
        }
    }

    fn serverinfo(&self, req: &Req) -> Resp {
        let local_ip = match req.local.ip() {
            IpAddr::V4(v4) => v4.to_string(),
            IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
                Some(v4) => v4.to_string(),
                None => "127.0.0.1".into(),
            },
        };
        let paired = req.https && req.query.contains_key("uniqueid");
        let hevc = self.cfg.codec_support & SCM_HEVC != 0;
        let current = self.stream.lock().unwrap().as_ref().map(|s| s.app_id).unwrap_or(0);
        root(
            200,
            None,
            &[
                ("hostname", self.cfg.hostname.clone()),
                ("appversion", APP_VERSION.into()),
                ("GfeVersion", GFE_VERSION.into()),
                ("uniqueid", self.identity.unique_id.clone()),
                ("HttpsPort", self.cfg.https_port.to_string()),
                ("ExternalPort", self.cfg.http_port.to_string()),
                ("MaxLumaPixelsHEVC", if hevc { "1869449984".into() } else { "0".into() }),
                ("mac", "00:00:00:00:00:00".into()),
                ("LocalIP", local_ip),
                ("ServerCodecModeSupport", self.cfg.codec_support.to_string()),
                ("PairStatus", if paired { "1".into() } else { "0".into() }),
                ("currentgame", current.to_string()),
                ("state", if current > 0 { "SUNSHINE_SERVER_BUSY".into() } else { "SUNSHINE_SERVER_FREE".into() }),
            ],
        )
    }

    /// /launch (resume=false) and /resume (resume=true).
    fn launch(&self, req: &Req, resume: bool) -> Resp {
        let q = &req.query;
        let tag = if resume { "resume" } else { "gamesession" };
        let mut cur = self.stream.lock().unwrap();
        if resume && cur.is_none() {
            return root(503, Some("No running app to resume"), &[("resume", "0".into())]);
        }
        if !resume && cur.is_some() {
            return root(400, Some("An app is already running on this host"), &[("resume", "0".into())]);
        }
        let required: &[&str] = if resume { &["rikey", "rikeyid"] } else { &["rikey", "rikeyid", "localAudioPlayMode", "appid"] };
        if required.iter().any(|k| !q.contains_key(*k)) {
            let msg = if resume { "Missing a required resume parameter" } else { "Missing a required launch parameter" };
            return root(400, Some(msg), &[("resume", "0".into())]);
        }
        let Some(key) = q.get("rikey").and_then(|k| hex::decode(k).ok()).filter(|k| k.len() == 16) else {
            return root(400, Some("Invalid rikey"), &[(tag, "0".into())]);
        };
        let mut gcm_key = [0u8; 16];
        gcm_key.copy_from_slice(&key);
        let rikeyid: u32 = q.get("rikeyid").and_then(|v| v.parse::<i64>().ok()).map(|v| v as u32).unwrap_or(0);
        let (width, height, fps) = match (resume, cur.as_ref()) {
            (true, Some(s)) if !q.contains_key("mode") => (s.width, s.height, s.fps),
            _ => parse_mode(q.get("mode").map(String::as_str).unwrap_or("0x0x0")),
        };
        let app_id = if resume { cur.as_ref().unwrap().app_id } else { q.get("appid").and_then(|v| v.parse().ok()).unwrap_or(DESKTOP_APP_ID) };
        let s = LaunchSession {
            app_id,
            gcm_key,
            rikeyid,
            iv: iv_from_rikeyid(rikeyid),
            width,
            height,
            fps,
            corever: q.get("corever").and_then(|v| v.parse().ok()).unwrap_or(0),
            client_cert_der: req.peer_cert.clone(),
            client_ip: canon_ip(req.peer.ip()),
            host_ip: canon_ip(req.local.ip()),
            ping_payload: new_ping_payload(),
            connect_data: rand::random(),
        };
        tracing::info!(
            "{} app {} for {}: {}x{}@{} corever={}",
            if resume { "resume" } else { "launch" },
            s.app_id, s.client_ip, s.width, s.height, s.fps, s.corever
        );
        *cur = Some(s);
        let url = format!("rtsp://{}:{RTSP_PORT}", ip_for_url(req.local.ip()));
        root(200, None, &[("sessionUrl0", url), (tag, "1".into())])
    }

    fn applist(&self) -> Resp {
        let s = concat!(
            r#"<?xml version="1.0" encoding="utf-8"?><root status_code="200">"#,
            "<App><IsHdrSupported>0</IsHdrSupported><AppTitle>Desktop</AppTitle><ID>1</ID></App>",
            "</root>"
        );
        Resp::xml(s.to_string())
    }

    async fn pair(self: Arc<Self>, req: Req) -> Resp {
        let q = &req.query;
        let Some(uid) = q.get("uniqueid").cloned() else {
            return root(400, Some("Missing uniqueid parameter"), &[]);
        };
        if q.get("phrase").map(String::as_str) == Some("getservercert") {
            return self.getservercert(uid, req).await;
        }
        if q.get("phrase").map(String::as_str) == Some("pairchallenge") {
            // Only reachable over HTTPS with an already-paired certificate (checked in handle()).
            return root(200, None, &[("paired", "1".into())]);
        }

        let mut sessions = self.sessions.lock().unwrap();
        let Some(sess) = sessions.get_mut(&uid) else {
            return root(400, Some("Invalid uniqueid"), &[]);
        };
        let hexarg = |k: &str| q.get(k).and_then(|v| hex::decode(v).ok());

        if q.contains_key("clientchallenge") {
            if sess.phase != Phase::GetServerCert {
                sessions.remove(&uid);
                return fail_pair("Out of order call to clientchallenge");
            }
            let Some(enc) = hexarg("clientchallenge") else {
                sessions.remove(&uid);
                return fail_pair("Bad clientchallenge");
            };
            match sess.client_challenge(&enc, &self.identity.cert_signature) {
                Ok(r) => root(200, None, &[("paired", "1".into()), ("challengeresponse", hex_up(&r))]),
                Err(e) => {
                    sessions.remove(&uid);
                    fail_pair(&e.to_string())
                }
            }
        } else if q.contains_key("serverchallengeresp") {
            if sess.phase != Phase::ClientChallenge {
                sessions.remove(&uid);
                return fail_pair("Out of order call to serverchallengeresp");
            }
            let Some(enc) = hexarg("serverchallengeresp") else {
                sessions.remove(&uid);
                return fail_pair("Bad serverchallengeresp");
            };
            match sess.server_challenge_resp(&enc, &self.identity.key) {
                Ok(r) => root(200, None, &[("pairingsecret", hex_up(&r)), ("paired", "1".into())]),
                Err(e) => {
                    sessions.remove(&uid);
                    fail_pair(&e.to_string())
                }
            }
        } else if q.contains_key("clientpairingsecret") {
            let sess = sessions.remove(&uid).unwrap();
            if sess.phase != Phase::ServerChallengeResp {
                return fail_pair("Out of order call to clientpairingsecret");
            }
            let Some(data) = hexarg("clientpairingsecret") else {
                return fail_pair("Bad clientpairingsecret");
            };
            match sess.client_pairing_secret(&data) {
                Ok(true) => {
                    let name = format!("{}@{}", sess.device_name, req.peer.ip());
                    let rec = PairedClient {
                        name: name.clone(),
                        unique_id: uid.clone(),
                        cert_pem: sess.client_cert_pem.clone(),
                        cert_der_hex: hex::encode(&sess.client_cert_der),
                        // Unix seconds (the settings app formats it).
                        paired_at: std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0).to_string(),
                        // Pairing needs the PIN typed on this PC, i.e. the user is here.
                        trusted: true,
                        block_input: false, hdr: false,
                    };
                    if let Err(e) = self.clients.add(rec) {
                        tracing::error!("saving paired client failed: {e}");
                        return root(200, None, &[("paired", "0".into())]);
                    }
                    tracing::info!("paired with {name}");
                    root(200, None, &[("paired", "1".into())])
                }
                Ok(false) => root(200, None, &[("paired", "0".into())]),
                Err(e) => fail_pair(&e.to_string()),
            }
        } else {
            sessions.remove(&uid);
            fail_pair("Invalid pairing request")
        }
    }

    /// Phase 1: hold the response until the operator enters the PIN shown on the client.
    async fn getservercert(self: Arc<Self>, uid: String, req: Req) -> Resp {
        let q = &req.query;
        let salt_hex = q.get("salt").cloned().unwrap_or_default();
        if salt_hex.len() < 32 {
            return fail_pair("Salt too short");
        }
        let Ok(salt_v) = hex::decode(&salt_hex[..32]) else { return fail_pair("Bad salt") };
        let mut salt = [0u8; 16];
        salt.copy_from_slice(&salt_v);
        let Some(cert_pem) = q.get("clientcert").and_then(|c| hex::decode(c).ok()).and_then(|b| String::from_utf8(b).ok()) else {
            return fail_pair("Bad clientcert");
        };
        let Ok(cert_der) = pem_to_der(&cert_pem) else { return fail_pair("Invalid client certificate") };
        let device_name = q.get("devicename").cloned().unwrap_or_else(|| "unknown".into());

        {
            let mut sessions = self.sessions.lock().unwrap();
            if let Some(old) = sessions.get(&uid) {
                if old.phase > Phase::None || old.created.elapsed() > PAIRING_TIMEOUT {
                    sessions.remove(&uid);
                } else {
                    return root(409, Some("A pairing session with this uniqueid already exists"), &[("paired", "0".into())]);
                }
            }
            sessions.insert(uid.clone(), PairSession::new(device_name.clone(), salt, cert_pem, cert_der));
        }

        let (tx, rx) = oneshot::channel();
        let _ = self.pin_tx.send(PinRequest { device_name, peer: req.peer, reply: tx });
        let pin = match tokio::time::timeout(PAIRING_TIMEOUT, rx).await {
            Ok(Ok(pin)) => pin,
            Ok(Err(_)) => {
                self.sessions.lock().unwrap().remove(&uid);
                return root(400, Some("Pairing request cancelled by operator"), &[("paired", "0".into())]);
            }
            Err(_) => {
                self.sessions.lock().unwrap().remove(&uid);
                return root(408, Some("Pairing session expired"), &[("paired", "0".into())]);
            }
        };

        let mut sessions = self.sessions.lock().unwrap();
        let Some(sess) = sessions.get_mut(&uid) else {
            return root(400, Some("Pairing session vanished"), &[("paired", "0".into())]);
        };
        sess.key = derive_key(&sess.salt, pin.trim());
        sess.phase = Phase::GetServerCert;
        root(200, None, &[("paired", "1".into()), ("plaincert", hex_up(self.identity.cert_pem.as_bytes()))])
    }
}
