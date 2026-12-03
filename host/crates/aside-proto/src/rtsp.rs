//! RTSP handshake on TCP 48010 (plain `rtsp://`), plus UDP ping listeners for video/audio.
//! Reference: Sunshine src/rtsp.cpp, moonlight-common-c src/RtspConnection.c + SdpGenerator.c.
//!
//! Framing: one request per TCP connection; the client reads the response until EOF, so we
//! close the connection after every response. Responses carry no Content-Length.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Result};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};

use crate::nvhttp::{SCM_AV1_MAIN8, SCM_HEVC};
use crate::session::SharedSession;

pub const VIDEO_PORT: u16 = 47998;
pub const CONTROL_PORT: u16 = 47999;
pub const AUDIO_PORT: u16 = 48000;
pub const SESSION_ID: &str = "DEADBEEFCAFE";

/// Stream parameters the client sent in ANNOUNCE.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct StreamConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub packet_size: u32,
    pub bitrate_kbps: u32,
    pub configured_bitrate_kbps: u32,
    /// 0 H.264, 1 HEVC, 2 AV1
    pub video_format: u32,
    pub dynamic_range: u32,
    pub chroma_sampling: u32,
    pub slices_per_frame: u32,
    pub num_ref_frames: u32,
    pub encoder_csc_mode: u32,
    pub min_required_fec_packets: u32,
    pub audio_channels: u32,
    pub audio_mask: u32,
    pub audio_high_quality: bool,
    pub audio_packet_duration: u32,
    pub encryption_enabled: u32,
    pub ml_feature_flags: u32,
    pub nv_feature_flags: u32,
    pub control_protocol: u32,
    pub raw: HashMap<String, String>,
}

/// State shared between RTSP, the UDP ping listeners and (later) the media senders.
#[derive(Default)]
pub struct StreamState {
    pub announced: Mutex<Option<StreamConfig>>,
    pub video_peer: Mutex<Option<SocketAddr>>,
    pub audio_peer: Mutex<Option<SocketAddr>>,
    pub played: Mutex<bool>,
}

impl StreamState {
    pub fn reset(&self) {
        *self.announced.lock().unwrap() = None;
        *self.video_peer.lock().unwrap() = None;
        *self.audio_peer.lock().unwrap() = None;
        *self.played.lock().unwrap() = false;
    }
}

pub struct RtspServer {
    pub launch: SharedSession,
    pub state: Arc<StreamState>,
    pub codec_support: u32,
}

struct Request {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    body: String,
}

impl Request {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }
}

async fn read_request(s: &mut TcpStream) -> Result<Request> {
    let mut buf = Vec::with_capacity(4096);
    let mut tmp = [0u8; 4096];
    loop {
        let n = s.read(&mut tmp).await?;
        if n == 0 {
            return Err(anyhow!("connection closed before request was complete"));
        }
        buf.extend_from_slice(&tmp[..n]);
        if buf.len() > 64 * 1024 {
            return Err(anyhow!("request too large"));
        }
        let Some(end) = find(&buf, b"\r\n\r\n") else { continue };
        let head = String::from_utf8_lossy(&buf[..end]).to_string();
        let mut lines = head.split("\r\n");
        let start = lines.next().unwrap_or("");
        let mut parts = start.split_whitespace();
        let method = parts.next().unwrap_or("").to_string();
        let target = parts.next().unwrap_or("").to_string();
        let headers: Vec<(String, String)> = lines
            .filter_map(|l| l.split_once(':').map(|(k, v)| (k.trim().to_string(), v.trim().to_string())))
            .collect();
        let clen: usize = headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
            .and_then(|(_, v)| v.parse().ok())
            .unwrap_or(0);
        if buf.len() - (end + 4) < clen {
            continue;
        }
        let body = String::from_utf8_lossy(&buf[end + 4..end + 4 + clen]).to_string();
        return Ok(Request { method, target, headers, body });
    }
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

fn response(code: u16, reason: &str, cseq: &str, extra: &[(&str, String)], body: &str) -> Vec<u8> {
    let mut s = format!("RTSP/1.0 {code} {reason}\r\nCSeq: {cseq}\r\n");
    for (k, v) in extra {
        s.push_str(&format!("{k}: {v}\r\n"));
    }
    s.push_str("\r\n");
    s.push_str(body);
    s.into_bytes()
}

/// a=name:value lines -> map (first occurrence wins, one trailing space stripped).
pub fn parse_sdp(body: &str) -> HashMap<String, String> {
    let mut m = HashMap::new();
    for line in body.split(['\r', '\n']).filter(|l| !l.is_empty()) {
        let Some(rest) = line.strip_prefix("a=") else { continue };
        let Some((k, v)) = rest.split_once(':') else { continue };
        let v = v.strip_suffix(' ').unwrap_or(v);
        m.entry(k.to_string()).or_insert_with(|| v.to_string());
    }
    m
}

pub fn parse_announce(body: &str) -> Result<StreamConfig> {
    let raw = parse_sdp(body);
    let req = |k: &str| -> Result<u32> {
        raw.get(k).and_then(|v| v.trim().parse::<i64>().ok()).map(|v| v as u32).ok_or_else(|| anyhow!("missing {k}"))
    };
    let opt = |k: &str, d: u32| -> u32 { raw.get(k).and_then(|v| v.trim().parse::<i64>().ok()).map(|v| v as u32).unwrap_or(d) };
    Ok(StreamConfig {
        width: req("x-nv-video[0].clientViewportWd")?,
        height: req("x-nv-video[0].clientViewportHt")?,
        fps: req("x-nv-video[0].maxFPS")?,
        packet_size: req("x-nv-video[0].packetSize")?,
        bitrate_kbps: req("x-nv-vqos[0].bw.maximumBitrateKbps")?,
        configured_bitrate_kbps: opt("x-ml-video.configuredBitrateKbps", 0),
        video_format: opt("x-nv-vqos[0].bitStreamFormat", 0),
        dynamic_range: opt("x-nv-video[0].dynamicRangeMode", 0),
        chroma_sampling: opt("x-ss-video[0].chromaSamplingType", 0),
        slices_per_frame: req("x-nv-video[0].videoEncoderSlicesPerFrame")?,
        num_ref_frames: req("x-nv-video[0].maxNumReferenceFrames")?,
        encoder_csc_mode: opt("x-nv-video[0].encoderCscMode", 0),
        min_required_fec_packets: opt("x-nv-vqos[0].fec.minRequiredFecPackets", 0),
        audio_channels: req("x-nv-audio.surround.numChannels")?,
        audio_mask: req("x-nv-audio.surround.channelMask")?,
        audio_high_quality: req("x-nv-audio.surround.AudioQuality")? != 0,
        audio_packet_duration: opt("x-nv-aqos.packetDuration", 5),
        encryption_enabled: opt("x-ss-general.encryptionEnabled", 0),
        ml_feature_flags: opt("x-ml-general.featureFlags", 0),
        nv_feature_flags: opt("x-nv-general.featureFlags", 135),
        control_protocol: opt("x-nv-general.useReliableUdp", 1),
        raw,
    })
}

impl RtspServer {
    fn describe_sdp(&self) -> String {
        let mut s = String::new();
        // featureFlags bit0 = LI_FF_PEN_TOUCH_EVENTS: client sends native touch/pen packets.
        s.push_str("a=x-ss-general.featureFlags:1\n");
        // Only CONTROL_V2 (0x1) encryption; no video/audio encryption on LAN.
        s.push_str("a=x-ss-general.encryptionSupported:1\n");
        s.push_str("a=x-ss-general.encryptionRequested:1\n");
        if self.codec_support & SCM_HEVC != 0 {
            s.push_str("sprop-parameter-sets=AAAAAU\r\n");
        }
        if self.codec_support & SCM_AV1_MAIN8 != 0 {
            s.push_str("a=rtpmap:98 AV1/90000\r\n");
        }
        for p in ["21101", "21101", "642012453", "660012345", "85301245673", "88001234567"] {
            s.push_str(&format!("a=fmtp:97 surround-params={p}\n"));
        }
        s
    }

    async fn handle_conn(&self, mut s: TcpStream, peer: SocketAddr) -> Result<()> {
        let req = read_request(&mut s).await?;
        let cseq = req.header("CSeq").unwrap_or("0").to_string();
        tracing::info!("RTSP {} {} from {peer} (CSeq {cseq})", req.method, req.target);
        let launch = self.launch.lock().unwrap().clone();
        let out = match (req.method.as_str(), launch) {
            (_, None) => response(503, "Service Unavailable", &cseq, &[], ""),
            ("OPTIONS", _) => {
                // First request of a new handshake: forget the previous stream's state.
                self.state.reset();
                response(200, "OK", &cseq, &[], "")
            }
            ("DESCRIBE", _) => response(200, "OK", &cseq, &[], &self.describe_sdp()),
            ("SETUP", Some(l)) => {
                let ty = req.target.split_once('=').map(|(_, r)| r.split('/').next().unwrap_or("")).unwrap_or("");
                let session = (&"Session", format!("{SESSION_ID};timeout = 90"));
                match ty {
                    "audio" => response(200, "OK", &cseq, &[
                        (session.0, session.1),
                        ("Transport", format!("server_port={AUDIO_PORT}")),
                        ("X-SS-Ping-Payload", l.ping_payload.clone()),
                    ], ""),
                    "video" => response(200, "OK", &cseq, &[
                        (session.0, session.1),
                        ("Transport", format!("server_port={VIDEO_PORT}")),
                        ("X-SS-Ping-Payload", l.ping_payload.clone()),
                    ], ""),
                    "control" => response(200, "OK", &cseq, &[
                        (session.0, session.1),
                        ("Transport", format!("server_port={CONTROL_PORT}")),
                        ("X-SS-Connect-Data", l.connect_data.to_string()),
                    ], ""),
                    _ => response(404, "NOT FOUND", &cseq, &[], ""),
                }
            }
            ("ANNOUNCE", Some(_)) => match parse_announce(&req.body) {
                Ok(cfg) => {
                    tracing::info!(
                        "ANNOUNCE: {}x{}@{} codec={} {} kbps packet={} slices={} refs={} csc={} range={} audio {}ch enc={:#x} ml={:#x}",
                        cfg.width, cfg.height, cfg.fps,
                        ["H.264", "HEVC", "AV1"].get(cfg.video_format as usize).unwrap_or(&"?"),
                        cfg.bitrate_kbps, cfg.packet_size, cfg.slices_per_frame, cfg.num_ref_frames,
                        cfg.encoder_csc_mode, cfg.dynamic_range, cfg.audio_channels,
                        cfg.encryption_enabled, cfg.ml_feature_flags
                    );
                    *self.state.announced.lock().unwrap() = Some(cfg);
                    response(200, "OK", &cseq, &[], "")
                }
                Err(e) => {
                    tracing::warn!("ANNOUNCE rejected: {e}");
                    response(400, "BAD REQUEST", &cseq, &[], "")
                }
            },
            ("PLAY", Some(_)) => {
                *self.state.played.lock().unwrap() = true;
                tracing::info!("RTSP handshake complete (PLAY)");
                response(200, "OK", &cseq, &[], "")
            }
            _ => response(404, "NOT FOUND", &cseq, &[], ""),
        };
        s.write_all(&out).await?;
        s.shutdown().await?;
        Ok(())
    }
}

pub async fn serve_rtsp(listener: TcpListener, srv: Arc<RtspServer>) -> Result<()> {
    tracing::info!("RTSP  listening on {}", listener.local_addr()?);
    loop {
        let (s, peer) = listener.accept().await?;
        let srv = srv.clone();
        tokio::spawn(async move {
            if let Err(e) = srv.handle_conn(s, peer).await {
                tracing::warn!("RTSP connection from {peer}: {e}");
            }
        });
    }
}

/// Listens for the client's UDP pings (20 bytes: 16-char payload + BE u32 seq, or legacy "PING")
/// and records the sender as the media peer.
pub async fn serve_pings(sock: Arc<UdpSocket>, launch: SharedSession, state: Arc<StreamState>, video: bool) -> Result<()> {
    let name = if video { "video" } else { "audio" };
    tracing::info!("UDP {name} ping listener on {}", sock.local_addr()?);
    let mut buf = [0u8; 2048];
    loop {
        let (n, from) = sock.recv_from(&mut buf).await?;
        let expected = launch.lock().unwrap().as_ref().map(|l| l.ping_payload.clone());
        let ok = match (&expected, n) {
            (Some(p), n) if n >= 16 => &buf[..16] == p.as_bytes(),
            (Some(_), 4) => &buf[..4] == b"PING",
            _ => false,
        };
        if !ok {
            continue;
        }
        let slot = if video { &state.video_peer } else { &state.audio_peer };
        let mut s = slot.lock().unwrap();
        if *s != Some(from) {
            tracing::info!("{name} peer is {from}");
            *s = Some(from);
        }
    }
}
