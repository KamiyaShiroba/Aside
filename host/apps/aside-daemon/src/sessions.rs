//! Starts an `aside-session` process after each RTSP PLAY and stops it on /cancel, on a new
//! handshake, on "disconnect all" from the tray, or when the daemon exits.
//! Session events drive the tray icon and connect/disconnect notifications.

use std::net::IpAddr;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use aside_proto::clients::ClientStore;
use aside_proto::ipc::{SessionEvent, SessionStart};
use aside_proto::rtsp::StreamState;
use aside_proto::session::SharedSession;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::mpsc;

use crate::strings as s;
use crate::tray::{Tray, TrayCmd, TrayState};

pub enum ManagerCmd {
    DisconnectAll,
    Shutdown,
}

struct Running {
    child: Child,
    stdin: Option<ChildStdin>,
    device: String,
}

fn session_exe() -> PathBuf {
    if let Some(p) = std::env::var_os("ASIDE_SESSION_EXE") {
        return p.into();
    }
    std::env::current_exe().map(|p| p.with_file_name("aside-session.exe")).unwrap_or_else(|_| "aside-session.exe".into())
}

async fn spawn(start: &SessionStart, device: String, events: mpsc::UnboundedSender<(String, SessionEvent)>) -> Result<Running> {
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
    let mut line = serde_json::to_string(start)?;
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
                    let _ = events.send((dev.clone(), ev));
                }
                Err(_) => tracing::debug!("session stdout: {l}"),
            }
        }
    });
    tracing::info!("started session process (pid {:?}) for {device}", child.id());
    Ok(Running { child, stdin: Some(stdin), device })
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
    let (ev_tx, mut ev_rx) = mpsc::unbounded_channel::<(String, SessionEvent)>();
    let mut status = Status { tray, state: TrayState::default() };
    let mut running: Option<Running> = None;
    let mut tick = tokio::time::interval(Duration::from_millis(100));
    loop {
        tokio::select! {
            cmd = cmds.recv() => match cmd {
                Some(ManagerCmd::DisconnectAll) => {
                    if let Some(r) = running.take() {
                        tracing::info!("disconnect requested from tray");
                        stop(r).await;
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
                if let Some((device, ev)) = ev {
                    match ev {
                        SessionEvent::ControlConnected { peer } => {
                            tracing::info!("session: control connected ({peer})");
                            status.set(|s| { s.error = None; if !s.connected.contains(&device) { s.connected.push(device.clone()); } });
                            status.notify(&s::s("notify-connected"), &device);
                        }
                        SessionEvent::Streaming { description } => tracing::info!("session: streaming {description}"),
                        SessionEvent::Ended { reason } => {
                            tracing::info!("session: ended ({reason})");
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

        // Reap a session that ended on its own (client disconnected, error, crash).
        if let Some(r) = running.as_mut() {
            if let Ok(Some(st)) = r.child.try_wait() {
                tracing::info!("session process finished ({st})");
                let dev = r.device.clone();
                running = None;
                // In case it died without an Ended event.
                if status.state.connected.contains(&dev) {
                    status.set(|s| s.connected.retain(|d| d != &dev));
                }
            }
        }

        let current = launch.lock().unwrap().clone();
        // /cancel: the launch session is gone -> stop streaming.
        if current.is_none() {
            if let Some(r) = running.take() {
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
            stop(r).await;
        }
        let launch = current.unwrap();
        // Make the requested mode selectable on the virtual display (first time only; the
        // driver reload makes the virtual display flicker once). We never switch the mode
        // ourselves - that stays the user's choice in Windows settings (design §7.1).
        match crate::vdd::ensure_mode(stream.width, stream.height, stream.fps) {
            Ok(true) => {
                status.notify(&s::s("notify-mode-added"), &s::mode_added(stream.width, stream.height, stream.fps));
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            Ok(false) => {}
            Err(e) => tracing::warn!("could not update the virtual display modes: {e:#}"),
        }
        let paired = launch.client_cert_der.as_deref().and_then(|c| clients.is_paired_cert(c));
        let device = paired.as_ref().map(|c| c.name.clone()).unwrap_or_else(|| launch.client_ip.to_string());
        let cfg = settings.get();
        let input = aside_proto::ipc::InputOptions {
            view_only: paired.as_ref().is_some_and(|c| c.view_only),
            trackpad_speed: cfg.trackpad_speed,
            pen_cursor: cfg.pen_cursor,
        };
        let start = SessionStart { launch, stream, bind, input };
        match spawn(&start, device, ev_tx.clone()).await {
            Ok(r) => running = Some(r),
            Err(e) => {
                tracing::error!("could not start session: {e:#}");
                status.set(|s| s.error = Some(format!("{e:#}")));
                status.notify(&s::s("notify-session-failed"), &format!("{e:#}"));
            }
        }
    }
}
