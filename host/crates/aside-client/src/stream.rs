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
//! after 10 s the control connection is reopened and the stream restarted ("reconnecting");
//! 40 s after the last picture the stream gives up ("connection lost").

use std::collections::HashMap;
use std::net::{SocketAddr, UdpSocket};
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
        let _ = self.cmds.send(Msg::Stream(c));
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
        let _ = self.cmds.send(Msg::Options { view_only: Some(v), input_blocked: None, hide_cursor: None });
    }

    /// The tablet draws the cursor itself (trackpad / virtual mouse): keep it out of the picture.
    /// Remembered and sent again after a reconnect.
    pub fn set_hide_cursor(&self, h: bool) {
        self.shared.hide_cursor.store(h, Ordering::Release);
        let _ = self.cmds.send(Msg::Options { view_only: None, input_blocked: None, hide_cursor: Some(h) });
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
        stats: Mutex::new(StreamStats { state: "connecting".into(), ..Default::default() }),
        stop: AtomicBool::new(false),
        infos: Mutex::new(HashMap::new()),
        keying: Mutex::new(None),
        keying_version: AtomicU32::new(0),
        want_idr: AtomicBool::new(true),
        hide_cursor: AtomicBool::new(false),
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

/// No picture (not even heartbeats) for this long: reopen the connection.
const RECONNECT_AFTER: Duration = Duration::from_secs(10);
/// No picture for this long: give up.
const GIVE_UP_AFTER: Duration = Duration::from_secs(40);
/// Pause between reconnect attempts.
const RETRY_EVERY: Duration = Duration::from_secs(2);

/// An open control connection with a running session.
struct Conn {
    wr: tokio::io::WriteHalf<aside_proto::v1::client::ControlStream>,
    incoming: mpsc::UnboundedReceiver<Option<Msg>>,
    reader: tokio::task::JoinHandle<()>,
    addr: SocketAddr,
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
    shared.stats.lock().unwrap().input_blocked = welcome.input_blocked;
    write_msg(&mut tls, &Msg::Start(req.clone())).await?;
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
    Ok((Conn { wr, incoming, reader, addr }, info))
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
    udp.connect(SocketAddr::new(host.ip(), info.udp_port))?;
    // Input to its own port (older hosts: the video port).
    let input_port = if info.input_port != 0 { info.input_port } else { info.udp_port };
    shared.input_udp.connect(SocketAddr::new(host.ip(), input_port))?;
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
    Ok(())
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
        match run_conn(&mut conn, &udp, &shared, &mut cmds).await {
            Ok(Outcome::Stop) => {
                let _ = write_msg(&mut conn.wr, &Msg::Stop).await;
                break Ok(());
            }
            Ok(Outcome::Ended) => break Ok(()),
            Ok(Outcome::Lost) => {}
            Err(e) => break Err(e),
        }
        // Network trouble: keep the picture's place and reopen the session until the picture
        // has been gone for GIVE_UP_AFTER.
        log::info!("no picture for {} s, reconnecting", shared.since_video().as_secs());
        shared.stats.lock().unwrap().reconnecting = true;
        loop {
            if shared.stop.load(Ordering::Acquire) {
                break 'session Ok(());
            }
            if shared.since_video() > GIVE_UP_AFTER {
                set_state(&shared, "ended", Some("connectionLost"), Some("connection to the PC lost".into()));
                break 'session Ok(());
            }
            match open(core, host_id, &pinned, &req, &shared, false).await {
                Ok((c, info)) => {
                    log::info!("reconnected: {}x{}@{} (epoch {})", info.width, info.height, info.fps, info.epoch);
                    conn = c;
                    if let Err(e) = apply_info(&shared, &udp, conn.addr, info, true) {
                        break 'session Err(e);
                    }
                    send_feedback(&udp, &shared, media::KIND_KEEPALIVE);
                    // A new session on the PC: repeat the tablet's cursor choice.
                    if shared.hide_cursor.load(Ordering::Acquire) {
                        let _ = write_msg(&mut conn.wr, &Msg::Options { view_only: None, input_blocked: None, hide_cursor: Some(true) }).await;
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

/// Runs one control connection until the user stops, the PC ends the session, or the network
/// is lost (connection closed, or no picture for RECONNECT_AFTER).
async fn run_conn(conn: &mut Conn, udp: &UdpSocket, shared: &Shared, cmds: &mut mpsc::UnboundedReceiver<Msg>) -> Result<Outcome> {
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            _ = tick.tick() => {
                if shared.stop.load(Ordering::Acquire) {
                    return Ok(Outcome::Stop);
                }
                if shared.since_video() > RECONNECT_AFTER {
                    return Ok(Outcome::Lost);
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
                bytes += n as u64;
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
        if last_keepalive.elapsed() >= KEEPALIVE {
            send_feedback(&udp, &shared, media::KIND_KEEPALIVE);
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
