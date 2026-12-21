//! Aside protocol v1 session (docs/protocol-v1.md §5): encrypted video over UDP to the tablet,
//! feedback (keep-alive, keyframe requests) back from it, stream changes without reconnecting.

use std::net::{SocketAddr, UdpSocket};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use aside_media::encode::Hdr10;
use aside_media::{gpu, Codec, EncodedFrame, VideoParams, VideoPipeline};
use aside_proto::ipc::{AsideStart, InputOptions, SessionEvent};
use aside_proto::v1::media::{self, Cipher, Packetizer};
use aside_proto::v1::msg::{HdrInfo, StartRequest, StreamChange, StreamInfo};
use base64::Engine;
use tokio::sync::mpsc;

use crate::stream::{send_paced, SEND_BUFFER};

/// Measured on the test router with 1408-byte datagrams: 300 Mbit/s stayed loss-free at 100 Mbit/s
/// streams where 800 (the Moonlight path's value) lost frames again (2026-12-03).
const ASIDE_PACE_MBPS: f64 = 300.0;
/// Pace while catching up on a backlog, relative to the normal pace. Not unpaced: 2 Gbit/s
/// catch-up bursts overflowed the access point's queue (burst loss, 2026-12-03).
const CATCH_UP_FACTOR: f64 = 1.5;

/// Pacing rate for a stream bitrate: 300 Mbit/s, or 1.5x the bitrate when that's higher.
fn pace_for(bitrate_kbps: u32) -> f64 {
    (bitrate_kbps as f64 / 1000.0 * 1.5).clamp(ASIDE_PACE_MBPS, 1000.0)
}

/// Preferred session UDP port; any free port if taken. `ASIDE_UDP_PORT` overrides. (Not the
/// GameStream port 47998: Aside stays off 47984-48010 to coexist with Sunshine; using it also
/// made no difference to the burst loss on our test router, 2026-12-03.)
const UDP_PORT: u16 = 47160;
/// No feedback from the tablet for this long ends the session. The tablet itself reconnects
/// after 10 s without video and gives up after 40 s; this only cleans up after it.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(45);
/// No first keep-alive within this long: the tablet can't reach our UDP port.
const FIRST_CONTACT_TIMEOUT: Duration = Duration::from_secs(15);
/// Heartbeat while no frames are sent (design §5.3).
const HEARTBEAT: Duration = Duration::from_millis(100);

/// Where video goes: set by the first valid feedback packet (its source address).
type Dest = Arc<Mutex<Option<SocketAddr>>>;

/// Frame number held in each long-term reference slot (since the last keyframe).
type Slots = Arc<Mutex<[Option<u32>; aside_media::encode::LTR_SLOTS as usize]>>;

/// The newest long-term reference the tablet has (frame number <= its `last_good`).
fn recovery_slot(slots: &Slots, last_good: u32) -> Option<(u8, u32)> {
    slots.lock().unwrap().iter().enumerate().filter_map(|(i, f)| f.filter(|&f| f <= last_good).map(|f| (i as u8, f))).max_by_key(|&(_, f)| f)
}

struct Video {
    pipeline: VideoPipeline,
    sender: JoinHandle<Packetizer>,
    info: StreamInfo,
    /// Current bitrate (the sender paces for it).
    kbps: Arc<std::sync::atomic::AtomicU32>,
}

/// Encoding parameters for a request: the virtual display scaled (aspect kept) into the
/// tablet's receive cap, frame rate capped by the display's refresh rate.
fn plan(req: &StartRequest, monitor: Option<&str>) -> Result<(VideoParams, &'static str)> {
    let (codec, name) = req
        .codecs
        .iter()
        .find_map(|c| match c.as_str() {
            "hevc" => Some((Codec::Hevc, "hevc")),
            "h264" => Some((Codec::H264, "h264")),
            _ => None,
        })
        .context("no common codec (host encodes hevc, h264)")?;
    // Turn the virtual display first (tablet rotated, design §9.5): the mode read below is then
    // the rotated one, and so is the capture.
    if let (Some(m), Some(o)) = (monitor, req.orientation) {
        match gpu::set_orientation(m, o) {
            Ok(true) => {
                tracing::info!("virtual display rotated to {o} degrees");
                std::thread::sleep(std::time::Duration::from_millis(300));
            }
            Ok(false) => {}
            Err(e) => tracing::warn!("{e:#}"),
        }
    }
    let (vw, vh, vhz) = monitor.and_then(gpu::display_mode).unwrap_or((req.width, req.height, req.fps));
    let scale = (req.width as f64 / vw as f64).min(req.height as f64 / vh as f64).min(1.0);
    let even = |x: f64| ((x as u32) & !1).max(2);
    let fps = if vhz > 1 { req.fps.min(vhz) } else { req.fps }.max(1);
    let params = VideoParams {
        monitor: monitor.map(str::to_string),
        width: even(vw as f64 * scale),
        height: even(vh as f64 * scale),
        fps,
        // The set bitrate includes FEC (protocol §5.5): the encoder gets the rest.
        bitrate_kbps: media::encoder_kbps(req.bitrate_kbps),
        codec,
        full_range: false,
        ten_bit: req.ten_bit,
        hdr: if codec == Codec::Hevc && req.hdr.is_some() { monitor.and_then(hdr10_for) } else { None },
    };
    Ok((params, name))
}

/// HDR10 metadata when Windows HDR is on for the display (M5.1): its colour volume from the EDID.
fn hdr10_for(monitor: &str) -> Option<Hdr10> {
    if gpu::hdr_state(monitor) != Some((true, true)) {
        return None;
    }
    let c = gpu::display_color(monitor);
    let max = c.map(|c| c.max_nits).filter(|&n| n > 0.0).unwrap_or(1000.0);
    let min = c.map(|c| c.min_nits).unwrap_or(0.0);
    let fall = c.map(|c| c.max_full_frame_nits).filter(|&n| n > 0.0).unwrap_or(max);
    // Without a valid gamut from the EDID: Display P3, D65.
    let primaries = c.map(|c| c.primaries).filter(|p| p.iter().all(|xy| xy[0] > 0.0 && xy[1] > 0.0)).unwrap_or([[0.68, 0.32], [0.265, 0.69], [0.15, 0.06], [0.3127, 0.329]]);
    Some(Hdr10 { max_nits: max.round() as u32, min_nits_x10000: (min * 10000.0).round() as u32, max_cll: max.round() as u32, max_fall: fall.round() as u32, primaries })
}

fn start_video(
    req: &StartRequest,
    monitor: Option<&str>,
    sock: &Arc<UdpSocket>,
    dest: &Dest,
    slots: &Slots,
    mut pk: Packetizer,
    key_b64: &str,
    port: u16,
    input_port: u16,
) -> Result<Video> {
    let (params, codec) = plan(req, monitor)?;
    let (tx, rx) = std::sync::mpsc::channel::<EncodedFrame>();
    let pipeline = VideoPipeline::start(params.clone(), move |f| {
        let _ = tx.send(f);
    })?;
    tracing::info!("aside stream (epoch {}): {}; pacing {} Mbps", pk.epoch, pipeline.description, std::env::var("ASIDE_PACE_MBPS").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or_else(|| pace_for(req.bitrate_kbps)));
    let info = StreamInfo {
        width: params.width,
        height: params.height,
        fps: params.fps,
        bitrate_kbps: req.bitrate_kbps,
        codec: codec.into(),
        udp_port: port,
        input_port,
        key: key_b64.into(),
        epoch: pk.epoch,
        bit_depth: if (params.ten_bit || params.hdr.is_some()) && params.codec == Codec::Hevc { 10 } else { 8 },
        full_range: params.full_range && params.hdr.is_none(),
        hdr: params.hdr.map(|m| HdrInfo { max_nits: m.max_nits, min_nits: m.min_nits_x10000 as f32 / 10000.0, max_cll: m.max_cll, max_fall: m.max_fall }),
        resume: String::new(),
    };
    // A new stream must open with a keyframe (the pipeline's first frame is one anyway).
    pipeline.request_idr();

    let (sock, dest, slots) = (sock.clone(), dest.clone(), slots.clone());
    // Each frame goes out at this rate rather than as one burst: the access point's queue for a
    // Wi-Fi client is small, and a 50-100 KB frame arriving at 800 Mbit/s over Ethernet
    // overflows it (whole runs of packets lost; seen on the tablet as burst loss). 300 Mbit/s
    // still sends a 90 KB frame in 2.4 ms, well inside a 144 Hz frame.
    // High bitrates need a faster pace than that: 1.5x the stream rate (room for FEC), up to
    // 1 Gbit/s. Not more: 2.5x (500 Mbit/s bursts at 200 Mbit/s) brought the burst loss back.
    let fixed_pace: Option<f64> = std::env::var("ASIDE_PACE_MBPS").ok().and_then(|v| v.parse().ok());
    let kbps = Arc::new(std::sync::atomic::AtomicU32::new(req.bitrate_kbps));
    let sender_kbps = kbps.clone();
    let sender = std::thread::Builder::new().name("aside-video-send".into()).spawn(move || {
        let s = socket2::SockRef::from(&*sock);
        let (mut frames, mut bytes, mut last_log) = (0u64, 0u64, Instant::now());
        let mut last_info_log = Instant::now();
        // Where the host latency goes (sums in 100 ns units, new-content frames only):
        // capture -> encoder input (pacing + colour conversion), encoding, encoder -> sent.
        let (mut t_queue, mut t_enc, mut t_send, mut t_n) = (0i64, 0i64, 0i64, 0i64);
        let mut last_sent = Instant::now();
        let frame_ms = 1000.0 / params.fps.max(1) as f64;
        let mut last_behind_log = Instant::now() - Duration::from_secs(10);
        loop {
            match rx.recv_timeout(HEARTBEAT) {
                Ok(f) => {
                    let now = gpu::now_100ns();
                    let base = if f.captured_at > 0 { f.captured_at } else { now };
                    let latency = ((now - base).max(0) / 1000).min(u16::MAX as i64) as u16;
                    let Some(to) = *dest.lock().unwrap() else {
                        // Not sent: the tablet won't have this frame, so its slot is unusable.
                        if let Some(sl) = f.ltr_slot {
                            slots.lock().unwrap()[sl as usize] = None;
                        }
                        continue;
                    };
                    let pkts = pk.packetize(&f.data, f.keyframe, f.recovery, latency);
                    {
                        let number = pk.last_frame();
                        let mut sl = slots.lock().unwrap();
                        if f.keyframe {
                            // A keyframe empties the decoder's reference buffers.
                            *sl = Default::default();
                        }
                        if let Some(i) = f.ltr_slot {
                            sl[i as usize] = Some(number);
                        }
                        if f.recovery {
                            tracing::info!("recovery frame {number} sent ({} KB)", f.data.len() / 1024);
                        }
                    }
                    if f.kind == aside_media::FrameKind::New && f.captured_at > 0 && f.fed_at > 0 {
                        t_queue += f.fed_at - f.captured_at;
                        t_enc += f.encoded_at - f.fed_at;
                        t_send += now - f.encoded_at;
                        t_n += 1;
                    }
                    // Behind (this frame already waited more than a frame interval, e.g. the
                    // encoder overshot the bitrate for a while): send at full speed until we're
                    // on time again. Pacing only helps while there is no backlog; a growing
                    // queue here once added 600 ms of latency.
                    // The bitrate may change while running (M4.3): pace for the current one.
                    let pace = fixed_pace.unwrap_or_else(|| pace_for(sender_kbps.load(std::sync::atomic::Ordering::Relaxed)));
                    let waited_ms = (gpu::now_100ns() - f.encoded_at) as f64 / 10_000.0;
                    let behind = waited_ms > frame_ms;
                    if behind && last_behind_log.elapsed() >= Duration::from_secs(5) {
                        tracing::info!("sender {waited_ms:.0} ms behind, catching up at {:.0} Mbps", pace * CATCH_UP_FACTOR);
                        last_behind_log = Instant::now();
                    }
                    bytes += send_paced(&s, &socket2::SockAddr::from(to), &pkts, if behind { pace * CATCH_UP_FACTOR } else { pace }) as u64;
                    frames += 1;
                    last_sent = Instant::now();
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                // Pipeline stopped: hand the packetizer back (frame numbers continue).
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return pk,
            }
            if last_sent.elapsed() >= HEARTBEAT {
                if let Some(to) = *dest.lock().unwrap() {
                    let _ = s.send_to(&pk.heartbeat(), &socket2::SockAddr::from(to));
                }
                last_sent = Instant::now();
            }
            if last_log.elapsed() >= Duration::from_secs(5) {
                let secs = last_log.elapsed().as_secs_f64();
                let fps = frames as f64 / secs;
                let mbps = bytes as f64 * 8.0 / secs / 1e6;
                let ms = |t: i64| if t_n > 0 { t as f64 / t_n as f64 / 10_000.0 } else { 0.0 };
                if last_info_log.elapsed() >= Duration::from_secs(60) {
                    tracing::info!(
                        "video: {:.1} fps, {:.1} Mbps; latency capture->encoder {:.1} ms, encode {:.1} ms, ->send {:.1} ms",
                        fps,
                        mbps,
                        ms(t_queue),
                        ms(t_enc),
                        ms(t_send)
                    );
                    last_info_log = Instant::now();
                } else {
                    tracing::debug!(
                        "video: {:.1} fps, {:.1} Mbps; latency capture->encoder {:.1} ms, encode {:.1} ms, ->send {:.1} ms",
                        fps,
                        mbps,
                        ms(t_queue),
                        ms(t_enc),
                        ms(t_send)
                    );
                }
                (frames, bytes, last_log) = (0, 0, Instant::now());
                (t_queue, t_enc, t_send, t_n) = (0, 0, 0, 0);
            }
        }
    })?;
    Ok(Video { pipeline, sender, info, kbps })
}

/// Probe burst (M4.3): `ms` of padding packets at `kbps` to the tablet, which measures what
/// gets through.
fn send_probe(sock: &UdpSocket, to: SocketAddr, cipher: &Cipher, epoch: u16, kbps: u32, ms: u32) {
    let mbps = (kbps / 1000).clamp(10, 1000);
    const SIZE: usize = 1200;
    let ms = ms.clamp(10, 400) as usize;
    let count = (mbps as usize * 1000 / 8 * ms / SIZE).max(20) as u32;
    let pkts: Vec<Vec<u8>> = (0..count).map(|i| media::probe(cipher, epoch, i, count, mbps as u16, SIZE)).collect();
    let t = Instant::now();
    let s = socket2::SockRef::from(sock);
    let sent = crate::stream::send_paced(&s, &socket2::SockAddr::from(to), &pkts, mbps as f64);
    tracing::info!("probe: {count} packets, {} KB at {mbps} Mbps in {} ms", sent / 1024, t.elapsed().as_millis());
}

/// An input datagram: drop duplicates (critical batches arrive twice), split the batch of
/// length-prefixed input packets and hand them to the input thread.
fn deliver_input(seen: &mut std::collections::VecDeque<u32>, tx: &std::sync::mpsc::Sender<crate::input::Msg>, fb: media::Feedback) {
    if seen.contains(&fb.seq) {
        return;
    }
    if seen.len() == 256 {
        seen.pop_front();
    }
    seen.push_back(fb.seq);
    let mut rest = &fb.body[..];
    while rest.len() >= 8 {
        let n = 4 + u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        if n > rest.len() {
            break;
        }
        let _ = tx.send(crate::input::Msg::Packet(rest[..n].to_vec()));
        rest = &rest[n..];
    }
}

fn stop_video(v: Video) -> Packetizer {
    drop(v.pipeline);
    v.sender.join().expect("video sender panicked")
}

pub async fn run(
    start: AsideStart,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
    mut changes: mpsc::UnboundedReceiver<StreamChange>,
    mut input_updates: mpsc::UnboundedReceiver<InputOptions>,
    emit: impl Fn(SessionEvent),
) -> Result<String> {
    let key: [u8; 16] = base64::engine::general_purpose::STANDARD
        .decode(&start.key)
        .ok()
        .and_then(|k| k.try_into().ok())
        .context("bad session key")?;
    let cipher = Cipher::new(&key);
    let req = start.request.clone();
    tracing::info!(
        "aside session for {}: cap {}x{}@{}, {} kbps, codecs {:?}",
        start.client, req.width, req.height, req.fps, req.bitrate_kbps, req.codecs
    );

    let port_pref = std::env::var("ASIDE_UDP_PORT").ok().and_then(|v| v.parse().ok()).unwrap_or(UDP_PORT);
    let std_sock = UdpSocket::bind(SocketAddr::new(start.bind, port_pref)).or_else(|_| UdpSocket::bind(SocketAddr::new(start.bind, 0)))?;
    let port = std_sock.local_addr()?.port();
    let _ = socket2::SockRef::from(&std_sock).set_send_buffer_size(SEND_BUFFER);
    std_sock.set_nonblocking(true)?;
    let sock = Arc::new(std_sock.try_clone()?);
    let recv = tokio::net::UdpSocket::from_std(std_sock)?;
    // Input has its own socket (Moonlight keeps it off the video socket too).
    let input_sock = match tokio::net::UdpSocket::bind(SocketAddr::new(start.bind, port.wrapping_add(1))).await {
        Ok(s) => s,
        Err(_) => tokio::net::UdpSocket::bind(SocketAddr::new(start.bind, 0)).await?,
    };
    let input_port = input_sock.local_addr()?.port();
    let mut ibuf = vec![0u8; 2048];
    // Until the tablet's first keep-alive arrives, send nothing (its address isn't confirmed).
    let dest: Dest = Arc::new(Mutex::new(None));

    let monitor = std::env::var("ASIDE_MONITOR").ok().or_else(|| gpu::display_by_adapter_string("Virtual Display Driver"));
    if monitor.is_none() {
        bail!("virtual display not found");
    }
    let mode = monitor.as_deref().and_then(gpu::display_mode);
    // Windows HDR on the virtual display; only followed when the tablet can show HDR.
    let hdr_on = || if req.hdr.is_some() { monitor.as_deref().and_then(gpu::hdr_state).map(|s| s.1) } else { None };
    let hdr_was = hdr_on();
    let slots: Slots = Arc::default();
    let mut video = Some(start_video(&req, monitor.as_deref(), &sock, &dest, &slots, Packetizer::new(cipher.clone(), start.epoch), &start.key, port, input_port)?);
    video.as_ref().unwrap().pipeline.set_cursor(!start.input.hide_cursor);
    // While the tablet draws the cursor, tell it what the PC's looks like.
    let (cursor_tx, mut cursor_rx) = mpsc::unbounded_channel();
    let cursor = crate::cursor::CursorWatch::start(start.input.hide_cursor, cursor_tx);
    // While the tablet's input-method page is open: focus and caret for its mirror buffer.
    let (ime_tx, mut ime_rx) = mpsc::unbounded_channel();
    let ime = crate::ime::ImeWatch::start(start.input.ime, ime_tx);
    ime.set_geometry(video.as_ref().unwrap().pipeline.geometry);
    // Touch / pen / keyboard from the tablet -> Windows input on the virtual display.
    let input = crate::input::InputThread::start(start.input.clone());
    let _ = input.tx.send(crate::input::Msg::Geometry(video.as_ref().unwrap().pipeline.geometry));
    // Input datagrams arrive twice; recently seen sequence numbers.
    let mut seen_input: std::collections::VecDeque<u32> = std::collections::VecDeque::with_capacity(256);
    emit(SessionEvent::AsideStarted(video.as_ref().unwrap().info.clone()));
    emit(SessionEvent::Streaming { description: video.as_ref().unwrap().pipeline.description.clone() });

    // DSCP marking of the video flow (set up once the tablet's address is known).
    let mut _qos: Option<crate::qos::QosFlow> = None;
    let begun = Instant::now();
    let mut last_feedback: Option<Instant> = None;
    let mut buf = vec![0u8; 2048];
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    // Nonce counter for pongs (one key per process).
    let mut pong_seq = 0u32;
    // Startup probe (M4.3): asked for in the request; runs once, before the first frame.
    let mut probe_pending = req.probe_kbps.filter(|k| *k > 0);
    let mut probing = false;
    let (probe_done_tx, mut probe_done_rx) = mpsc::unbounded_channel::<()>();

    loop {
        tokio::select! {
            _ = shutdown.changed() => {
                // Let go of anything the tablet was holding (keys, pen, touches).
                let _ = input.tx.send(crate::input::Msg::Reset);
                if let Some(v) = video.take() { stop_video(v); }
                return Ok("stopped by daemon".into());
            }
            // Bitrate changes go to the running encoder (M4.3); other stream changes start a new
            // session process (see the daemon).
            Some(c) = changes.recv() => {
                // Recovery probe (M4.3): a burst alongside the video, to the tablet.
                if let (true, Some(kbps), Some(v), Some(to)) = (c.probe_only(), c.probe_kbps, video.as_ref(), *dest.lock().unwrap()) {
                    let ms = c.probe_ms.unwrap_or(400);
                    if !probing {
                        let (sock, cipher, epoch) = (sock.clone(), cipher.clone(), v.info.epoch);
                        std::thread::spawn(move || send_probe(&sock, to, &cipher, epoch, kbps, ms));
                    }
                }
                if let (true, Some(kbps), Some(v)) = (c.bitrate_only(), c.bitrate_kbps, video.as_mut()) {
                    tracing::info!("bitrate {} -> {kbps} kbps{}", v.info.bitrate_kbps, c.reason.as_deref().map(|r| format!(" (tablet: {r})")).unwrap_or_default());
                    v.pipeline.set_bitrate(media::encoder_kbps(kbps));
                    v.kbps.store(kbps, std::sync::atomic::Ordering::Relaxed);
                    v.info.bitrate_kbps = kbps;
                    emit(SessionEvent::AsideBitrate { kbps });
                }
            }
            Some(()) = probe_done_rx.recv() => {
                probing = false;
                tracing::info!("sending video to the tablet after the probe");
                if let Some(v) = &video { v.pipeline.request_idr(); }
            }
            Some(c) = cursor_rx.recv() => emit(SessionEvent::Cursor(c)),
            Some(s) = ime_rx.recv() => emit(SessionEvent::Ime(s)),
            Some(o) = input_updates.recv() => {
                if let Some(v) = &video { v.pipeline.set_cursor(!o.hide_cursor); }
                cursor.set_active(o.hide_cursor);
                ime.set_active(o.ime);
                let _ = input.tx.send(crate::input::Msg::Options(o));
            }
            r = input_sock.recv_from(&mut ibuf) => {
                let Ok((n, _)) = r else { continue };
                if let Some(fb) = media::parse_feedback(&cipher, &mut ibuf[..n]) {
                    if fb.kind == media::KIND_INPUT {
                        deliver_input(&mut seen_input, &input.tx, fb);
                    }
                }
            }
            r = recv.recv_from(&mut buf) => {
                let Ok((n, from)) = r else { continue };
                let Some(fb) = media::parse_feedback(&cipher, &mut buf[..n]) else {
                    tracing::debug!("dropped bad feedback packet from {from}");
                    continue;
                };
                last_feedback = Some(Instant::now());
                // Input may come from another socket on the tablet: it must not redirect the video
                // (that sent every other frame to the tablet's input socket, 2026-12-03).
                if fb.kind == media::KIND_INPUT {
                    deliver_input(&mut seen_input, &input.tx, fb);
                    continue;
                }
                if probing {
                    continue;
                }
                if let (Some(kbps), Some(v)) = (probe_pending.take(), &video) {
                    // Burst first, video after: the tablet measures what gets through.
                    probing = true;
                    let (sock, dest, cipher, epoch, done) = (sock.clone(), dest.clone(), cipher.clone(), v.info.epoch, probe_done_tx.clone());
                    std::thread::spawn(move || {
                        send_probe(&sock, from, &cipher, epoch, kbps, 400);
                        *dest.lock().unwrap() = Some(from);
                        let _ = done.send(());
                    });
                    continue;
                }
                let mut d = dest.lock().unwrap();
                if *d != Some(from) {
                    tracing::info!("sending video to {from}");
                    *d = Some(from);
                    _qos = None; // the old flow goes first
                    // DSCP marking is off by default: with it, the access point put video in the
                    // Wi-Fi video queue and the burst loss that pacing had fixed came back
                    // (2026-12-03). ASIDE_QOS=1 turns it on.
                    if std::env::var("ASIDE_QOS").is_ok_and(|v| v == "1") {
                        _qos = crate::qos::QosFlow::new(&sock, from);
                    }
                    // Whatever was sent before went nowhere: start the picture over.
                    if let Some(v) = &video { v.pipeline.request_idr(); }
                }
                drop(d);
                match fb.kind {
                    // Round-trip probe (M4.3): answer at once, through the video socket.
                    media::KIND_PING => {
                        if let Some(v) = &video {
                            pong_seq = pong_seq.wrapping_add(1);
                            let _ = sock.send_to(&media::pong(&cipher, v.info.epoch, pong_seq, fb.last_good), from);
                        }
                    }
                    media::KIND_IDR_REQUEST => {
                        tracing::info!("tablet asked for a keyframe");
                        if let Some(v) = &video { v.pipeline.request_idr(); }
                    }
                    // Lost frames: continue from a long-term reference the tablet has, which
                    // costs one ordinary frame instead of a keyframe.
                    media::KIND_RECOVER => if let Some(v) = &video {
                        // Frames after `last_good` never reached the tablet's decoder (it drops
                        // everything until it's back in sync), so references they set are gone.
                        for f in slots.lock().unwrap().iter_mut() {
                            if f.is_some_and(|f| f > fb.last_good) {
                                *f = None;
                            }
                        }
                        match recovery_slot(&slots, fb.last_good).filter(|_| v.pipeline.ltr) {
                            Some((slot, frame)) => {
                                tracing::info!("tablet lost frames after {}: recovering from long-term frame {frame}", fb.last_good);
                                v.pipeline.request_recovery(slot);
                            }
                            None => {
                                tracing::info!("tablet lost frames after {}: no long-term frame to use, keyframe", fb.last_good);
                                v.pipeline.request_idr();
                            }
                        }
                    },
                    _ => {}
                }
            }
            _ = tick.tick() => {
                match last_feedback {
                    Some(t) if t.elapsed() > CLIENT_TIMEOUT => {
                        if let Some(v) = video.take() { stop_video(v); }
                        return Ok("tablet stopped responding".into());
                    }
                    None if begun.elapsed() > FIRST_CONTACT_TIMEOUT => {
                        if let Some(v) = video.take() { stop_video(v); }
                        return Ok("no video connection from the tablet (UDP blocked?)".into());
                    }
                    _ => {}
                }
                // Resolution / refresh rate changed in Windows settings: follow it.
                let now = monitor.as_deref().and_then(gpu::display_mode);
                if now.is_some() && now != mode {
                    tracing::info!("virtual display mode changed: {mode:?} -> {now:?}");
                    if let Some(v) = video.take() { stop_video(v); }
                    emit(SessionEvent::AsideRestart { reason: "display mode changed".into() });
                    return Ok("display mode changed".into());
                }
                // Windows HDR switched on or off: restart in the other colour mode (M5.1).
                let hdr_now = hdr_on();
                if hdr_now.is_some() && hdr_now != hdr_was {
                    tracing::info!("virtual display HDR {:?} -> {:?}", hdr_was, hdr_now);
                    if let Some(v) = video.take() { stop_video(v); }
                    emit(SessionEvent::AsideRestart { reason: "HDR switched".into() });
                    return Ok("HDR switched".into());
                }
            }
        }
    }
}
