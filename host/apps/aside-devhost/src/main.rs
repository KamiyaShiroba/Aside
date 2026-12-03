//! M1 dev host: Moonlight-compatible discovery + pairing, PIN entered in this console.

use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::Result;
use aside_proto::clients::ClientStore;
use aside_proto::http::{serve_http, serve_https, Handler};
use aside_proto::identity::{data_dir, Identity};
use aside_proto::nvhttp::{HostConfig, NvHttp, RTSP_PORT, SCM_H264, SCM_HEVC};
use aside_proto::rtsp::{serve_pings, serve_rtsp, RtspServer, StreamState, AUDIO_PORT, CONTROL_PORT, VIDEO_PORT};

mod input;
mod stream;
use tokio::net::{TcpListener, UdpSocket};
use rsa::pkcs8::EncodePrivateKey;
use tokio::io::{AsyncBufReadExt, BufReader};

#[tokio::main]
async fn main() -> Result<()> {
    // Physical pixel coordinates everywhere (capture geometry and input injection).
    aside_input::set_dpi_aware();
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();

    let dir = data_dir("devhost");
    let identity = Arc::new(Identity::load_or_create(&dir)?);
    let clients = Arc::new(ClientStore::load(dir.join("paired.json"))?);
    let hostname = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Aside".into());
    tracing::info!("host {hostname}, uniqueid {}, data in {}", identity.unique_id, dir.display());
    for c in clients.list() {
        tracing::info!("paired client: {}", c.name);
    }

    let cfg = HostConfig { hostname: hostname.clone(), http_port: 47989, https_port: 47984, codec_support: SCM_H264 | SCM_HEVC };
    let (nv, mut pin_rx) = NvHttp::new(cfg, identity.clone(), clients);
    let handler: Handler = {
        let nv = nv.clone();
        Arc::new(move |req| Box::pin(nv.clone().handle(req)))
    };

    // ASIDE_BIND=127.0.0.1 + ASIDE_NO_MDNS=1 for local smoke tests (no firewall prompt).
    let bind: std::net::IpAddr = std::env::var("ASIDE_BIND").ok().and_then(|s| s.parse().ok()).unwrap_or([0, 0, 0, 0].into());
    let _mdns = if std::env::var_os("ASIDE_NO_MDNS").is_none() { Some(aside_proto::mdns::advertise(&hostname, 47989)?) } else { None };
    let key_der = identity.key.to_pkcs8_der()?.as_bytes().to_vec();
    let http = tokio::spawn(serve_http(SocketAddr::new(bind, 47989), handler.clone()));
    let https = tokio::spawn(serve_https(SocketAddr::new(bind, 47984), identity.cert_der.clone(), key_der, handler));

    // RTSP handshake + UDP ping listeners (media itself comes in M1.4).
    let state = Arc::new(StreamState::default());
    let rtsp_srv = Arc::new(RtspServer { launch: nv.stream.clone(), state: state.clone(), codec_support: SCM_H264 | SCM_HEVC });
    let rtsp = tokio::spawn(serve_rtsp(TcpListener::bind(SocketAddr::new(bind, RTSP_PORT)).await?, rtsp_srv));
    let video_sock = Arc::new(UdpSocket::bind(SocketAddr::new(bind, VIDEO_PORT)).await?);
    let audio_sock = Arc::new(UdpSocket::bind(SocketAddr::new(bind, AUDIO_PORT)).await?);
    tokio::spawn(serve_pings(video_sock.clone(), nv.stream.clone(), state.clone(), true));
    tokio::spawn(serve_pings(audio_sock, nv.stream.clone(), state.clone(), false));
    // Control stream (ENet, 47999) + video pipeline.
    let streamer = tokio::spawn(stream::run(nv.stream.clone(), state.clone(), video_sock, SocketAddr::new(bind, CONTROL_PORT)));

    // PIN prompts from the console.
    tokio::spawn(async move {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Some(req) = pin_rx.recv().await {
            println!();
            println!(">>> Pairing request from \"{}\" ({}). Type the 4-digit PIN shown on the device and press Enter:", req.device_name, req.peer.ip());
            match lines.next_line().await {
                Ok(Some(pin)) => {
                    let _ = req.reply.send(pin);
                }
                _ => break,
            }
        }
    });

    tracing::info!("ready - open Moonlight on the tablet (same network) and pick this PC");
    tokio::select! {
        r = http => r??,
        r = https => r??,
        r = rtsp => r??,
        r = streamer => r??,
        _ = tokio::signal::ctrl_c() => {}
    }
    Ok(())
}
