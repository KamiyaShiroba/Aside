//! Pairing from the tablet (docs/protocol-v1.md §4): scan the PC's QR code, or pick a discovered
//! PC and type its 6-digit code. Results are JSON for the UI.

use std::net::SocketAddr;

use aside_proto::v1::client::{connect, pair_code, pair_qr, PairError};
use aside_proto::v1::fingerprint;
use aside_proto::v1::pairing::QrPayload;
use serde::Serialize;

use crate::paired::PairedHost;
use crate::Core;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PairResult {
    pub ok: bool,
    /// Host name on success.
    pub name: Option<String>,
    /// invalidQr | unreachable | badSecret | badCode | closed | hostNotVerified | failed
    pub error: Option<&'static str>,
    /// Attempts left after a wrong code.
    pub left: Option<u8>,
    pub detail: Option<String>,
}

impl PairResult {
    fn ok(name: String) -> Self {
        Self { ok: true, name: Some(name), error: None, left: None, detail: None }
    }
    fn err(kind: &'static str, detail: impl Into<Option<String>>) -> Self {
        Self { ok: false, name: None, error: Some(kind), left: None, detail: detail.into() }
    }
    fn from(e: PairError) -> Self {
        match e {
            PairError::BadCode(n) => Self { left: Some(n), ..Self::err("badCode", None) },
            PairError::BadSecret => Self::err("badSecret", None),
            PairError::Closed => Self::err("closed", None),
            PairError::HostNotVerified => Self::err("hostNotVerified", None),
            PairError::Other(e) => Self::err("failed", format!("{e:#}")),
        }
    }
    pub fn json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| r#"{"ok":false,"error":"failed"}"#.into())
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

/// Scanned `aside://pair?...`: connect to the addresses in the code, pinned to its fingerprint.
pub fn pair_with_qr(core: &'static Core, uri: &str) -> PairResult {
    let Some(q) = QrPayload::parse(uri) else { return PairResult::err("invalidQr", None) };
    core.runtime.block_on(async {
        let client_fp = fingerprint(&core.identity.cert_der);
        let mut last = None;
        // IPv4 addresses come first in the code; try each until one answers.
        for ip in &q.addrs {
            let addr = SocketAddr::new(*ip, q.port);
            match connect(addr, &q.fingerprint, &core.identity, &core.hello).await {
                Ok((mut s, w)) => {
                    return match pair_qr(&mut s, &q.secret, &client_fp, &q.fingerprint).await {
                        Ok(trusted) => {
                            store(core, &w.host_id, &w.host_name, &q.fingerprint, addr, trusted);
                            PairResult::ok(w.host_name)
                        }
                        Err(e) => PairResult::from(e),
                    };
                }
                Err(e) => {
                    log::warn!("pairing via {addr} failed: {e:#}");
                    last = Some(format!("{e:#}"));
                }
            }
        }
        PairResult::err("unreachable", last)
    })
}

/// 6-digit code for a host from the discovery list (its mDNS fingerprint is confirmed by SPAKE2).
pub fn pair_with_code(core: &'static Core, host_id: &str, code: &str) -> PairResult {
    let Some((addr, host_fp, _)) = core.hosts.online(host_id) else { return PairResult::err("unreachable", None) };
    core.runtime.block_on(async {
        let client_fp = fingerprint(&core.identity.cert_der);
        let (mut s, w) = match connect(addr, &host_fp, &core.identity, &core.hello).await {
            Ok(x) => x,
            Err(e) => return PairResult::err("unreachable", format!("{e:#}")),
        };
        match pair_code(&mut s, code, &client_fp, &host_fp).await {
            Ok(trusted) => {
                store(core, &w.host_id, &w.host_name, &host_fp, addr, trusted);
                PairResult::ok(w.host_name)
            }
            Err(e) => PairResult::from(e),
        }
    })
}

fn store(core: &Core, id: &str, name: &str, fp: &str, addr: SocketAddr, trusted: bool) {
    log::info!("paired with {name} ({addr})");
    core.paired.put(PairedHost { id: id.into(), name: name.into(), fingerprint: fp.into(), addrs: vec![addr.ip().to_string()], port: addr.port(), trusted, paired_at: now() });
    core.hosts.mark_paired(id, trusted);
}

/// "Remove" on the tablet: ask the PC to forget this tablet as well (protocol §4.3 `unpair`).
pub async fn unpair_on_host(core: &'static Core, addr: std::net::SocketAddr, fingerprint: String) {
    use aside_proto::v1::frame::{read_msg, write_msg};
    use aside_proto::v1::msg::Msg;
    let r: anyhow::Result<()> = async {
        let (mut tls, _) = aside_proto::v1::client::connect(addr, &fingerprint, &core.identity, &core.hello).await?;
        write_msg(&mut tls, &Msg::Unpair).await?;
        let _ = tokio::time::timeout(std::time::Duration::from_secs(5), read_msg(&mut tls)).await;
        Ok(())
    }
    .await;
    match r {
        Ok(()) => log::info!("unpaired on the PC ({addr})"),
        Err(e) => log::warn!("could not unpair on the PC ({addr}): {e:#}"),
    }
}
