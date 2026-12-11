//! One streaming session (docs/protocol-v1.md §5): `start` over the control connection, video
//! over UDP -> reassembly + FEC -> decoder. Keep-alives and keyframe requests go back over UDP.
//!
//! Threads: the control task runs on the core's tokio runtime; a dedicated thread receives and
//! reassembles video, another feeds the decoder (`Decoder`, MediaCodec on Android). Kotlin polls
//! `stats_json()` for the overlay and the connection state.
//!
//! The UDP socket, the receive thread and the decoder live for the whole stream. What can change
//! underneath them is the "keying" (session key + epoch): on `streamChanged` (the PC started a
//! new session process with new parameters) and on a reconnect after the network dropped.
//!
//! Losing the picture goes in stages: after 0.7 s the overlay says the network is unstable;
//! after 3 s (or at once when the network path is gone) a new control connection takes the
//! PC's session over with `resume` ("reconnecting"), trying every address the PC is known by;
//! a new session starts only when the PC no longer has it. 40 s after the last picture the
//! stream gives up ("connection lost").
//!
//! Path changes (design §6.1, M4.2): the PC sends its addresses (`hostAddrs`). When one of them
//! is reachable over USB tethering and the stream runs over another network, the session moves
//! to the cable with `resume` while the old connection still works.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use aside_proto::v1::client::connect;
use aside_proto::v1::frame::{read_msg, write_msg};
use aside_proto::v1::media::{self, Cipher, Event, Reassembler, VideoHeader};
use aside_proto::v1::msg::{ErrorCode, Msg, StartRequest, StreamChange, StreamInfo};
use base64::Engine;
use serde::Serialize;
use tokio::sync::mpsc;

use crate::paired::PairedHost;
use crate::Core;

/// Turns access units into pictures. Implemented with MediaCodec on Android.
pub trait Decoder: Send {
    /// (Re)creates the decoder for a stream's parameters. Called before the first keyframe of
    /// every epoch.
    fn configure(&mut self, info: &StreamInfo) -> Result<()>;
    /// Queues one access unit. `pts_us`: arrival time, echoed back with the decoded picture.
    /// Returns false if the decoder refused it (a keyframe is then requested).
    fn decode(&mut self, data: &[u8], keyframe: bool, pts_us: u64) -> bool;
}

/// What the stream screen shows.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamStats {
    /// connecting | waiting | streaming | ended
    pub state: String,
    /// Why it ended / failed (an error code for the UI, e.g. "denied", "unreachable").
    pub error: Option<String>,
    pub message: Option<String>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub codec: String,
    /// 8 or 10.
    pub bit_depth: u8,
    pub bitrate_kbps: u32,
    /// Measured over the last second.
    pub received_fps: f32,
    pub rendered_fps: f32,
    pub mbps: f32,
    /// Since the stream started.
    pub lost_frames: u64,
    pub recovered_shards: u64,
    /// Decoded but not shown (a newer picture was ready); harmless, unlike lost frames.
    pub skipped_frames: u64,
    pub host_latency_ms: f32,
    pub decode_latency_ms: f32,
    /// The host sends heartbeats instead of frames: the picture is still, not stuck.
    pub idle: bool,
    /// Nothing at all arrives (not even heartbeats): the network is stalling.
    pub stalled: bool,
    /// No picture for 10 s: reopening the connection (up to 40 s after the last picture).
    pub reconnecting: bool,
    pub input_blocked: bool,
    /// The connection runs over USB tethering (tablet interface or the PC says so).
    pub usb: bool,
    /// USB speed the PC reads for the tablet (480 / 5000 / 10000 Mbps; 0 unknown) and the
    /// fastest the tablet supports.
    pub usb_mbps: u32,
    pub usb_capable_mbps: u32,
    /// The PC is on Wi-Fi too (M4.4 reminder).
    pub host_wifi: bool,
    /// Bitrate adaptation (M4.3): on / off ("lock parameters"), the user's bitrate (ceiling;
    /// `bitrate_kbps` is what the PC encodes at now).
    pub adaptive: bool,
    pub target_kbps: u32,
    /// good | reduced | poor (the connection indicator, design §9.8).
    pub quality: String,
    /// Ping round trip over the last second, and how much of it is queueing.
    pub rtt_ms: f32,
    pub queue_ms: f32,
    /// Bumped each time adaptation lowers the bitrate (the UI shows a banner);
    /// `adapt_reason` is loss | delay.
    pub adapt_serial: u32,
    pub adapt_reason: Option<String>,
    /// What the last step down changed (bitrate | fps | resolution) and its new value (Mbps,
    /// fps, or % of the chosen resolution).
    pub adapt_kind: Option<String>,
    pub adapt_value: u32,
    /// Design mode: frame rate goes first.
    pub design: bool,
}

/// Shared between the decoder's output side and the stream.
#[derive(Default)]
pub struct RenderCounter {
    pub rendered: AtomicU32,
    /// Decoded pictures not shown because a newer one was already ready.
    pub skipped: AtomicU32,
    /// Sum of decode latencies (µs) and count, for the average.
    pub decode_us: AtomicU32,
    pub decoded: AtomicU32,
    /// Sum of waits (µs) for a free decoder input buffer.
    pub input_wait_us: AtomicU32,
}

/// Key and epoch the video currently arrives with.
struct Keying {
    epoch: u16,
    cipher: Cipher,
}

struct Shared {
    stats: Mutex<StreamStats>,
    stop: AtomicBool,
    /// Parameters per epoch of the current session, from `started` / `streamChanged`.
    infos: Mutex<HashMap<u16, StreamInfo>>,
    keying: Mutex<Option<Keying>>,
    /// Bumped whenever `keying` changes (the receive thread checks it per packet).
    keying_version: AtomicU32,
    /// Out of sync after a loss: waiting for a keyframe or a recovery frame.
    want_idr: AtomicBool,
    hide_cursor: AtomicBool,
    detach_touch: AtomicBool,
    /// The PC's cursor (latest `cursor` message) and a counter bumped on every change.
    cursor: Mutex<Option<aside_proto::v1::msg::CursorShape>>,
    cursor_serial: AtomicU32,
    /// The input-method page is open (sent again after a reconnect).
    ime_active: AtomicBool,
    /// Latest `ime` message; `ime_serial` bumps on every one, `ime_resets` on every reset.
    ime: Mutex<Option<aside_proto::v1::msg::ImeState>>,
    ime_serial: AtomicU32,
    ime_resets: AtomicU32,
    /// Last frame handed to the decoder with nothing missing before it (0 = none since the
    /// keying started). The PC recovers from a long-term reference at or before it.
    last_good: AtomicU32,
    /// When the last frame or heartbeat arrived (ms since `t0`).
    last_video_ms: AtomicU64,
    t0: Instant,
    render: Arc<RenderCounter>,
    /// Sequence numbers of client datagrams (feedback and input share one counter).
    seq: AtomicU32,
    /// The video socket, for sending input from the UI thread.
    udp: std::sync::OnceLock<Arc<UdpSocket>>,
    /// Input goes out on its own socket to the session's input port (Moonlight keeps input off
    /// the video socket too; sharing it disturbed the video while the user was touching).
    input_udp: UdpSocket,
    /// Resume token of the PC's session (from `started`).
    resume_token: Mutex<String>,
    /// The PC's addresses (`hostAddrs`).
    host_addrs: Mutex<Vec<IpAddr>>,
    /// No new attempt to move to a better path before this (after a failed one).
    next_migrate: Mutex<Instant>,
    /// Bitrate adaptation (M4.3).
    adapt: Mutex<crate::adapt::Adapt>,
    /// Datagrams received and frames lost to the network, since the start (adaptation input).
    datagrams: AtomicU64,
    net_lost: AtomicU64,
}

impl Shared {
    fn since_video(&self) -> Duration {
        let now = self.t0.elapsed().as_millis() as u64;
        Duration::from_millis(now.saturating_sub(self.last_video_ms.load(Ordering::Acquire)))
    }

    fn saw_video(&self) {
        self.last_video_ms.store(self.t0.elapsed().as_millis() as u64, Ordering::Release);
    }
}

pub struct Stream {
    shared: Arc<Shared>,
    cmds: mpsc::UnboundedSender<Msg>,
    input: Mutex<InputBatch>,
}

/// Input events waiting to be sent together (concatenated packets; each is length-prefixed).
#[derive(Default)]
struct InputBatch {
    events: Vec<u8>,
    critical: bool,
}

/// Room for input events in one datagram (well under the 1408-byte video packets).
const INPUT_BATCH_MAX: usize = 1200;

impl Stream {
    pub fn stats_json(&self) -> String {
        serde_json::to_string(&*self.shared.stats.lock().unwrap()).unwrap_or_else(|_| "{}".into())
    }

    pub fn change(&self, c: StreamChange) {
        if c.fps.is_some() || c.width.is_some() || c.height.is_some() {
            // The user's frame rate / resolution: the new top rung.
            self.shared.adapt.lock().unwrap().set_base(c.fps, c.width, c.height);
        }
        if let Some(kbps) = c.bitrate_kbps {
            // The user's bitrate: the new ceiling for adaptation.
            self.shared.adapt.lock().unwrap().set_target(kbps);
            let mut s = self.shared.stats.lock().unwrap();
            s.target_kbps = kbps;
            s.bitrate_kbps = kbps;
        }
        let _ = self.cmds.send(Msg::Stream(c));
    }

    /// Bitrate adaptation on / off ("lock parameters"). Off goes back to the user's bitrate.
    pub fn set_adaptive(&self, on: bool) {
        let back = {
            let mut a = self.shared.adapt.lock().unwrap();
            a.enabled = on;
            if on { None } else { a.restore() }
        };
        let mut s = self.shared.stats.lock().unwrap();
        s.adaptive = on;
        if let Some(p) = back {
            s.bitrate_kbps = p.kbps;
            let _ = self.cmds.send(Msg::Stream(StreamChange {
                bitrate_kbps: Some(p.kbps),
                fps: p.fps,
                width: p.size.map(|s| s.0),
                height: p.size.map(|s| s.1),
                ..Default::default()
            }));
        }
    }

    /// Design mode (design §8.1): adaptation gives up frame rate before bitrate.
    pub fn set_design(&self, on: bool) {
        self.shared.adapt.lock().unwrap().design = on;
        self.shared.stats.lock().unwrap().design = on;
    }

    /// Queues one input event; `flush_input` sends the batch. Every packet the tablet sends
    /// costs Wi-Fi airtime the video needs: one datagram per touch dispatch (all fingers, all
    /// intermediate pen samples) instead of one per event (1000+ packets/s with a pen made the
    /// video lose frames).
    pub fn send_input(&self, ev: &aside_proto::input::InputEvent) {
        use aside_proto::input::{InputEvent, TouchEventType};
        let packet = aside_proto::input::encode(ev);
        let mut b = self.input.lock().unwrap();
        if b.events.len() + packet.len() > INPUT_BATCH_MAX {
            let full = std::mem::take(&mut *b);
            self.send_batch(full);
        }
        // Presses, releases, keys and buttons must arrive; a lost move is replaced by the next.
        b.critical |= match ev {
            InputEvent::Touch { event, .. } | InputEvent::Pen { event, .. } => !matches!(event, TouchEventType::Move | TouchEventType::Hover),
            InputEvent::MouseAbs { .. } | InputEvent::MouseRel { .. } | InputEvent::Scroll(_) | InputEvent::HScroll(_) => false,
            _ => true,
        };
        b.events.extend_from_slice(&packet);
    }

    /// Sends the queued input as one datagram (twice if it holds a press / release / key).
    pub fn flush_input(&self) {
        let b = std::mem::take(&mut *self.input.lock().unwrap());
        if !b.events.is_empty() {
            self.send_batch(b);
        }
    }

    fn send_batch(&self, b: InputBatch) {
        let udp = &self.shared.input_udp;
        if self.shared.udp.get().is_none() {
            return;
        }
        let k = self.shared.keying.lock().unwrap();
        let Some(k) = k.as_ref() else { return };
        let n = self.shared.seq.fetch_add(1, Ordering::Relaxed);
        let d = media::input(&k.cipher, n, &b.events);
        let _ = udp.send(&d);
        if b.critical {
            let _ = udp.send(&d);
        }
    }

    pub fn set_view_only(&self, v: bool) {
        let _ = self.cmds.send(Msg::Options { view_only: Some(v), input_blocked: None, hide_cursor: None, detach_touch: None });
    }

    /// The tablet draws the cursor itself (trackpad / virtual mouse): keep it out of the picture.
    /// Remembered and sent again after a reconnect.
    pub fn set_hide_cursor(&self, h: bool) {
        self.shared.hide_cursor.store(h, Ordering::Release);
        let _ = self.cmds.send(Msg::Options { view_only: None, input_blocked: None, hide_cursor: Some(h), detach_touch: None });
    }

    /// Touch mode (without virtual mouse): restore the PC's cursor on the next physical mouse move.
    /// Remembered and sent again after a reconnect.
    pub fn set_detach_touch(&self, d: bool) {
        self.shared.detach_touch.store(d, Ordering::Release);
        let _ = self.cmds.send(Msg::Options { view_only: None, input_blocked: None, hide_cursor: None, detach_touch: Some(d) });
    }

    /// Bumped whenever the PC's cursor changes (cheap to poll).
    pub fn cursor_serial(&self) -> u32 {
        self.shared.cursor_serial.load(Ordering::Acquire)
    }

    /// The PC's cursor: (visible, width, height, hot x, hot y, premultiplied RGBA).
    pub fn cursor(&self) -> Option<(bool, u32, u32, u32, u32, Vec<u8>)> {
        use base64::Engine;
        let c = self.shared.cursor.lock().unwrap().clone()?;
        let rgba = base64::engine::general_purpose::STANDARD.decode(&c.rgba).ok()?;
        if rgba.len() != (c.width * c.height * 4) as usize { return None; }
        Some((c.visible, c.width, c.height, c.hot_x, c.hot_y, rgba))
    }

    /// The keyboard panel's input-method page opened / closed (design §9.10).
    pub fn set_ime_active(&self, on: bool) {
        self.shared.ime_active.store(on, Ordering::Release);
        let _ = self.cmds.send(Msg::ImeActive { active: on });
    }

    /// (changes, resets, password, caret x/y/w/h or None): counters bump on every `ime`
    /// message and every reset, so a poller never misses a reset.
    pub fn ime(&self) -> (u32, u32, bool, Option<[f32; 4]>) {
        let s = self.shared.ime.lock().unwrap();
        (
            self.shared.ime_serial.load(Ordering::Acquire),
            self.shared.ime_resets.load(Ordering::Acquire),
            s.as_ref().is_some_and(|s| s.password),
            s.as_ref().and_then(|s| s.caret),
        )
    }

    /// Ends the session (sends `stop`, closes everything).
    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::Release);
        let _ = self.cmds.send(Msg::Stop);
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.stop();
    }
}

fn set_state(shared: &Shared, state: &str, error: Option<&str>, message: Option<String>) {
    let mut s = shared.stats.lock().unwrap();
    s.state = state.into();
    if error.is_some() {
        s.error = error.map(str::to_string);
        s.message = message;
    }
}

/// Starts streaming from a paired host. Returns at once; progress shows in `stats_json()`.
pub fn start(core: &'static Core, host_id: &str, req: StartRequest, decoder: Box<dyn Decoder>, render: Arc<RenderCounter>) -> Stream {
    let shared = Arc::new(Shared {
        stats: Mutex::new(StreamStats {
            state: "connecting".into(),
            adaptive: true,
            target_kbps: req.bitrate_kbps,
            quality: "good".into(),
            ..Default::default()
        }),
        stop: AtomicBool::new(false),
        infos: Mutex::new(HashMap::new()),
        keying: Mutex::new(None),
        keying_version: AtomicU32::new(0),
        want_idr: AtomicBool::new(true),
        hide_cursor: AtomicBool::new(false),
        detach_touch: AtomicBool::new(false),
        cursor: Mutex::new(None),
        cursor_serial: AtomicU32::new(0),
        ime_active: AtomicBool::new(false),
        ime: Mutex::new(None),
        ime_serial: AtomicU32::new(0),
        ime_resets: AtomicU32::new(0),
        last_good: AtomicU32::new(0),
        last_video_ms: AtomicU64::new(0),
        t0: Instant::now(),
        render,
        seq: AtomicU32::new(1),
        udp: std::sync::OnceLock::new(),
        input_udp: UdpSocket::bind("0.0.0.0:0").expect("input socket"),
        resume_token: Mutex::new(String::new()),
        host_addrs: Mutex::new(Vec::new()),
        next_migrate: Mutex::new(Instant::now()),
        adapt: Mutex::new(crate::adapt::Adapt::new(req.bitrate_kbps, req.fps, req.width, req.height)),
        datagrams: AtomicU64::new(0),
        net_lost: AtomicU64::new(0),
    });
    let (tx, rx) = mpsc::unbounded_channel();
    let host_id = host_id.to_string();
    let sh = shared.clone();
    core.runtime.spawn(async move {
        if let Err(e) = control(core, &host_id, req, decoder, sh.clone(), rx).await {
            log::warn!("stream: {e:#}");
            let code = if sh.stats.lock().unwrap().error.is_some() { None } else { Some("failed") };
            if let Some(code) = code {
                set_state(&sh, "ended", Some(code), Some(format!("{e:#}")));
            } else {
                set_state(&sh, "ended", None, None);
            }
        }
        sh.stop.store(true, Ordering::Release);
    });
    Stream { shared, cmds: tx, input: Mutex::new(InputBatch::default()) }
}

/// No picture (not even heartbeats) for this long: take the session over on a new connection.
/// Cheap since M4.2 (the PC's session keeps running), so no need to wait long.
const RECONNECT_AFTER: Duration = Duration::from_secs(3);
/// No picture for this long: give up.
const GIVE_UP_AFTER: Duration = Duration::from_secs(40);
/// Pause between reconnect attempts.
const RETRY_EVERY: Duration = Duration::from_millis(500);
/// How often the network path is checked while streaming.
const PATH_CHECK: Duration = Duration::from_millis(500);
/// After a failed move to a better path, wait this long before trying again.
const MIGRATE_BACKOFF: Duration = Duration::from_secs(5);

/// An open control connection with a running session.
struct Conn {
    wr: tokio::io::WriteHalf<aside_proto::v1::client::ControlStream>,
    incoming: mpsc::UnboundedReceiver<Option<Msg>>,
    reader: tokio::task::JoinHandle<()>,
    addr: SocketAddr,
    /// Our address on this connection (gone = the network path is gone).
    local: Option<IpAddr>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

/// Why a connection stopped being used.
enum Outcome {
    /// The user ended the stream.
    Stop,
    /// A better path to the PC (USB tethering) is available at this address.
    Migrate(IpAddr),
    /// The PC ended it (disconnect on the PC, error there).
    Ended,
    /// Network trouble: try to reconnect.
    Lost,
}

/// Where to reach the host: as discovered now, else its last known address.
fn host_addr(core: &'static Core, host_id: &str, pinned: &PairedHost) -> Option<SocketAddr> {
    core.hosts.online(host_id).map(|(a, _, _)| a).or_else(|| pinned.addrs.iter().find_map(|a| a.parse().ok()).map(|ip| SocketAddr::new(ip, pinned.port)))
}

/// Connects, sends `start`, waits for `started`. `first`: errors are reported to the UI.
async fn open(core: &'static Core, host_id: &str, pinned: &PairedHost, req: &StartRequest, shared: &Shared, first: bool) -> Result<(Conn, StreamInfo)> {
    let fail = |code: &str, msg: String| {
        if first {
            set_state(shared, "ended", Some(code), Some(msg.clone()));
        }
        anyhow::anyhow!(msg)
    };
    let addr = host_addr(core, host_id, pinned).ok_or_else(|| fail("unreachable", "PC is offline".into()))?;
    let (mut tls, welcome) = connect(addr, &pinned.fingerprint, &core.identity, &core.hello).await.map_err(|e| fail("unreachable", format!("{e:#}")))?;
    if !welcome.paired {
        return Err(fail("unpairedByHost", "the PC no longer knows this tablet".into()));
    }
    let local = note_link(shared, &tls, addr, &welcome);
    // Probe the path before the first frame (M4.3): a burst a bit above the bitrate.
    let mut req = req.clone();
    {
        let mut a = shared.adapt.lock().unwrap();
        req.bitrate_kbps = a.current;
        req.probe_kbps = a.enabled.then(|| (a.target as u64 * 13 / 10).clamp(50_000, 400_000) as u32);
        if req.probe_kbps.is_some() {
            a.expect_startup_probe();
        }
    }
    write_msg(&mut tls, &Msg::Start(req)).await?;
    // `started`; an untrusted device is first announced as `awaitingApproval` while the PC asks
    // its user (then the tablet says so, and waits longer).
    let mut wait = Duration::from_secs(if first { 20 } else { 10 });
    let info = loop {
        match tokio::time::timeout(wait, read_msg(&mut tls)).await.map_err(|_| fail("timeout", "no answer from the PC".into()))?? {
            Some(Msg::Started(info)) => break info,
            Some(Msg::AwaitingApproval) => {
                set_state(shared, "waiting", None, None);
                wait = Duration::from_secs(60);
            }
            Some(Msg::Error { code, message }) => {
                let c = match code {
                    ErrorCode::Denied => "denied",
                    ErrorCode::NotPaired => "unpairedByHost",
                    ErrorCode::UnsupportedCodec => "unsupportedCodec",
                    _ => "failed",
                };
                return Err(fail(c, message));
            }
            Some(Msg::Ended { reason }) => return Err(fail("failed", reason)),
            Some(_) => continue,
            None => return Err(fail("failed", "the PC closed the connection".into())),
        }
    };
    *shared.resume_token.lock().unwrap() = info.resume.clone();
    Ok((make_conn(tls, addr, local), info))
}

/// Link facts for the overlay (USB or not, USB speed); returns our local address.
fn note_link(shared: &Shared, tls: &aside_proto::v1::client::ControlStream, addr: SocketAddr, welcome: &aside_proto::v1::client::Welcome) -> Option<IpAddr> {
    let local = tls.get_ref().0.local_addr().ok().map(|a| a.ip());
    let iface = local.and_then(crate::net::iface_of);
    let usb = welcome.usb.is_some() || iface.as_deref().is_some_and(crate::net::is_usb_iface);
    log::info!("connected to {addr} from {} ({}), USB {:?}", local.map(|a| a.to_string()).unwrap_or_default(), iface.as_deref().unwrap_or("?"), welcome.usb);
    let mut st = shared.stats.lock().unwrap();
    st.input_blocked = welcome.input_blocked;
    st.usb = usb;
    st.usb_mbps = welcome.usb.map_or(0, |u| u.mbps);
    st.usb_capable_mbps = welcome.usb.map_or(0, |u| u.capable_mbps);
    st.host_wifi = welcome.host_wifi;
    local
}

fn make_conn(tls: aside_proto::v1::client::ControlStream, addr: SocketAddr, local: Option<IpAddr>) -> Conn {
    let (mut rd, wr) = tokio::io::split(tls);
    let (in_tx, incoming) = mpsc::unbounded_channel::<Option<Msg>>();
    let reader = tokio::spawn(async move {
        loop {
            let m = read_msg(&mut rd).await.ok().flatten();
            let end = m.is_none();
            if in_tx.send(m).is_err() || end {
                break;
            }
        }
    });
    Conn { wr, incoming, reader, addr, local }
}

/// Why a resume failed.
enum ResumeError {
    /// The PC has no such session any more: start a new one.
    Gone,
    /// No address answered.
    Unreachable,
}

/// Takes the PC's session over on a new connection, trying `candidates` at the same time; the
/// first to answer wins (design §6.1).
async fn resume(core: &'static Core, pinned: &PairedHost, candidates: Vec<SocketAddr>, shared: &Arc<Shared>) -> std::result::Result<(Conn, StreamInfo), ResumeError> {
    let token = shared.resume_token.lock().unwrap().clone();
    if token.is_empty() {
        return Err(ResumeError::Gone);
    }
    let mut tries = tokio::task::JoinSet::new();
    for addr in candidates {
        let (fp, token, shared) = (pinned.fingerprint.clone(), token.clone(), shared.clone());
        tries.spawn(async move {
            let attempt = async {
                let (mut tls, welcome) = connect(addr, &fp, &core.identity, &core.hello).await.map_err(|e| (false, format!("{e:#}")))?;
                if !welcome.paired {
                    return Err((true, "not paired any more".to_string()));
                }
                write_msg(&mut tls, &Msg::Resume { token }).await.map_err(|e| (false, format!("{e:#}")))?;
                match read_msg(&mut tls).await {
                    Ok(Some(Msg::Resumed(info))) => {
                        let local = note_link(&shared, &tls, addr, &welcome);
                        Ok((make_conn(tls, addr, local), info))
                    }
                    Ok(Some(Msg::Error { code: ErrorCode::SessionGone, .. })) => Err((true, "session gone".to_string())),
                    Ok(other) => Err((false, format!("unexpected reply {other:?}"))),
                    Err(e) => Err((false, format!("{e:#}"))),
                }
            };
            (addr, tokio::time::timeout(Duration::from_secs(4), attempt).await.unwrap_or_else(|_| Err((false, "timeout".to_string()))))
        });
    }
    let mut gone = false;
    while let Some(Ok((addr, r))) = tries.join_next().await {
        match r {
            Ok(x) => return Ok(x),
            Err((g, e)) => {
                log::info!("resume via {addr}: {e}");
                gone |= g;
            }
        }
    }
    Err(if gone { ResumeError::Gone } else { ResumeError::Unreachable })
}

/// Every address the PC may be reached at, best first (USB tethering, the current one, the rest).
fn candidates(core: &'static Core, host_id: &str, pinned: &PairedHost, shared: &Shared, current: SocketAddr) -> Vec<SocketAddr> {
    let mut ips: Vec<IpAddr> = shared.host_addrs.lock().unwrap().clone();
    if let Some((a, _, _)) = core.hosts.online(host_id) {
        ips.push(a.ip());
    }
    ips.extend(pinned.addrs.iter().filter_map(|a| a.parse::<IpAddr>().ok()));
    crate::net::order(&ips, Some(current.ip())).into_iter().map(|ip| SocketAddr::new(ip, current.port())).collect()
}

/// Points a UDP socket at `to`. Linux keeps the source address the first `connect` picked, so
/// after a path change (USB unplugged) a plain `connect` fails with "network unreachable";
/// dissolving the old association first lets the kernel pick a source on the new path.
fn reconnect_udp(sock: &UdpSocket, to: SocketAddr) -> std::io::Result<()> {
    #[cfg(target_os = "android")]
    {
        use std::os::fd::AsRawFd;
        let unspec = libc::sockaddr { sa_family: libc::AF_UNSPEC as libc::sa_family_t, sa_data: [0; 14] };
        // Result ignored: fails harmlessly on a socket that isn't connected yet.
        unsafe { libc::connect(sock.as_raw_fd(), &unspec, std::mem::size_of::<libc::sockaddr>() as libc::socklen_t) };
    }
    sock.connect(to)
}

/// Switches the stream to `info`'s key / epoch / port. `new_session`: a fresh session on the
/// PC (first start or reconnect), whose epochs start over.
fn apply_info(shared: &Shared, udp: &UdpSocket, host: SocketAddr, info: StreamInfo, new_session: bool) -> Result<()> {
    let key: [u8; 16] = base64::engine::general_purpose::STANDARD
        .decode(&info.key)
        .ok()
        .and_then(|k| k.try_into().ok())
        .context("bad session key")?;
    // Feedback goes to the session process's port (a new process may have a new one).
    reconnect_udp(udp, SocketAddr::new(host.ip(), info.udp_port))?;
    // Input to its own port (older hosts: the video port).
    let input_port = if info.input_port != 0 { info.input_port } else { info.udp_port };
    reconnect_udp(&shared.input_udp, SocketAddr::new(host.ip(), input_port))?;
    {
        let mut infos = shared.infos.lock().unwrap();
        if new_session {
            infos.clear();
        }
        infos.insert(info.epoch, info.clone());
    }
    *shared.keying.lock().unwrap() = Some(Keying { epoch: info.epoch, cipher: Cipher::new(&key) });
    shared.keying_version.fetch_add(1, Ordering::AcqRel);
    shared.last_good.store(0, Ordering::Release);
    shared.want_idr.store(true, Ordering::Release);
    let mut s = shared.stats.lock().unwrap();
    s.width = info.width;
    s.height = info.height;
    s.fps = info.fps;
    s.codec = info.codec;
    s.bit_depth = info.bit_depth;
    s.bitrate_kbps = info.bitrate_kbps;
    shared.adapt.lock().unwrap().reported(info.bitrate_kbps);
    Ok(())
}

/// Startup probe packets received so far.
struct ProbeMeter {
    first: Instant,
    last: Instant,
    n: u32,
    bytes: u64,
    count: u32,
    mbps: u16,
}

/// Keep-alive that asks the PC for a pong carrying `now` (ms since the stream started).
fn send_ping(udp: &UdpSocket, shared: &Shared) {
    let k = shared.keying.lock().unwrap();
    if let Some(k) = k.as_ref() {
        let n = shared.seq.fetch_add(1, Ordering::Relaxed);
        let _ = udp.send(&media::feedback(&k.cipher, media::KIND_PING, n, shared.t0.elapsed().as_millis() as u32));
    }
}

/// Feedback datagram (keep-alive / keyframe request) with the current key.
fn send_feedback(udp: &UdpSocket, shared: &Shared, kind: u8) {
    let seq = &shared.seq;
    let k = shared.keying.lock().unwrap();
    if let Some(k) = k.as_ref() {
        let n = seq.fetch_add(1, Ordering::Relaxed);
        let _ = udp.send(&media::feedback(&k.cipher, kind, n, shared.last_good.load(Ordering::Acquire)));
    }
}

async fn control(core: &'static Core, host_id: &str, mut req: StartRequest, decoder: Box<dyn Decoder>, shared: Arc<Shared>, mut cmds: mpsc::UnboundedReceiver<Msg>) -> Result<()> {
    let pinned = core.paired.get(host_id).ok_or_else(|| {
        set_state(&shared, "ended", Some("notPaired"), Some("not paired with this PC".into()));
        anyhow::anyhow!("not paired")
    })?;

    // Our video port, sent in `start`; the same one across reconnects.
    let udp = Arc::new(UdpSocket::bind("0.0.0.0:0").context("binding the video port")?);
    let _ = socket2::SockRef::from(&*udp).set_recv_buffer_size(8 * 1024 * 1024);
    req.udp_port = udp.local_addr()?.port();

    let (mut conn, info) = open(core, host_id, &pinned, &req, &shared, true).await?;
    log::info!("streaming {}x{}@{} {} {} kbps (epoch {})", info.width, info.height, info.fps, info.codec, info.bitrate_kbps, info.epoch);
    apply_info(&shared, &udp, conn.addr, info, true)?;
    shared.saw_video();

    let _ = shared.udp.set(udp.clone());
    send_feedback(&udp, &shared, media::KIND_KEEPALIVE);
    let receiver = {
        let (udp, shared) = (udp.try_clone()?, shared.clone());
        std::thread::Builder::new().name("aside-video-recv".into()).spawn(move || receive(udp, decoder, shared))?
    };

    let result: Result<()> = 'session: loop {
        let mut lost_path = false;
        match run_conn(&mut conn, &udp, &shared, &mut cmds).await {
            Ok(Outcome::Stop) => {
                let _ = write_msg(&mut conn.wr, &Msg::Stop).await;
                break Ok(());
            }
            Ok(Outcome::Ended) => break Ok(()),
            Ok(Outcome::Migrate(ip)) => {
                // Move to the better path while the current one still works.
                let t = Instant::now();
                log::info!("moving the session to {ip} (USB tethering)");
                match resume(core, &pinned, vec![SocketAddr::new(ip, conn.addr.port())], &shared).await {
                    Ok((c, info)) => {
                        conn = c;
                        if let Err(e) = apply_info(&shared, &udp, conn.addr, info, false) {
                            // The new path isn't usable after all: the resume loop below finds one.
                            log::warn!("moving to {ip}: {e:#}");
                            lost_path = true;
                        } else {
                            send_feedback(&udp, &shared, media::KIND_KEEPALIVE);
                                log::info!("session moved to {} in {} ms", conn.addr, t.elapsed().as_millis());
                        }
                    }
                    Err(_) => {
                        log::info!("could not move to {ip}; staying on {}", conn.addr);
                        *shared.next_migrate.lock().unwrap() = Instant::now() + MIGRATE_BACKOFF;
                    }
                }
                if !lost_path {
                    continue 'session;
                }
            }
            Ok(Outcome::Lost) => {}
            Err(e) => break Err(e),
        }
        // Network trouble: take the PC's session over on a new connection (any address that
        // answers), or start a new session if it is gone, until the picture has been gone for
        // GIVE_UP_AFTER.
        let lost_at = Instant::now();
        log::info!("connection lost ({} ms without picture), resuming", shared.since_video().as_millis());
        shared.stats.lock().unwrap().reconnecting = true;
        let mut session_gone = false;
        loop {
            if shared.stop.load(Ordering::Acquire) {
                break 'session Ok(());
            }
            if shared.since_video() > GIVE_UP_AFTER {
                set_state(&shared, "ended", Some("connectionLost"), Some("connection to the PC lost".into()));
                break 'session Ok(());
            }
            if !session_gone {
                let cands = candidates(core, host_id, &pinned, &shared, conn.addr);
                match resume(core, &pinned, cands, &shared).await {
                    Ok((c, info)) => {
                        conn = c;
                        if let Err(e) = apply_info(&shared, &udp, conn.addr, info, false) {
                            // A path that half works (route not there yet): try again shortly.
                            log::warn!("resumed via {} but can't use it: {e:#}", conn.addr);
                            tokio::time::sleep(RETRY_EVERY).await;
                            continue;
                        }
                        send_feedback(&udp, &shared, media::KIND_KEEPALIVE);
                        log::info!("resumed via {} after {} ms", conn.addr, lost_at.elapsed().as_millis());
                        shared.stats.lock().unwrap().reconnecting = false;
                        continue 'session;
                    }
                    Err(ResumeError::Gone) => {
                        log::info!("the PC's session is gone, starting a new one");
                        session_gone = true;
                    }
                    Err(ResumeError::Unreachable) => {
                        tokio::time::sleep(RETRY_EVERY).await;
                        continue;
                    }
                }
            }
            match open(core, host_id, &pinned, &req, &shared, false).await {
                Ok((c, info)) => {
                    log::info!("reconnected: {}x{}@{} (epoch {})", info.width, info.height, info.fps, info.epoch);
                    conn = c;
                    if let Err(e) = apply_info(&shared, &udp, conn.addr, info, true) {
                        break 'session Err(e);
                    }
                    send_feedback(&udp, &shared, media::KIND_KEEPALIVE);
                    // A new session on the PC: repeat the tablet's cursor and touch choices.
                    let hide = shared.hide_cursor.load(Ordering::Acquire);
                    let detach = shared.detach_touch.load(Ordering::Acquire);
                    if hide || detach {
                        let _ = write_msg(
                            &mut conn.wr,
                            &Msg::Options {
                                view_only: None,
                                input_blocked: None,
                                hide_cursor: hide.then_some(true),
                                detach_touch: detach.then_some(true),
                            },
                        )
                        .await;
                    }
                    if shared.ime_active.load(Ordering::Acquire) {
                        let _ = write_msg(&mut conn.wr, &Msg::ImeActive { active: true }).await;
                    }
                    // Whatever the tablet typed before is no longer known to be there.
                    shared.ime_resets.fetch_add(1, Ordering::AcqRel);
                    shared.ime_serial.fetch_add(1, Ordering::AcqRel);
                    shared.stats.lock().unwrap().reconnecting = false;
                    continue 'session;
                }
                Err(e) => log::info!("reconnect failed: {e:#}"),
            }
            tokio::time::sleep(RETRY_EVERY).await;
        }
    };
    shared.stop.store(true, Ordering::Release);
    let _ = tokio::task::spawn_blocking(move || receiver.join()).await;
    {
        let mut s = shared.stats.lock().unwrap();
        s.reconnecting = false;
        if s.state != "ended" {
            s.state = "ended".into();
        }
    }
    log::info!("stream ended");
    result
}

/// Once a second: feed the adaptation and publish what it decided. Returns the change to send,
/// if any.
fn adapt_tick(shared: &Shared) -> Option<StreamChange> {
    let (recv_kbps, repaired) = {
        let s = shared.stats.lock().unwrap();
        ((s.mbps * 1000.0) as u32, s.recovered_shards)
    };
    let tick = shared.adapt.lock().unwrap().tick(shared.net_lost.load(Ordering::Relaxed), repaired, shared.datagrams.load(Ordering::Relaxed), recv_kbps);
    let mut s = shared.stats.lock().unwrap();
    s.quality = tick.quality.code().into();
    s.rtt_ms = tick.rtt_ms;
    s.queue_ms = tick.queue_ms;
    if let Some(p) = tick.probe_kbps {
        return Some(StreamChange { probe_kbps: Some(p), probe_ms: Some(tick.probe_ms), ..Default::default() });
    }
    let c = tick.change?;
    if let Some(k) = c.kbps {
        s.bitrate_kbps = k;
    }
    if let Some(r) = c.reason {
        s.adapt_serial = s.adapt_serial.wrapping_add(1);
        s.adapt_reason = Some(r.code().into());
        s.adapt_kind = Some(c.kind.code().into());
        s.adapt_value = c.value;
    }
    Some(StreamChange {
        bitrate_kbps: c.kbps,
        fps: c.fps,
        width: c.size.map(|s| s.0),
        height: c.size.map(|s| s.1),
        reason: c.reason.map(|r| r.code().into()),
        measured_kbps: c.reason.map(|_| recv_kbps),
        ..Default::default()
    })
}

/// Runs one control connection until the user stops, the PC ends the session, or the network
/// is lost (connection closed, or no picture for RECONNECT_AFTER).
async fn run_conn(conn: &mut Conn, udp: &UdpSocket, shared: &Shared, cmds: &mut mpsc::UnboundedReceiver<Msg>) -> Result<Outcome> {
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    let mut last_path_check = Instant::now();
    let mut last_adapt = Instant::now();
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if shared.stop.load(Ordering::Acquire) {
                    return Ok(Outcome::Stop);
                }
                if shared.since_video() > RECONNECT_AFTER {
                    return Ok(Outcome::Lost);
                }
                if last_adapt.elapsed() >= Duration::from_secs(1) {
                    last_adapt = Instant::now();
                    if let Some(c) = adapt_tick(shared) {
                        if write_msg(&mut conn.wr, &Msg::Stream(c)).await.is_err() {
                            return Ok(Outcome::Lost);
                        }
                    }
                }
                if last_path_check.elapsed() >= PATH_CHECK {
                    last_path_check = Instant::now();
                    // Our address went away (Wi-Fi off, cable out): the connection is dead even
                    // if TCP doesn't know yet.
                    if let Some(local) = conn.local {
                        if crate::net::iface_of(local).is_none() {
                            log::info!("local address {local} is gone");
                            return Ok(Outcome::Lost);
                        }
                    }
                    // The cable came up: move there.
                    if !crate::net::on_usb(conn.addr.ip()) && Instant::now() >= *shared.next_migrate.lock().unwrap() {
                        let addrs = shared.host_addrs.lock().unwrap().clone();
                        if let Some(ip) = addrs.into_iter().find(|a| crate::net::on_usb(*a)) {
                            return Ok(Outcome::Migrate(ip));
                        }
                    }
                }
            }
            c = cmds.recv() => match c {
                Some(Msg::Stop) | None => return Ok(Outcome::Stop),
                Some(m) => {
                    if write_msg(&mut conn.wr, &m).await.is_err() {
                        return Ok(Outcome::Lost);
                    }
                }
            },
            m = conn.incoming.recv() => match m.flatten() {
                Some(Msg::StreamChanged(info)) => {
                    log::info!("stream changed: {}x{}@{} {} (epoch {})", info.width, info.height, info.fps, info.codec, info.epoch);
                    apply_info(shared, udp, conn.addr, info, false)?;
                }
                Some(Msg::Options { input_blocked: Some(b), .. }) => shared.stats.lock().unwrap().input_blocked = b,
                Some(Msg::HostAddrs { addrs }) => {
                    log::info!("PC addresses: {}", addrs.join(", "));
                    *shared.host_addrs.lock().unwrap() = addrs.iter().filter_map(|a| a.parse().ok()).collect();
                }
                Some(Msg::Ime(s)) => {
                    if s.reset {
                        shared.ime_resets.fetch_add(1, Ordering::AcqRel);
                    }
                    *shared.ime.lock().unwrap() = Some(s);
                    shared.ime_serial.fetch_add(1, Ordering::AcqRel);
                }
                Some(Msg::Cursor(c)) => {
                    let mut cur = shared.cursor.lock().unwrap();
                    // Visibility-only updates keep the previous image.
                    let rgba = if c.rgba.is_empty() { cur.as_ref().map(|p| p.rgba.clone()).unwrap_or_default() } else { c.rgba.clone() };
                    let keep = if c.rgba.is_empty() { cur.as_ref().map(|p| (p.width, p.height, p.hot_x, p.hot_y)) } else { None };
                    let (width, height, hot_x, hot_y) = keep.unwrap_or((c.width, c.height, c.hot_x, c.hot_y));
                    *cur = Some(aside_proto::v1::msg::CursorShape { visible: c.visible, width, height, hot_x, hot_y, rgba });
                    shared.cursor_serial.fetch_add(1, Ordering::AcqRel);
                }
                Some(Msg::Ended { reason }) => {
                    if reason.starts_with("error") {
                        // The PC side failed (e.g. a crashed session process): start it again.
                        log::warn!("PC session failed ({reason}), restarting it");
                        return Ok(Outcome::Lost);
                    }
                    set_state(shared, "ended", Some("hostEnded"), Some(reason));
                    return Ok(Outcome::Ended);
                }
                Some(Msg::Error { message, .. }) => bail!("{message}"),
                Some(_) => {}
                // Connection closed: network trouble, or the PC's daemon restarted.
                None => return Ok(Outcome::Lost),
            },
        }
    }
}

/// No video (not even heartbeats) for this long: show "network unstable".
const STALL_NOTICE: Duration = Duration::from_millis(700);
/// No packets at all for this long (the host sends heartbeats every 100 ms even when the
/// picture is still): whatever arrives late after the gap is skipped and the picture restarts
/// from a fresh keyframe, instead of decoding a burst of stale frames first. Well above the
/// heartbeat interval plus Wi-Fi jitter (150 ms triggered needless resyncs on a still screen).
const STALL_RESTART: Duration = Duration::from_millis(400);
/// Keep-alives this often: frequent uplink traffic keeps the tablet's Wi-Fi radio fully awake
/// (with sparse uplink, power saving parks it and the access point delivers video in bursts).
const KEEPALIVE: Duration = Duration::from_millis(20);
/// One keep-alive in this many is a ping (10 round-trip samples a second).
const PING_EVERY: u32 = 5;
/// Minimum gap between recovery / keyframe requests.
const IDR_INTERVAL: Duration = Duration::from_millis(200);
/// Recovery requests without an answer before asking for a keyframe instead.
const RECOVER_TRIES: u32 = 3;
/// An incomplete frame older than this is given up (then a keyframe is requested).
const STALL: Duration = Duration::from_millis(100);

/// Frames waiting for the decoder. Every frame is decoded (skipping one before decoding breaks
/// the reference chain); late pictures are skipped at display time instead. Only a decoder that
/// has fallen this far behind is reset with a keyframe.
const DECODE_QUEUE: usize = 32;

/// A frame for the decoder, tagged with the keying it arrived under.
struct Queued {
    version: u32,
    frame: media::Frame,
}

/// Network side: receive, decrypt, reassemble, repair. Never blocks on the decoder.
fn receive(udp: UdpSocket, decoder: Box<dyn Decoder>, shared: Arc<Shared>) {
    let _ = udp.set_read_timeout(Some(KEEPALIVE));
    let mut last_keepalive = Instant::now();
    let mut stall_handled = false;
    match socket2::SockRef::from(&udp).recv_buffer_size() {
        Ok(n) => log::info!("video socket receive buffer {} KB", n / 1024),
        Err(e) => log::warn!("video socket receive buffer: {e}"),
    }
    let (tx, rx) = std::sync::mpsc::sync_channel::<Queued>(DECODE_QUEUE);
    let dec = {
        let shared = shared.clone();
        std::thread::Builder::new().name("aside-video-dec".into()).spawn(move || decode_loop(rx, decoder, shared)).expect("decoder thread")
    };
    let want_idr = |on: bool| shared.want_idr.store(on, Ordering::Release);

    // Current keying; replaced when the control side switches key / epoch.
    let mut version = u32::MAX;
    let mut epoch = 0u16;
    let mut r: Option<Reassembler> = None;
    // Totals of reassemblers already replaced.
    let (mut lost_base, mut repaired_base) = (0u64, 0u64);

    let mut buf = vec![0u8; 2048];
    let mut last_idr_req: Option<Instant> = None;
    let mut recover_tries = 0u32;
    let mut lost_seen = 0u64;
    let mut dropped = 0u64;
    let mut s_skipped = 0u64;
    let mut log_win = Instant::now();

    // Per-second meters.
    let (mut win, mut frames, mut bytes, mut host_lat, mut lat_n) = (Instant::now(), 0u32, 0u64, 0u64, 0u32);
    let mut idle = false;
    let mut keepalives = 0u32;
    // Startup probe being received (once per stream: later bursts aren't expected).
    let mut probe: Option<ProbeMeter> = None;
    // Test hook: `adb shell setprop debug.aside.loss 5` drops 5 % of video datagrams on arrival.
    let (mut sim_loss, mut sim_checked, mut sim_rng) = (debug_loss(), Instant::now(), 0x9E37_79B9u32);

    while !shared.stop.load(Ordering::Acquire) {
        let v = shared.keying_version.load(Ordering::Acquire);
        if v != version {
            if let Some(k) = shared.keying.lock().unwrap().as_ref() {
                if let Some(old) = r.take() {
                    lost_base += old.stats.lost_frames;
                    repaired_base += old.stats.recovered_shards;
                }
                r = Some(Reassembler::new(k.cipher.clone()));
                epoch = k.epoch;
                version = v;
                lost_seen = 0;
            }
        }
        match udp.recv(&mut buf) {
            Ok(n) => {
                if sim_checked.elapsed() >= Duration::from_secs(1) {
                    let l = debug_loss();
                    if l != sim_loss {
                        log::info!("simulated loss {l} %");
                    }
                    sim_loss = l;
                    sim_checked = Instant::now();
                }
                if sim_loss > 0 {
                    sim_rng ^= sim_rng << 13;
                    sim_rng ^= sim_rng >> 17;
                    sim_rng ^= sim_rng << 5;
                    if sim_rng % 100 < sim_loss {
                        continue;
                    }
                }
                bytes += n as u64;
                shared.datagrams.fetch_add(1, Ordering::Relaxed);
                // Packets of an epoch / session we've moved away from (or not yet keyed).
                let Some(ra) = r.as_mut().filter(|_| VideoHeader::parse(&buf[..n]).is_some_and(|h| h.epoch == epoch)) else { continue };
                let event = ra.push(&mut buf[..n]);
                // Loss first: a frame given up on is noticed while the *next* frame completes, and
                // that next frame references the lost one. Deciding after handing it to the decoder
                // put garbled colour blocks on screen until the next keyframe.
                if ra.stats.lost_frames > lost_seen {
                    let partial = ra.loss_log.len();
                    for l in ra.loss_log.drain(..) {
                        log::info!("unrecoverable {l}");
                    }
                    let n = ra.stats.lost_frames - lost_seen;
                    log::info!(
                        "lost {n} frame(s) ({partial} incomplete, {} never seen), asking for a keyframe; FEC repaired {} shards so far",
                        n as usize - partial.min(n as usize),
                        repaired_base + ra.stats.recovered_shards
                    );
                    lost_seen = ra.stats.lost_frames;
                    want_idr(true);
                }
                match event {
                    Some(Event::Frame(f)) => {
                        shared.saw_video();
                        idle = false;
                        frames += 1;
                        host_lat += f.host_latency as u64;
                        lat_n += 1;
                        // Back in sync: a keyframe, or a frame encoded only from a long-term
                        // reference we have (the PC's answer to a recovery request).
                        if f.keyframe || f.recovery {
                            if shared.want_idr.load(Ordering::Acquire) {
                                log::info!("back in sync at frame {} ({})", f.number, if f.keyframe { "keyframe" } else { "recovery frame" });
                            }
                            want_idr(false);
                            recover_tries = 0;
                        }
                        // After a loss, P-frames would decode into garbage: drop them until then.
                        if !shared.want_idr.load(Ordering::Acquire) {
                            let number = f.number;
                            match tx.try_send(Queued { version, frame: f }) {
                                Ok(()) => shared.last_good.store(number, Ordering::Release),
                                Err(std::sync::mpsc::TrySendError::Full(_)) => {
                                    dropped += 1;
                                    log::warn!("decoder is {DECODE_QUEUE} frames behind, resyncing ({dropped} so far)");
                                    want_idr(true);
                                }
                                Err(_) => {}
                            }
                        }
                    }
                    Some(Event::Probe { index, count, mbps, len }) => {
                        shared.saw_video();
                        let now = Instant::now();
                        let p = probe.get_or_insert(ProbeMeter { first: now, last: now, n: 0, bytes: 0, count, mbps });
                        p.last = now;
                        p.n += 1;
                        p.bytes += len as u64;
                        let _ = index;
                    }
                    Some(Event::Pong { echo }) => {
                        let rtt = (shared.t0.elapsed().as_millis() as u32).wrapping_sub(echo);
                        if rtt < 10_000 {
                            shared.adapt.lock().unwrap().rtt(rtt as f32);
                        }
                    }
                    Some(Event::Heartbeat { .. }) => {
                        shared.saw_video();
                        idle = true;
                    }
                    None => {}
                }
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(e) => {
                // ICMP "port unreachable" from a host that just went away shows up here.
                log::debug!("video recv: {e}");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        // Probe over (all of it in, or nothing more for 200 ms): what got through?
        if let Some(p) = probe.as_ref().filter(|p| p.n >= p.count || p.last.elapsed() >= Duration::from_millis(200)) {
            let span = p.last.duration_since(p.first).as_secs_f32();
            // Rate from the packets after the first (the first marks the start).
            let recv_kbps = if span > 0.05 { ((p.bytes as f32 * (p.n - 1) as f32 / p.n as f32) * 8.0 / span / 1000.0) as u32 } else { p.mbps as u32 * 1000 };
            let loss = 1.0 - p.n as f32 / p.count.max(1) as f32;
            shared.adapt.lock().unwrap().probe(p.mbps as u32 * 1000, recv_kbps, loss);
            probe = None;
        }
        if last_keepalive.elapsed() >= KEEPALIVE {
            // Every PING_EVERY-th keep-alive is a ping (round trip for adaptation).
            keepalives = keepalives.wrapping_add(1);
            if keepalives % PING_EVERY == 0 {
                send_ping(&udp, &shared);
            } else {
                send_feedback(&udp, &shared, media::KIND_KEEPALIVE);
            }
            last_keepalive = Instant::now();
        }
        let since = shared.since_video();
        // A gap in the stream: frames arriving after it are late; start over from a keyframe.
        let gap = since > STALL_RESTART;
        if gap && !stall_handled {
            stall_handled = true;
            if let Some(ra) = r.as_mut() {
                ra.reset();
            }
            want_idr(true);
        } else if !gap {
            stall_handled = false;
        }
        if let Some(ra) = r.as_mut().filter(|ra| ra.stalled(STALL)) {
            ra.reset();
            want_idr(true);
        }
        if shared.want_idr.load(Ordering::Acquire) && last_idr_req.is_none_or(|t| t.elapsed() >= IDR_INTERVAL) {
            // Recover from a long-term reference when we have decoded anything in this session;
            // a keyframe when not, or when recovery requests go unanswered.
            let recover = shared.last_good.load(Ordering::Acquire) > 0 && recover_tries < RECOVER_TRIES;
            send_feedback(&udp, &shared, if recover { media::KIND_RECOVER } else { media::KIND_IDR_REQUEST });
            if recover {
                recover_tries += 1;
            }
            last_idr_req = Some(Instant::now());
        }
        let stalled = since > STALL_NOTICE;
        {
            let mut s = shared.stats.lock().unwrap();
            if s.stalled != stalled {
                s.stalled = stalled;
                if stalled {
                    log::info!("no video for {} ms (network stall)", STALL_NOTICE.as_millis());
                }
            }
        }
        let el = win.elapsed();
        if el >= Duration::from_secs(1) {
            let secs = el.as_secs_f32();
            let rc = &shared.render;
            let rendered = rc.rendered.swap(0, Ordering::Relaxed);
            let skipped = rc.skipped.swap(0, Ordering::Relaxed);
            s_skipped += skipped as u64;
            let dec_us = rc.decode_us.swap(0, Ordering::Relaxed);
            let decoded = rc.decoded.swap(0, Ordering::Relaxed);
            let wait_us = rc.input_wait_us.swap(0, Ordering::Relaxed);
            if decoded > 0 && log_win.elapsed() >= Duration::from_secs(5) {
                log::info!(
                    "video: {:.1} fps in, {:.1} shown, {} skipped; host {:.1} ms, decoder input wait {:.2} ms, decode {:.1} ms",
                    frames as f32 / secs,
                    rendered as f32 / secs,
                    skipped,
                    if lat_n > 0 { host_lat as f32 / lat_n as f32 / 10.0 } else { 0.0 },
                    wait_us as f32 / decoded as f32 / 1000.0,
                    dec_us as f32 / decoded as f32 / 1000.0
                );
                log_win = Instant::now();
            }
            let (lost, repaired) = r.as_ref().map(|ra| (ra.stats.lost_frames, ra.stats.recovered_shards)).unwrap_or((0, 0));
            let mut s = shared.stats.lock().unwrap();
            s.received_fps = frames as f32 / secs;
            s.rendered_fps = rendered as f32 / secs;
            s.mbps = bytes as f32 * 8.0 / secs / 1e6;
            s.lost_frames = lost_base + lost + dropped;
            shared.net_lost.store(lost_base + lost, Ordering::Relaxed);
            s.recovered_shards = repaired_base + repaired;
            s.host_latency_ms = if lat_n > 0 { host_lat as f32 / lat_n as f32 / 10.0 } else { 0.0 };
            s.decode_latency_ms = if decoded > 0 { dec_us as f32 / decoded as f32 / 1000.0 } else { 0.0 };
            s.idle = idle;
            s.skipped_frames = s_skipped;
            (win, frames, bytes, host_lat, lat_n) = (Instant::now(), 0, 0, 0, 0);
        }
    }
    drop(tx);
    let _ = dec.join();
}

/// Decoder side: (re)configure per keying and epoch, queue access units.
fn decode_loop(rx: std::sync::mpsc::Receiver<Queued>, mut decoder: Box<dyn Decoder>, shared: Arc<Shared>) {
    let epoch0 = Instant::now();
    // Keying version and epoch the decoder is configured for.
    let mut configured: Option<(u32, u16)> = None;
    while let Ok(Queued { version, frame: f }) = rx.recv() {
        if shared.stop.load(Ordering::Acquire) {
            break;
        }
        // Queued before a key / epoch switch: stale.
        if version != shared.keying_version.load(Ordering::Acquire) {
            continue;
        }
        // A new epoch (stream change) or session (reconnect) starts with a keyframe.
        if configured != Some((version, f.epoch)) {
            if !f.keyframe {
                shared.want_idr.store(true, Ordering::Release);
                continue;
            }
            let info = shared.infos.lock().unwrap().get(&f.epoch).cloned();
            let Some(info) = info else {
                shared.want_idr.store(true, Ordering::Release);
                continue;
            };
            if let Err(e) = decoder.configure(&info) {
                log::error!("decoder: {e:#}");
                set_state(&shared, "ended", Some("decoder"), Some(format!("{e:#}")));
                shared.stop.store(true, Ordering::Release);
                break;
            }
            configured = Some((version, f.epoch));
        }
        let pts = epoch0.elapsed().as_micros() as u64;
        if !decoder.decode(&f.data, f.keyframe, pts) {
            shared.want_idr.store(true, Ordering::Release);
            continue;
        }
        let mut s = shared.stats.lock().unwrap();
        if s.state != "streaming" {
            s.state = "streaming".into();
        }
    }
}

/// Percent of video datagrams to drop, from the `debug.aside.loss` system property (testing only).
fn debug_loss() -> u32 {
    debug_prop(c"debug.aside.loss").min(50)
}

/// A numeric `debug.aside.*` system property (`adb shell setprop`), 0 when unset. Testing only.
pub(crate) fn debug_prop(_name: &std::ffi::CStr) -> u32 {
    #[cfg(target_os = "android")]
    {
        let mut v = [0u8; 92];
        let n = unsafe { libc::__system_property_get(_name.as_ptr(), v.as_mut_ptr().cast()) };
        if n > 0 {
            return std::str::from_utf8(&v[..n as usize]).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        }
    }
    0
}
