//! Local API for the settings app: named pipe `\\.\pipe\aside-daemon`, JSON lines
//! (`aside_proto::daemon_api`). Only local clients; the pipe's default security lets other
//! users read but not write, so only this user (and SYSTEM/admins) can send requests.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use anyhow::{Context, Result};
use aside_proto::clients::ClientStore;
use aside_proto::daemon_api::{Device, HdrSwitch, Language, LastPaired, Pairing, Request, Response, State, PIPE_NAME};
use aside_proto::settings::{Settings, SettingsStore};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

use crate::tray::{Tray, TrayCmd, TrayEvent};

#[derive(Clone)]
pub struct Api {
    pub settings: Arc<SettingsStore>,
    pub clients: Arc<ClientStore>,
    pub tray: Tray,
    tray_events: tokio::sync::mpsc::UnboundedSender<TrayEvent>,
    v1: Arc<crate::v1host::V1Host>,
    sessions: tokio::sync::mpsc::UnboundedSender<crate::sessions::ManagerCmd>,
    updater: crate::update::UpdateChecker,
    recall_ok: Arc<AtomicBool>,
}

impl Api {
    pub fn new(
        settings: Arc<SettingsStore>,
        clients: Arc<ClientStore>,
        tray: Tray,
        tray_events: tokio::sync::mpsc::UnboundedSender<TrayEvent>,
        v1: Arc<crate::v1host::V1Host>,
        sessions: tokio::sync::mpsc::UnboundedSender<crate::sessions::ManagerCmd>,
        updater: crate::update::UpdateChecker,
    ) -> Self {
        Self { settings, clients, tray, tray_events, v1, sessions, updater, recall_ok: Arc::new(AtomicBool::new(true)) }
    }

    /// Applies settings that take effect immediately (language, mouse guard, shortcut, auto-start).
    pub async fn apply(&self, s: &Settings) {
        let lang = aside_i18n::set_language(s.language.as_deref());
        let ok = self.tray.apply(s.mouse_guard, s.recall_hotkey.clone()).await;
        self.recall_ok.store(ok, Ordering::Relaxed);
        if let Err(e) = crate::autostart::set_enabled(s.auto_start) {
            tracing::warn!("could not update auto-start: {e:#}");
        }
        tracing::info!(
            "settings applied: language {lang}, mouse guard {}, recall {}, trackpad x{}, pen cursor {:?}, pen input {:?}, auto start {}, silent start {}",
            s.mouse_guard,
            s.recall_hotkey.as_ref().map(|h| h.label()).unwrap_or_else(|| "off".into()),
            s.trackpad_speed,
            s.pen_cursor,
            s.pen_input,
            s.auto_start,
            s.silent_start
        );
    }

    fn hdr_switch(&self) -> Option<HdrSwitch> {
        if !self.clients.list().iter().any(|c| c.hdr) {
            return None;
        }
        match aside_media::gpu::hdr_state(&crate::vdd::display()?) {
            Some((true, on)) => Some(HdrSwitch { on }),
            _ => None,
        }
    }

    fn state(&self) -> State {
        let connected = self.tray.state().connected;
        let devices = self
            .clients
            .list()
            .into_iter()
            .map(|c| Device {
                connected: connected.contains(&c.name),
                paired_at: c.paired_at.parse().ok(),
                id: c.cert_der_hex,
                name: c.name,
                trusted: c.trusted,
                block_input: c.block_input,
            })
            .collect();
        State {
            settings: self.settings.get(),
            devices,
            language: aside_i18n::current_language().to_string(),
            languages: aside_i18n::LANGUAGES.iter().map(|(t, n, _)| Language { tag: t.to_string(), name: n.to_string() }).collect(),
            recall_hotkey_ok: self.recall_ok.load(Ordering::Relaxed),
            version: env!("CARGO_PKG_VERSION").to_string(),
            pairing: self.v1.pairing_view().map(|p| Pairing { qr: p.qr, code: p.code, expires_at: p.expires_at, code_usable: p.code_usable }),
            last_paired: self.v1.last_paired().map(|(name, at)| LastPaired { name, at }),
            hdr: self.hdr_switch(),
            wintab: crate::wintab::detect(),
            update: self.updater.state(),
        }
    }

    async fn handle(&self, req: Request) -> Result<()> {
        match req {
            Request::GetState => {}
            Request::SetSettings { settings } => {
                crate::autostart::set_enabled(settings.auto_start)?;
                let s = self.settings.set(settings)?;
                self.apply(&s).await;
                let _ = self.sessions.send(crate::sessions::ManagerCmd::InputChanged);
            }
            Request::SetTrusted { id, trusted } => {
                anyhow::ensure!(self.clients.set_trusted(&id, trusted)?, "unknown device");
                self.sync_devices();
            }
            Request::SetBlockInput { id, block_input } => {
                anyhow::ensure!(self.clients.set_block_input(&id, block_input)?, "unknown device");
                let _ = self.sessions.send(crate::sessions::ManagerCmd::InputChanged);
            }
            Request::SetHdr { on } => {
                let m = crate::vdd::display().ok_or_else(|| anyhow::anyhow!("virtual display not found"))?;
                aside_media::gpu::set_hdr(&m, on)?;
                tracing::info!("virtual display HDR {} (from settings)", if on { "on" } else { "off" });
            }
            Request::InstallWintab => {
                tokio::task::spawn_blocking(crate::wintab::install).await??;
                let mut s = self.settings.get();
                s.pen_input = aside_proto::settings::PenInputSetting::Wintab;
                let s = self.settings.set(s)?;
                self.apply(&s).await;
                let _ = self.sessions.send(crate::sessions::ManagerCmd::InputChanged);
            }
            Request::UninstallWintab => {
                tokio::task::spawn_blocking(crate::wintab::uninstall).await??;
                let mut s = self.settings.get();
                s.pen_input = aside_proto::settings::PenInputSetting::WindowsInk;
                let s = self.settings.set(s)?;
                self.apply(&s).await;
                let _ = self.sessions.send(crate::sessions::ManagerCmd::InputChanged);
            }
            Request::StartPairing => self.v1.start_pairing(),
            Request::StopPairing => self.v1.stop_pairing(),
            Request::Unpair { id } => {
                let name = self.clients.list().into_iter().find(|c| c.cert_der_hex == id).map(|c| c.name);
                anyhow::ensure!(self.clients.unpair(&id)?, "unknown device");
                tracing::info!("unpaired {} (from settings)", name.unwrap_or_default());
                self.sync_devices();
            }
            Request::Quit => {
                tracing::info!("quit requested from settings");
                let _ = self.tray_events.send(TrayEvent::Quit);
            }
            Request::CheckUpdate => {
                self.updater.check(true).await;
            }
            Request::OpenUpdate => {
                self.updater.open_update_page()?;
            }
        }
        Ok(())
    }

    /// The tray's device list also polls every second; this just makes it immediate.
    fn sync_devices(&self) {
        let list = self
            .clients
            .list()
            .into_iter()
            .map(|c| crate::tray::DeviceEntry { id: c.cert_der_hex, name: c.name, trusted: c.trusted })
            .collect();
        self.tray.send(TrayCmd::Devices(list));
    }

    async fn respond(&self, line: &str) -> Response {
        let result = match serde_json::from_str::<Request>(line) {
            Ok(req) => self.handle(req).await,
            Err(e) => Err(anyhow::anyhow!("bad request: {e}")),
        };
        match result {
            Ok(()) => Response { ok: true, error: None, state: Some(self.state()) },
            Err(e) => Response { ok: false, error: Some(format!("{e:#}")), state: Some(self.state()) },
        }
    }
}

async fn serve_client(api: Api, pipe: NamedPipeServer) -> Result<()> {
    let (r, mut w) = tokio::io::split(pipe);
    let mut lines = BufReader::new(r).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        let resp = api.respond(&line).await;
        let mut out = serde_json::to_string(&resp)?;
        out.push('\n');
        w.write_all(out.as_bytes()).await?;
    }
    Ok(())
}

pub async fn serve(api: Api, ready: Option<tokio::sync::oneshot::Sender<()>>) -> Result<()> {
    // first_pipe_instance: fail instead of joining a pipe someone else created first.
    let mut server = ServerOptions::new().first_pipe_instance(true).reject_remote_clients(true).create(PIPE_NAME).context("creating the settings pipe")?;
    tracing::info!("settings API on {PIPE_NAME}");
    if let Some(tx) = ready {
        let _ = tx.send(());
    }
    loop {
        server.connect().await?;
        let client = server;
        server = ServerOptions::new().reject_remote_clients(true).create(PIPE_NAME)?;
        let api = api.clone();
        tokio::spawn(async move {
            if let Err(e) = serve_client(api, client).await {
                tracing::debug!("settings client: {e:#}");
            }
        });
    }
}

