//! Starts/stops the video pipeline once RTSP (PLAY), the control stream and the client's
//! video ping are all in place, and sends packetized frames to the client.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use aside_media::{gpu, Codec, EncodedFrame, VideoParams, VideoPipeline};
use aside_proto::control::{ControlEvent, ControlServer};
use aside_proto::ipc::SessionEvent;
use aside_proto::rtsp::{StreamConfig, StreamState};
use aside_proto::session::SharedSession;
use aside_proto::video::Packetizer;
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use crate::input::Msg;

const FEC_PERCENTAGE: u32 = 20;

/// Runs one streaming session until the client disconnects or `shutdown` fires.
/// Returns the reason the session ended.
pub async fn run(
    launch: SharedSession,
    state: Arc<StreamState>,
    video_sock: Arc<UdpSocket>,
    control_bind: SocketAddr,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    input_opts: aside_proto::ipc::InputOptions,
    mut input_updates: tokio::sync::mpsc::UnboundedReceiver<aside_proto::ipc::InputOptions>,
    emit: impl Fn(SessionEvent),
) -> anyhow::Result<String> {
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<ControlEvent>();
    let control = ControlServer::start(control_bind, launch.clone(), move |e| {
        let _ = ev_tx.send(e);
    })?;

    let input = crate::input::InputThread::start(input_opts);
    let mut control_up = false;
    let mut active: Option<(VideoPipeline, std::thread::JoinHandle<()>)> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            Some(o) = input_updates.recv() => {
                let _ = input.tx.send(crate::input::Msg::Options(o));
                continue;
            }
            _ = shutdown.changed() => {
                // Graceful end: tell the client (0x0109), give ENet a moment to deliver it.
                control.terminate();
                tokio::time::sleep(Duration::from_millis(300)).await;
                let _ = input.tx.send(Msg::Reset);
                if let Some((p, _t)) = active.take() { drop(p); }
                return Ok("stopped by daemon".into());
            }
            ev = ev_rx.recv() => match ev {
                Some(ControlEvent::Connected(a)) => {
                    tracing::info!("control up ({a})");
                    control_up = true;
                    emit(SessionEvent::ControlConnected { peer: a.to_string() });
                }
                Some(ControlEvent::IdrRequest) => if let Some((p, _)) = &active { p.request_idr(); },
                Some(ControlEvent::Input(p)) => { let _ = input.tx.send(Msg::Packet(p)); }
                Some(ControlEvent::Disconnected) | None => {
                    let _ = input.tx.send(Msg::Reset);
                    if let Some((p, _t)) = active.take() { drop(p); }
                    tracing::info!("client disconnected");
                    return Ok("client disconnected".into());
                }
            },
            _ = tick.tick() => {
                let has_launch = launch.lock().unwrap().is_some();
                if !has_launch {
                    if let Some((p, _t)) = active.take() { drop(p); tracing::info!("stream stopped (session cancelled)"); }
                    continue;
                }
                if active.is_none() && control_up && *state.played.lock().unwrap() {
                    let peer = *state.video_peer.lock().unwrap();
                    let cfg = state.announced.lock().unwrap().clone();
                    if let (Some(peer), Some(cfg)) = (peer, cfg) {
                        match start(&cfg, peer, video_sock.clone()) {
                            Ok(a) => {
                                let _ = input.tx.send(Msg::Geometry(a.0.geometry));
                                emit(SessionEvent::Streaming { description: a.0.description.clone() });
                                active = Some(a);
                            }
                            Err(e) => tracing::error!("failed to start video: {e:#}"),
                        }
                    }
                }
            }
        }
    }
}

fn start(cfg: &StreamConfig, peer: SocketAddr, sock: Arc<UdpSocket>) -> anyhow::Result<(VideoPipeline, std::thread::JoinHandle<()>)> {
    let codec = match cfg.video_format {
        0 => Codec::H264,
        1 => Codec::Hevc,
        2 => Codec::Av1,
        f => anyhow::bail!("unsupported video format {f}"),
    };
    let monitor = std::env::var("ASIDE_MONITOR").ok().or_else(|| gpu::display_by_adapter_string("Virtual Display Driver"));
    let params = VideoParams {
        monitor,
        width: cfg.width,
        height: cfg.height,
        fps: cfg.fps,
        bitrate_kbps: cfg.bitrate_kbps,
        codec,
        full_range: cfg.encoder_csc_mode & 1 == 1,
        ten_bit: false,
        hdr: None,
    };
    let (tx, mut rx) = mpsc::unbounded_channel::<EncodedFrame>();
    let pipeline = VideoPipeline::start(params, move |f| {
        let _ = tx.send(f);
    })?;
    tracing::info!("streaming to {peer}: {}", pipeline.description);

    let mut pk = Packetizer::new(cfg.packet_size, FEC_PERCENTAGE, cfg.min_required_fec_packets);
    let epoch = gpu::now_100ns();
    // Pacing rate (like Sunshine: a frame is spread out instead of sent as one burst, which
    // overflows Wi-Fi / client buffers at high bitrates). ASIDE_PACE_MBPS overrides.
    let pace_mbps: f64 = std::env::var("ASIDE_PACE_MBPS").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_PACE_MBPS);
    {
        // Bigger send buffer so a paced frame never stalls on the socket.
        let s = socket2::SockRef::from(&*sock);
        let _ = s.set_send_buffer_size(SEND_BUFFER);
        tracing::info!("video send buffer {} KB, pacing {pace_mbps} Mbps", s.send_buffer_size().unwrap_or(0) / 1024);
    }
    // Packetize + send on a dedicated thread (CPU work and timing stay off the async runtime).
    let sender = std::thread::Builder::new().name("aside-video-send".into()).spawn(move || {
        let s = socket2::SockRef::from(&*sock);
        let dest = socket2::SockAddr::from(peer);
        let (mut frames, mut bytes, mut last_log) = (0u64, 0u64, Instant::now());
        let (mut worst_send_ms, mut keyframes, mut max_kb) = (0f64, 0u32, 0usize);
        while let Some(f) = rx.blocking_recv() {
            let now = gpu::now_100ns();
            let base = if f.captured_at > 0 { f.captured_at } else { now };
            let ts = ((base - epoch).max(0) as i128 * 9 / 1000) as u32;
            let latency = ((now - base).max(0) / 1000).min(u16::MAX as i64) as u16;
            let pkts = pk.packetize(&f.data, f.keyframe, ts, latency);
            let t = Instant::now();
            bytes += send_paced(&s, &dest, &pkts, pace_mbps) as u64;
            worst_send_ms = worst_send_ms.max(t.elapsed().as_secs_f64() * 1000.0);
            frames += 1;
            max_kb = max_kb.max(f.data.len() / 1024);
            // Diagnostics for the high-bitrate stall: frames that span several FEC blocks.
            let blocks = pkts.last().map(|p| (p[27] >> 6) as usize + 1).unwrap_or(1);
            if blocks > 1 {
                tracing::info!("multi-block frame: {:?} key={} {} KB, {} packets, {blocks} FEC blocks", f.kind, f.keyframe, f.data.len() / 1024, pkts.len());
            }
            if f.keyframe {
                keyframes += 1;
                tracing::info!("keyframe: {} KB, {} packets", f.data.len() / 1024, pkts.len());
            }
            if last_log.elapsed() >= Duration::from_secs(5) {
                let secs = last_log.elapsed().as_secs_f64();
                tracing::info!(
                    "video: {:.1} fps, {:.1} Mbps on the wire, {keyframes} keyframe(s), slowest frame send {worst_send_ms:.1} ms, largest frame {max_kb} KB",
                    frames as f64 / secs,
                    bytes as f64 * 8.0 / secs / 1e6
                );
                (frames, bytes, last_log, worst_send_ms, keyframes, max_kb) = (0, 0, Instant::now(), 0.0, 0, 0);
            }
        }
    })?;
    Ok((pipeline, sender))
}

pub const DEFAULT_PACE_MBPS: f64 = 800.0;
pub const SEND_BUFFER: usize = 4 * 1024 * 1024;
/// Packets sent back-to-back before checking the pace (~45 KB).
const PACE_BATCH: usize = 32;

/// Sends one frame's datagrams, spreading them so the average rate stays at `mbps`.
/// Returns the number of bytes sent.
pub fn send_paced(s: &socket2::SockRef, dest: &socket2::SockAddr, pkts: &[Vec<u8>], mbps: f64) -> usize {
    let start = Instant::now();
    let bytes_per_sec = mbps * 1e6 / 8.0;
    let mut sent = 0usize;
    for batch in pkts.chunks(PACE_BATCH) {
        for p in batch {
            loop {
                match s.send_to(p, dest) {
                    Ok(_) => break,
                    // The socket is non-blocking (shared with tokio): wait for buffer space.
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::yield_now(),
                    Err(e) => {
                        tracing::warn!("video send: {e}");
                        break;
                    }
                }
            }
            sent += p.len();
        }
        let due = Duration::from_secs_f64(sent as f64 / bytes_per_sec);
        loop {
            let el = start.elapsed();
            if el >= due {
                break;
            }
            if due - el > Duration::from_micros(1500) {
                std::thread::sleep(Duration::from_millis(1));
            } else {
                std::hint::spin_loop();
            }
        }
    }
    sent
}
