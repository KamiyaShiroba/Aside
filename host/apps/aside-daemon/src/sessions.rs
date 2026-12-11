//! Starts an `aside-session` process after each RTSP PLAY and stops it on /cancel, on a new
//! handshake, on "disconnect all" from the tray, or when the daemon exits.
//! Session events drive the tray icon and connect/disconnect notifications.

use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use aside_proto::clients::ClientStore;
use aside_proto::ipc::{AsideStart, InputOptions, SessionCmd, SessionEvent, SessionSpec, SessionStart};
use aside_proto::v1::msg::{ErrorCode, Msg, StartRequest, StreamChange, StreamInfo};
use aside_proto::settings::SettingsStore;
use aside_proto::rtsp::StreamState;
use aside_proto::session::SharedSession;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use base64::Engine;
use tokio::sync::mpsc;

use crate::strings as s;
use crate::tray::{Tray, TrayCmd, TrayState};

pub enum ManagerCmd {
    DisconnectAll,
    /// Settings or a device's "block input" changed: send the running session new options.
    InputChanged,
    /// An Aside client (paired, approved) asked to stream (docs/protocol-v1.md §5.1).
    StartAside {
        id: u64,
        device: String,
        cert: Vec<u8>,
        /// Tablet IP + its video port.
        client: SocketAddr,
        request: StartRequest,
        /// Messages for the tablet's control connection.
        out: mpsc::UnboundedSender<Msg>,
    },
    /// A control message from that client (stream change, options, stop).
    AsideMsg { id: u64, msg: Msg },
    /// Its control connection closed. The session waits LINGER for a `resume`.
    AsideClosed { id: u64 },
    /// A client takes over its session from a new control connection (design §6.1).
    ResumeAside {
        id: u64,
        cert: Vec<u8>,
        token: String,
        /// The tablet's address on the new path.
        client_ip: IpAddr,
        out: mpsc::UnboundedSender<Msg>,
        reply: tokio::sync::oneshot::Sender<std::result::Result<StreamInfo, ErrorCode>>,
    },
    /// The PC's addresses changed (sent to the tablet, which may move to a better path).
    HostAddrs(Vec<String>),
    Shutdown,
}

/// The control connection of the Aside client a session belongs to.
struct AsideLink {
    id: u64,
    out: mpsc::UnboundedSender<Msg>,
    /// Current parameters and epoch: a stream change starts a new session process with the
    /// next epoch (rebuilding the encoder inside one process proved unreliable with the NVIDIA
    /// MFT: hangs and access violations right after the restart).
    client: SocketAddr,
    request: StartRequest,
    epoch: u16,
    /// Resume token (in `started`); a new connection presenting it takes the session over.
    token: String,
    /// Latest parameters sent to the tablet (answer to `resume`).
    info: Option<StreamInfo>,
    /// The control connection is gone since then; the session waits LINGER for a `resume`.
    lost_at: Option<Instant>,
}

/// How long a session outlives its control connection, waiting for the tablet to come back
/// on the same or another network path (design §6.1).
const LINGER: Duration = Duration::from_secs(30);

struct Running {
    /// Identifies this process's events (a replaced process's late "ended" must be ignored).
    token: u64,
    child: Child,
    stdin: Option<ChildStdin>,
    device: String,
    /// Client certificate (DER), to look the device up again when its settings change.
    cert: Option<Vec<u8>>,
    input: InputOptions,
    /// Set for Aside protocol sessions (None = Moonlight).
    aside: Option<AsideLink>,
}

impl Running {
    /// Tells an Aside client its session is over (no-op for Moonlight).
    fn end(&self, reason: &str) {
        if let Some(a) = &self.aside {
            let _ = a.out.send(Msg::Ended { reason: reason.into() });
        }
    }

    fn is_aside(&self, id: u64) -> bool {
        self.aside.as_ref().is_some_and(|a| a.id == id)
    }
}

/// Input options for a device: global settings + the device's "block input".
fn input_options(settings: &SettingsStore, clients: &ClientStore, cert: Option<&[u8]>) -> InputOptions {
    let cfg = settings.get();
    InputOptions {
        // Moonlight clients have no view-only switch of their own; Aside clients send it (M3.3).
        view_only: false,
        block_input: cert.and_then(|c| clients.is_paired_cert(c)).is_some_and(|c| c.block_input),
        hide_cursor: false,
        detach_touch: false,
        ime: false,
        trackpad_speed: cfg.trackpad_speed,
        pen_cursor: cfg.pen_cursor,
        pen_input: if cfg.pen_input == aside_proto::settings::PenInputSetting::Wintab
            && crate::wintab::detect() == aside_proto::daemon_api::WintabStatus::Installed
        {
            aside_proto::settings::PenInputSetting::Wintab
        } else {
            aside_proto::settings::PenInputSetting::WindowsInk
        },
    }
}

/// Sends a command to a running session (one JSON line on its stdin).
async fn send_cmd(r: &mut Running, cmd: &SessionCmd) -> bool {
    let Some(stdin) = r.stdin.as_mut() else { return false };
    let Ok(mut line) = serde_json::to_string(cmd) else { return false };
    line.push('\n');
    match stdin.write_all(line.as_bytes()).await.and(stdin.flush().await) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("could not update the session: {e}");
            false
        }
    }
}

/// Sends new input options to a running session.
async fn push_input(r: &mut Running, input: InputOptions) {
    if send_cmd(r, &SessionCmd::Input(input.clone())).await {
        tracing::info!("sent new input options to the session of {}", r.device);
        r.input = input;
    }
}

/// Starts an Aside session process for `link` (its request and epoch) with a fresh key.
async fn spawn_aside(bind: IpAddr, link: AsideLink, input: InputOptions, device: String, cert: Vec<u8>, events: mpsc::UnboundedSender<(u64, String, SessionEvent)>) -> Result<Running> {
    // A new key per process: frame numbers (part of the nonce) start over in each one.
    let key: [u8; 16] = rand::random();
    let spec = SessionSpec::Aside(AsideStart {
        client: link.client,
        bind,
        request: link.request.clone(),
        key: base64::engine::general_purpose::STANDARD.encode(key),
        input,
        epoch: link.epoch,
    });
    spawn(&spec, device, Some(cert), Some(link), events).await
}

/// The tablet's adaptation stepped down (M4.3): tray notice, one a minute at most (it may take
/// several steps in a row). Not for the startup probe.
fn adapt_notice(status: &Status, last: &mut Option<Instant>, device: &str, c: &StreamChange) {
    let Some(reason) = c.reason.as_deref() else { return };
    tracing::info!("{device}: adaptation stepped down ({reason}, receiving {} kbps): {c:?}", c.measured_kbps.unwrap_or_default());
    if reason == "probe" || last.is_some_and(|t| t.elapsed() < Duration::from_secs(60)) {
        return;
    }
    *last = Some(Instant::now());
    let cause = s::s(if reason == "loss" { "adapt-cause-loss" } else { "adapt-cause-delay" });
    let (key, value) = if let (Some(w), Some(h)) = (c.width, c.height) {
        ("notify-adapt-resolution", format!("{w}×{h}"))
    } else if let Some(f) = c.fps {
        ("notify-adapt-fps", f.to_string())
    } else {
        ("notify-adapt-bitrate", (c.bitrate_kbps.unwrap_or_default() / 1000).to_string())
    };
    status.notify(&s::s("notify-adapt-title"), &s::t(key, &[("device", device.into()), ("cause", cause.into()), ("value", value.into())]));
}

/// Stream change: stops the session process and starts a new one with the changed request and
/// the next epoch. The tablet's control connection stays; it gets `streamChanged`.
async fn restart_aside(
    mut old: Running,
    change: Option<StreamChange>,
    bind: IpAddr,
    events: mpsc::UnboundedSender<(u64, String, SessionEvent)>,
) -> std::result::Result<Running, (mpsc::UnboundedSender<Msg>, anyhow::Error)> {
    let mut link = old.aside.take().expect("aside session");
    if let Some(c) = change {
        if let Some(w) = c.width { link.request.width = w; }
        if let Some(h) = c.height { link.request.height = h; }
        if let Some(f) = c.fps { link.request.fps = f; }
        if let Some(b) = c.bitrate_kbps { link.request.bitrate_kbps = b; }
        if let Some(t) = c.ten_bit { link.request.ten_bit = t; }
        if let Some(o) = c.orientation { link.request.orientation = Some(o); }
    }
    // The path was probed when the stream started; a new process for a stream change doesn't
    // probe again.
    link.request.probe_kbps = None;
    link.epoch = link.epoch.wrapping_add(1).max(2);
    tracing::info!(
        "stream change: cap {}x{}@{}, {} kbps -> new session process (epoch {})",
        link.request.width, link.request.height, link.request.fps, link.request.bitrate_kbps, link.epoch
    );
    let (device, cert, input) = (old.device.clone(), old.cert.clone().unwrap_or_default(), old.input.clone());
    let out = link.out.clone();
    stop(old).await;
    spawn_aside(bind, link, input, device, cert, events).await.map_err(|e| (out, e))
}

fn session_exe() -> PathBuf {
    if let Some(p) = std::env::var_os("ASIDE_SESSION_EXE") {
        return p.into();
    }
    std::env::current_exe().map(|p| p.with_file_name("aside-session.exe")).unwrap_or_else(|_| "aside-session.exe".into())
}

static NEXT_TOKEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

async fn spawn(spec: &SessionSpec, device: String, cert: Option<Vec<u8>>, aside: Option<AsideLink>, events: mpsc::UnboundedSender<(u64, String, SessionEvent)>) -> Result<Running> {
    let token = NEXT_TOKEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let exe = session_exe();
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut child = Command::new(&exe)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .kill_on_drop(true)
        .spawn()
        .with_context(|| format!("starting {}", exe.display()))?;
    let mut stdin = child.stdin.take().unwrap();
    let mut line = serde_json::to_string(spec)?;
    line.push('\n');
    stdin.write_all(line.as_bytes()).await?;
    stdin.flush().await?;

    // Session logs -> our log.
    let stderr = child.stderr.take().unwrap();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stderr).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            tracing::info!(target: "session", "{l}");
        }
    });
    // Session events -> manager.
    let stdout = child.stdout.take().unwrap();
    let dev = device.clone();
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        while let Ok(Some(l)) = lines.next_line().await {
            match serde_json::from_str::<SessionEvent>(&l) {
                Ok(ev) => {
                    let _ = events.send((token, dev.clone(), ev));
                }
                Err(_) => tracing::debug!("session stdout: {l}"),
            }
        }
    });
    tracing::info!("started session process (pid {:?}) for {device}", child.id());
    let input = match spec {
        SessionSpec::Gamestream(s) => s.input.clone(),
        SessionSpec::Aside(s) => s.input.clone(),
    };
    Ok(Running { token, child, stdin: Some(stdin), device, cert, input, aside })
}

/// Asks the session to end (closes its stdin), waits briefly, then kills it.
async fn stop(mut r: Running) {
    drop(r.stdin.take());
    match tokio::time::timeout(Duration::from_secs(2), r.child.wait()).await {
        Ok(Ok(st)) => tracing::info!("session process exited ({st})"),
        _ => {
            tracing::warn!("session process did not exit in time, killing it");
            let _ = r.child.kill().await;
        }
    }
}

struct Status {
    tray: Tray,
    state: TrayState,
}

impl Status {
    fn set(&mut self, f: impl FnOnce(&mut TrayState)) {
        f(&mut self.state);
        self.tray.send(TrayCmd::State(self.state.clone()));
    }
    fn notify(&self, title: &str, body: &str) {
        self.tray.send(TrayCmd::Notify { title: title.into(), body: body.into() });
    }
}

pub async fn run(
    launch: SharedSession,
    state: Arc<StreamState>,
    bind: IpAddr,
    clients: Arc<ClientStore>,
    settings: Arc<aside_proto::settings::SettingsStore>,
    tray: Tray,
    mut cmds: mpsc::UnboundedReceiver<ManagerCmd>,
) -> Result<()> {
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<(u64, String, SessionEvent)>();
    let mut status = Status { tray, state: TrayState::default() };
    let mut running: Option<Running> = None;
    // The PC's addresses, pushed to the tablet (HostAddrs).
    // Last "bitrate lowered" notice (rate-limited).
    let mut last_adapt_notice: Option<Instant> = None;
    let mut host_addrs: Vec<String> = Vec::new();
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                Some(ManagerCmd::DisconnectAll) => {
                    if let Some(r) = running.take() {
                        tracing::info!("disconnect requested from tray");
                        r.end("disconnected on the PC");
                        stop(r).await;
                    }
                    continue;
                }
                Some(ManagerCmd::StartAside { id, device, cert, client, request, out }) => {
                    if let Some(r) = running.take() {
                        tracing::info!("new session from {device}, replacing the running one");
                        r.end("replaced");
                        stop(r).await;
                    }
                    // Count the tablet as connected right away: the mouse guard lifts now, not
                    // after the session process and encoder have started (~0.5 s later).
                    status.set(|s| { s.error = None; if !s.connected.contains(&device) { s.connected.push(device.clone()); } });
                    // The tablet's native mode must be selectable on the virtual display, and an
                    // HDR tablet's luminance goes into the virtual display's EDID (M5.2). Both
                    // change only the first time, so the display flickers once.
                    let edid = request.hdr.as_ref().map(crate::edid::for_tablet);
                    match crate::vdd::ensure(request.width, request.height, request.fps, edid.as_deref()) {
                        Ok(c) => {
                            if c.mode {
                                status.notify(&s::s("notify-mode-added"), &s::mode_added(request.width, request.height, request.fps));
                            }
                            if let (true, Some((max, _, _))) = (c.edid, edid.as_deref().and_then(crate::edid::luminance)) {
                                tracing::info!("virtual display EDID set for {device}: max {max:.0} nits");
                                status.notify(&s::s("notify-hdr-range"), &s::hdr_range(&device, max));
                            }
                            if let Some(before) = c.before {
                                crate::vdd::restore(before).await;
                            } else if c.any() {
                                tokio::time::sleep(Duration::from_secs(3)).await;
                            }
                        }
                        Err(e) => tracing::warn!("could not update the virtual display: {e:#}"),
                    }
                    let mut input = input_options(&settings, &clients, Some(&cert));
                    input.view_only = request.view_only;
                    let token = hex::encode(rand::random::<[u8; 16]>());
                    let link = AsideLink { id, out: out.clone(), client, request, epoch: 1, token, info: None, lost_at: None };
                    match spawn_aside(bind, link, input, device.clone(), cert, ev_tx.clone()).await {
                        Ok(r) => running = Some(r),
                        Err(e) => {
                            tracing::error!("could not start session: {e:#}");
                            status.set(|s| s.connected.retain(|d| d != &device));
                            let _ = out.send(Msg::Error { code: ErrorCode::Busy, message: format!("{e:#}") });
                        }
                    }
                    continue;
                }
                Some(ManagerCmd::AsideMsg { id, msg }) => {
                    let Some(r) = running.as_mut().filter(|r| r.is_aside(id)) else { continue };
                    match msg {
                        // Probe request (M4.3 recovery): the running session sends the burst.
                        Msg::Stream(change) if change.probe_only() => {
                            send_cmd(r, &SessionCmd::Stream(change)).await;
                        }
                        // Bitrate only (the tablet's adaptation, or its bitrate setting): the running
                        // encoder takes it (M4.3).
                        Msg::Stream(change) if change.bitrate_only() => {
                            let kbps = change.bitrate_kbps.unwrap_or_default();
                            if let Some(a) = r.aside.as_mut() {
                                a.request.bitrate_kbps = kbps;
                            }
                            adapt_notice(&status, &mut last_adapt_notice, &r.device, &change);
                            send_cmd(r, &SessionCmd::Stream(change)).await;
                        }
                        Msg::Stream(change) => {
                            adapt_notice(&status, &mut last_adapt_notice, &r.device, &change);
                            let old = running.take().unwrap();
                            match restart_aside(old, Some(change), bind, ev_tx.clone()).await {
                                Ok(r) => running = Some(r),
                                Err((out, e)) => {
                                    tracing::error!("could not restart the session: {e:#}");
                                    let _ = out.send(Msg::Ended { reason: format!("error: {e:#}") });
                                }
                            }
                        }
                        Msg::Options { view_only, hide_cursor, detach_touch, .. } => {
                            let mut input = r.input.clone();
                            if let Some(v) = view_only { input.view_only = v; }
                            if let Some(h) = hide_cursor { input.hide_cursor = h; }
                            if let Some(d) = detach_touch { input.detach_touch = d; }
                            push_input(r, input).await;
                        }
                        Msg::ImeActive { active } => {
                            let mut input = r.input.clone();
                            input.ime = active;
                            push_input(r, input).await;
                        }
                        Msg::Stop => {
                            tracing::info!("{} ended the session", r.device);
                            let r = running.take().unwrap();
                            let dev = r.device.clone();
                            stop(r).await;
                            status.set(|s| s.connected.retain(|d| d != &dev));
                        }
                        other => tracing::debug!("ignoring client message {other:?}"),
                    }
                    continue;
                }
                Some(ManagerCmd::AsideClosed { id }) => {
                    if let Some(a) = running.as_mut().filter(|r| r.is_aside(id)).and_then(|r| r.aside.as_mut()) {
                        tracing::info!("control connection closed; keeping the session {} s for the tablet to resume", LINGER.as_secs());
                        a.lost_at = Some(Instant::now());
                    }
                    continue;
                }
                Some(ManagerCmd::ResumeAside { id, cert, token, client_ip, out, reply }) => {
                    let ok = running.as_mut().filter(|r| r.cert.as_deref() == Some(&cert[..])).and_then(|r| r.aside.as_mut()).filter(|a| !token.is_empty() && a.token == token);
                    match ok.and_then(|a| a.info.clone().map(|i| (a, i))) {
                        Some((a, mut info)) => {
                            let gap = a.lost_at.map(|t| format!("{} ms after the old connection closed", t.elapsed().as_millis())).unwrap_or_else(|| "old connection still open".into());
                            tracing::info!("session resumed from {client_ip} ({gap})");
                            a.id = id;
                            a.out = out.clone();
                            a.client = SocketAddr::new(client_ip, a.client.port());
                            a.lost_at = None;
                            info.resume = a.token.clone();
                            let _ = reply.send(Ok(info));
                            let _ = out.send(Msg::HostAddrs { addrs: host_addrs.clone() });
                        }
                        None => {
                            let _ = reply.send(Err(ErrorCode::SessionGone));
                        }
                    }
                    continue;
                }
                Some(ManagerCmd::HostAddrs(addrs)) => {
                    host_addrs = addrs;
                    if let Some(a) = running.as_ref().and_then(|r| r.aside.as_ref()).filter(|a| a.lost_at.is_none()) {
                        let _ = a.out.send(Msg::HostAddrs { addrs: host_addrs.clone() });
                    }
                    continue;
                }
                Some(ManagerCmd::InputChanged) => {
                    if let Some(r) = running.as_mut() {
                        let mut input = input_options(&settings, &clients, r.cert.as_deref());
                        // The tablet's own choices stay as it set them.
                        input.view_only = r.input.view_only;
                        input.hide_cursor = r.input.hide_cursor;
                        input.detach_touch = r.input.detach_touch;
                        input.ime = r.input.ime;
                        if let Some(a) = &r.aside {
                            if input.block_input != r.input.block_input {
                                let _ = a.out.send(Msg::Options { view_only: None, input_blocked: Some(input.block_input), hide_cursor: None, detach_touch: None });
                            }
                        }
                        if serde_json::to_string(&input).ok() != serde_json::to_string(&r.input).ok() {
                            push_input(r, input).await;
                        }
                    }
                    continue;
                }
                Some(ManagerCmd::Shutdown) | None => {
                    if let Some(r) = running.take() {
                        stop(r).await;
                    }
                    return Ok(());
                }
            },
            ev = ev_rx.recv() => {
                if let Some((token, device, ev)) = ev {
                    // Events of a process that was replaced (stream change) or stopped.
                    if running.as_ref().is_none_or(|r| r.token != token) {
                        tracing::debug!("ignoring event of an old session process: {ev:?}");
                        continue;
                    }
                    match ev {
                        SessionEvent::ControlConnected { peer } => {
                            tracing::info!("session: control connected ({peer})");
                            status.set(|s| { s.error = None; if !s.connected.contains(&device) { s.connected.push(device.clone()); } });
                            status.notify(&s::s("notify-connected"), &s::t("notify-connected-body", &[("device", device.as_str().into())]));
                        }
                        SessionEvent::Streaming { description } => tracing::info!("session: streaming {description}"),
                        SessionEvent::AsideStarted(info) => {
                            tracing::info!("session: aside stream {}x{}@{} {} (epoch {})", info.width, info.height, info.fps, info.codec, info.epoch);
                            if let Some(a) = running.as_mut().and_then(|r| r.aside.as_mut()) {
                                let mut info = info;
                                info.resume = a.token.clone();
                                a.info = Some(info.clone());
                                if info.epoch <= 1 {
                                    let _ = a.out.send(Msg::Started(info));
                                    let _ = a.out.send(Msg::HostAddrs { addrs: host_addrs.clone() });
                                    status.notify(&s::s("notify-connected"), &s::t("notify-connected-body", &[("device", device.as_str().into())]));
                                } else {
                                    let _ = a.out.send(Msg::StreamChanged(info));
                                }
                            }
                        }
                        SessionEvent::AsideBitrate { kbps } => {
                            if let Some(info) = running.as_mut().and_then(|r| r.aside.as_mut()).and_then(|a| a.info.as_mut()) {
                                info.bitrate_kbps = kbps;
                            }
                        }
                        SessionEvent::AsideStreamChanged(info) => {
                            if let Some(a) = running.as_mut().and_then(|r| r.aside.as_mut()) {
                                a.info = Some(StreamInfo { resume: a.token.clone(), ..info.clone() });
                                let _ = a.out.send(Msg::StreamChanged(info));
                            }
                        }
                        SessionEvent::Cursor(c) => {
                            if let Some(a) = running.as_ref().and_then(|r| r.aside.as_ref()) {
                                let _ = a.out.send(Msg::Cursor(c));
                            }
                        }
                        SessionEvent::Ime(s) => {
                            if let Some(a) = running.as_ref().and_then(|r| r.aside.as_ref()) {
                                let _ = a.out.send(Msg::Ime(s));
                            }
                        }
                        SessionEvent::AsideRestart { reason } => {
                            tracing::info!("session asks for a restart ({reason})");
                            let old = running.take().unwrap();
                            match restart_aside(old, None, bind, ev_tx.clone()).await {
                                Ok(r) => running = Some(r),
                                Err((out, e)) => {
                                    tracing::error!("could not restart the session: {e:#}");
                                    let _ = out.send(Msg::Ended { reason: format!("error: {e:#}") });
                                }
                            }
                        }
                        SessionEvent::Ended { reason } => {
                            tracing::info!("session: ended ({reason})");
                            if let Some(r) = running.as_ref().filter(|r| r.device == device) {
                                r.end(&reason);
                            }
                            if reason.starts_with("error") {
                                status.set(|s| { s.connected.retain(|d| d != &device); s.error = Some(reason.clone()); });
                                status.notify(&s::s("notify-session-failed"), &reason);
                            } else {
                                status.set(|s| s.connected.retain(|d| d != &device));
                                status.notify(&s::s("notify-disconnected"), &device);
                            }
                        }
                    }
                }
                continue;
            }
            _ = tick.tick() => {}
        }

        // The tablet did not come back in time.
        if running.as_ref().and_then(|r| r.aside.as_ref()).and_then(|a| a.lost_at).is_some_and(|t| t.elapsed() > LINGER) {
            let r = running.take().unwrap();
            tracing::info!("{} did not resume within {} s, stopping the session", r.device, LINGER.as_secs());
            let dev = r.device.clone();
            stop(r).await;
            status.set(|s| s.connected.retain(|d| d != &dev));
            status.notify(&s::s("notify-disconnected"), &dev);
        }

        // Reap a session that ended on its own (client disconnected, error, crash).
        if let Some(r) = running.as_mut() {
            if let Ok(Some(st)) = r.child.try_wait() {
                tracing::info!("session process finished ({st})");
                let dev = r.device.clone();
                // Died without a proper "ended" (crash): an "error" reason makes the tablet
                // start the session again instead of giving up.
                if st.success() {
                    r.end("session ended");
                } else {
                    r.end(&format!("error: session process exited ({st})"));
                }
                running = None;
                // In case it died without an Ended event.
                if status.state.connected.contains(&dev) {
                    status.set(|s| s.connected.retain(|d| d != &dev));
                }
            }
        }

        let current = launch.lock().unwrap().clone();
        // /cancel: the launch session is gone -> stop streaming (Moonlight sessions only).
        if current.is_none() {
            if let Some(r) = running.take_if(|r| r.aside.is_none()) {
                tracing::info!("launch cancelled, stopping session");
                stop(r).await;
            }
            continue;
        }

        // A completed handshake (PLAY) is consumed exactly once.
        let played = std::mem::replace(&mut *state.played.lock().unwrap(), false);
        if !played {
            continue;
        }
        let Some(stream) = state.announced.lock().unwrap().clone() else {
            tracing::warn!("PLAY without ANNOUNCE, ignoring");
            continue;
        };
        if let Some(r) = running.take() {
            tracing::info!("new handshake while a session is running, replacing it");
            r.end("replaced");
            stop(r).await;
        }
        let launch = current.unwrap();
        // Make the requested mode selectable on the virtual display (first time only; the
        // driver reload makes the virtual display flicker once). We never switch the mode
        // ourselves - that stays the user's choice in Windows settings (design §7.1).
        match crate::vdd::ensure(stream.width, stream.height, stream.fps, None).map(|c| c.mode) {
            Ok(true) => {
                status.notify(&s::s("notify-mode-added"), &s::mode_added(stream.width, stream.height, stream.fps));
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            Ok(false) => {}
            Err(e) => tracing::warn!("could not update the virtual display modes: {e:#}"),
        }
        let paired = launch.client_cert_der.as_deref().and_then(|c| clients.is_paired_cert(c));
        let device = paired.as_ref().map(|c| c.name.clone()).unwrap_or_else(|| launch.client_ip.to_string());
        let cert = launch.client_cert_der.clone();
        let input = input_options(&settings, &clients, cert.as_deref());
        let spec = SessionSpec::Gamestream(SessionStart { launch, stream, bind, input });
        match spawn(&spec, device, cert, None, ev_tx.clone()).await {
            Ok(r) => running = Some(r),
            Err(e) => {
                tracing::error!("could not start session: {e:#}");
                status.set(|s| s.error = Some(format!("{e:#}")));
                status.notify(&s::s("notify-session-failed"), &format!("{e:#}"));
            }
        }
    }
}
