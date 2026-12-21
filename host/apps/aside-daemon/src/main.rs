//! aside-daemon: the always-running part of the host.
//! Discovery (mDNS), pairing and launch (HTTP/HTTPS), RTSP handshake, tray icon. No GPU, no
//! encoder: after the handshake it starts an `aside-session` process that does the streaming.
//!
//! No console window: logs go to %LOCALAPPDATA%\Aside\logs\aside-YYYY-MM-DD.log (rotated by
//! day/size and pruned by age/total size), or to the terminal when started from one.
#![windows_subsystem = "windows"]

use std::net::IpAddr;
use std::sync::Arc;

use anyhow::Result;
use aside_proto::clients::ClientStore;
use aside_proto::identity::{data_dir, Identity};
use aside_proto::nvhttp::{HostConfig, NvHttp, SCM_H264, SCM_HEVC};
use aside_proto::rtsp::StreamState;
use rsa::pkcs8::EncodePrivateKey;
use tokio::sync::mpsc;
// Moonlight compatibility (cargo feature `gamestream-compat`).
#[cfg(feature = "gamestream-compat")]
use {
    aside_proto::http::{serve_http, serve_https, Handler},
    aside_proto::nvhttp::RTSP_PORT,
    aside_proto::rtsp::{serve_pings, serve_rtsp, RtspServer, AUDIO_PORT},
    std::net::SocketAddr,
    tokio::net::{TcpListener, UdpSocket},
};

mod api;
mod autostart;
mod v1host;
mod desktop;
mod edid;
mod logrot;
mod sessions;
mod strings;
mod toast;
mod tray;
mod update;
mod usblink;
mod vdd;
mod wintab;

use sessions::ManagerCmd;
use tray::{Tray, TrayCmd, TrayEvent};

fn init_logging() -> std::path::PathBuf {
    use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
    let log_dir = data_dir("logs");
    let filter = tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    // Started from a terminal: log there. Otherwise: log file.
    if unsafe { AttachConsole(ATTACH_PARENT_PROCESS) }.is_ok() {
        tracing_subscriber::fmt().with_env_filter(filter).with_writer(std::io::stderr).init();
    } else {
        match logrot::RollingLog::open(log_dir.clone(), logrot::LogConfig::default()) {
            Ok(w) => tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).with_writer(std::sync::Mutex::new(w)).init(),
            Err(_) => tracing_subscriber::fmt().with_env_filter(filter).with_ansi(false).init(),
        }
    }
    log_dir
}

/// One daemon per user session.
fn single_instance() -> bool {
    use windows::core::w;
    use windows::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
    use windows::Win32::System::Threading::CreateMutexW;
    unsafe {
        let h = CreateMutexW(None, true, w!("Local\\AsideDaemon"));
        let already = GetLastError() == ERROR_ALREADY_EXISTS;
        // Leak the handle: the mutex lives as long as the process.
        std::mem::forget(h);
        !already
    }
}

/// Manual-reset Win32 event signalled when the daemon exits so `aside-settings.exe` closes too.
struct QuitSignal(windows::Win32::Foundation::HANDLE);

impl QuitSignal {
    fn create() -> Option<Self> {
        use windows::core::PCWSTR;
        use windows::Win32::System::Threading::{CreateEventW, ResetEvent};
        let name: Vec<u16> = aside_proto::daemon_api::QUIT_EVENT_NAME.encode_utf16().chain([0]).collect();
        unsafe {
            let h = CreateEventW(None, true, false, PCWSTR(name.as_ptr())).ok()?;
            let _ = ResetEvent(h);
            Some(Self(h))
        }
    }

    fn signal(&self) {
        use windows::Win32::System::Threading::SetEvent;
        unsafe {
            let _ = SetEvent(self.0);
        }
    }
}

impl Drop for QuitSignal {
    fn drop(&mut self) {
        self.signal();
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn message_box(text: &str) {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK};
    let t: Vec<u16> = text.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(None, PCWSTR(t.as_ptr()), w!("Aside"), MB_OK | MB_ICONINFORMATION);
    }
}

/// Starts the settings app (next to this exe; it is single-instance itself).
fn open_settings(args: &[&str]) {
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("aside-settings.exe")));
    let exe = std::env::var_os("ASIDE_SETTINGS_EXE").map(Into::into).or(exe);
    match exe.map(|p| std::process::Command::new(&p).args(args).spawn().map_err(|e| (p, e))) {
        Some(Ok(_)) => {}
        Some(Err((p, e))) => tracing::error!("could not start {}: {e}", p.display()),
        None => tracing::error!("settings app not found"),
    }
}

#[tokio::main]
async fn main() -> Result<()> {
    // Physical pixels everywhere (virtual display rectangle, mouse guard, window recall, dialogs).
    unsafe {
        use windows::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let silent = args.iter().any(|a| a == "--silent");
    let pair = args.iter().any(|a| a == "--pair");

    let log_dir = init_logging();
    toast::init();
    if !single_instance() {
        // Already running in the tray: bring up the settings window instead of showing a dialog.
        if pair {
            open_settings(&["--pair"]);
        } else if !silent {
            open_settings(&[]);
        }
        return Ok(());
    }
    let _quit_signal = QuitSignal::create();
    if let Err(e) = run(log_dir, silent, pair, &_quit_signal).await {
        tracing::error!("daemon failed: {e:#}");
        message_box(&format!("Aside: {e:#}"));
        return Err(e);
    }
    Ok(())
}

async fn run(log_dir: std::path::PathBuf, silent: bool, pair: bool, quit_signal: &Option<QuitSignal>) -> Result<()> {
    // Same data folder as the M1 dev host, so already-paired tablets stay paired.
    let dir = data_dir("devhost");
    let identity = Arc::new(Identity::load_or_create(&dir)?);
    let clients = Arc::new(ClientStore::load(dir.join("paired.json"))?);
    let settings = Arc::new(aside_proto::settings::SettingsStore::load(dir.join("settings.json")));
    aside_i18n::set_language(settings.get().language.as_deref());
    let hostname = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Aside".into());
    tracing::info!("host {hostname}, uniqueid {}, data in {}", identity.unique_id, dir.display());
    for c in clients.list() {
        tracing::info!("paired client: {}", c.name);
    }

    // The virtual display must render on the GPU that encodes (design §4.6).
    match vdd::best_gpu() {
        Some(gpu) => match vdd::ensure_gpu(&gpu) {
            Ok(true) => tracing::info!("virtual display moved to {gpu}"),
            Ok(false) => tracing::info!("virtual display renders on {gpu}"),
            Err(e) => tracing::warn!("could not check the virtual display GPU: {e:#}"),
        },
        None => tracing::warn!("no hardware GPU found"),
    }

    let (tray_tx, mut tray_rx) = mpsc::unbounded_channel::<TrayEvent>();
    let tray = Tray::start(tray_tx.clone());
    // Commands to the session manager (started further down).
    let (mgr_tx, mgr_rx) = mpsc::unbounded_channel::<ManagerCmd>();
    let v1 = Arc::new(v1host::V1Host::new(
        identity.unique_id.clone(),
        hostname.clone(),
        aside_proto::v1::fingerprint(&identity.cert_der),
        clients.clone(),
        tray.clone(),
        mgr_tx.clone(),
    ));
    let updater = update::UpdateChecker::new(tray.clone());
    updater.spawn_background();
    let api = api::Api::new(settings.clone(), clients.clone(), tray.clone(), tray_tx, v1.clone(), mgr_tx.clone(), updater.clone());
    let initial_settings = settings.get();
    api.apply(&initial_settings).await;
    let (api_ready_tx, api_ready_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        // Streaming still works without it; only the settings app can't connect.
        if let Err(e) = api::serve(api, Some(api_ready_tx)).await {
            tracing::error!("settings API stopped: {e:#}");
        }
    });
    let _ = api_ready_rx.await;
    if pair {
        open_settings(&["--pair"]);
    } else if !silent && !initial_settings.silent_start {
        open_settings(&[]);
    }

    let codecs = SCM_H264 | SCM_HEVC;
    let cfg = HostConfig { hostname: hostname.clone(), http_port: 47989, https_port: 47984, codec_support: codecs };
    let (nv, mut pin_rx) = NvHttp::new(cfg, identity.clone(), clients.clone());
    #[cfg(feature = "gamestream-compat")]
    let handler: Handler = {
        let nv = nv.clone();
        Arc::new(move |req| Box::pin(nv.clone().handle(req)))
    };

    // ASIDE_BIND=127.0.0.1 + ASIDE_NO_MDNS=1 for local smoke tests (no firewall prompt).
    let bind: IpAddr = std::env::var("ASIDE_BIND").ok().and_then(|s| s.parse().ok()).unwrap_or([0, 0, 0, 0].into());
    let key_der = identity.key.to_pkcs8_der()?.as_bytes().to_vec();
    // Moonlight compatibility layer (GameStream: `_nvstream` advertisement, HTTP/HTTPS pairing
    // and launch, RTSP): only in developer builds with the cargo feature `gamestream-compat`
    // (design §5.1). The Aside app uses its own protocol (docs/protocol-v1.md).
    #[allow(unused_mut)]
    let mut listeners: Vec<tokio::task::JoinHandle<Result<()>>> = Vec::new();
    #[cfg(feature = "gamestream-compat")]
    let _mdns = {
        tracing::info!("Moonlight compatibility on (built with gamestream-compat)");
        listeners.push(tokio::spawn(serve_http(SocketAddr::new(bind, 47989), handler.clone())));
        listeners.push(tokio::spawn(serve_https(SocketAddr::new(bind, 47984), identity.cert_der.clone(), key_der.clone(), handler)));
        if std::env::var_os("ASIDE_NO_MDNS").is_none() { Some(aside_proto::mdns::advertise(&hostname, 47989)?) } else { None }
    };

    // Aside protocol v1 (docs/protocol-v1.md): control port + `_aside._tcp` advertisement.
    let v1_listener = aside_proto::v1::server::bind(bind, aside_proto::v1::DEFAULT_PORT).await?;
    let v1_port = v1_listener.local_addr()?.port();
    v1.port.store(v1_port, std::sync::atomic::Ordering::Relaxed);
    let v1_fp = v1.fingerprint.clone();
    let v1_tls = aside_proto::v1::tls::server_config(identity.cert_der.clone(), key_der.clone())?;
    let v1_info: Arc<dyn aside_proto::v1::server::HostInfo> = v1.clone();
    tokio::spawn(async move {
        if let Err(e) = aside_proto::v1::server::serve(v1_listener, v1_tls, v1_info).await {
            tracing::error!("Aside control server stopped: {e:#}");
        }
    });
    let _v1_mdns = if std::env::var_os("ASIDE_NO_MDNS").is_none() { Some(aside_proto::v1::discovery::advertise(&hostname, &identity.unique_id, &v1_fp, v1_port)?) } else { None };

    // RTSP handshake. Audio pings are just absorbed (audio is off by default).
    let state = Arc::new(StreamState::default());
    #[cfg(feature = "gamestream-compat")]
    {
        let rtsp_srv = Arc::new(RtspServer { launch: nv.stream.clone(), state: state.clone(), codec_support: codecs });
        listeners.push(tokio::spawn(serve_rtsp(TcpListener::bind(SocketAddr::new(bind, RTSP_PORT)).await?, rtsp_srv)));
        let audio_sock = Arc::new(UdpSocket::bind(SocketAddr::new(bind, AUDIO_PORT)).await?);
        tokio::spawn(serve_pings(audio_sock, nv.stream.clone(), state.clone(), false));
    }

    // The PC's addresses, for the tablet to switch paths quickly (M4.2): checked every second.
    {
        let mgr = mgr_tx.clone();
        tokio::spawn(async move {
            let mut last: Vec<String> = Vec::new();
            loop {
                let now = tokio::task::spawn_blocking(host_addrs).await.unwrap_or_default();
                if now != last {
                    tracing::info!("PC addresses: {}", now.join(", "));
                    let _ = mgr.send(ManagerCmd::HostAddrs(now.clone()));
                    last = now;
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
    }

    // USB tethering must not take the PC's internet (M4.1): watch the default routes.
    {
        let tray = tray.clone();
        tokio::spawn(async move {
            let mut last = None;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                let now = tokio::task::spawn_blocking(usblink::route_issue).await.ok().flatten();
                if now != last {
                    match now {
                        Some(i) => tracing::warn!("USB tethering adapter (interface {i}) competes for the default route"),
                        None => tracing::info!("default route: no competing tethering adapter"),
                    }
                    tray.send(tray::TrayCmd::RouteFix(now));
                    last = now;
                }
            }
        });
    }

    // Starts / stops aside-session processes.
    let mut manager = tokio::spawn(sessions::run(nv.stream.clone(), state.clone(), bind, clients.clone(), settings.clone(), tray.clone(), mgr_rx));

    // Connection requests from untrusted devices -> "allow?" dialog (design §11.2).
    let mut approve_rx = nv.approval_requests();
    let (approve_nv, approve_tray) = (nv.clone(), tray.clone());
    tokio::spawn(async move {
        while let Some(r) = approve_rx.recv().await {
            tracing::info!("untrusted device {} ({}) wants to connect", r.device_name, r.peer.ip());
            let (nv, tray) = (approve_nv.clone(), approve_tray.clone());
            tokio::spawn(async move {
                let decision = tray.ask_connect(r.device_name.clone(), r.peer.ip().to_string()).await;
                tracing::info!("connection request from {}: {decision:?}", r.device_name);
                nv.resolve_approval(&r.cert_der_hex, decision);
            });
        }
    });

    // Keep the tray's paired-device list in sync with the store.
    let (dev_clients, dev_tray) = (clients.clone(), tray.clone());
    tokio::spawn(async move {
        let mut last: Option<Vec<tray::DeviceEntry>> = None;
        loop {
            let now: Vec<tray::DeviceEntry> = dev_clients
                .list()
                .into_iter()
                .map(|c| tray::DeviceEntry { id: c.cert_der_hex.clone(), name: c.name.clone(), trusted: c.trusted })
                .collect();
            if last.as_ref() != Some(&now) {
                dev_tray.send(TrayCmd::Devices(now.clone()));
                last = Some(now);
            }
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        }
    });

    // PIN prompts as a dialog.
    let pin_tray = tray.clone();
    tokio::spawn(async move {
        while let Some(req) = pin_rx.recv().await {
            tracing::info!("pairing request from {} ({})", req.device_name, req.peer.ip());
            let tray = pin_tray.clone();
            tokio::spawn(async move {
                match tray.ask_pin(req.device_name.clone(), req.peer.ip().to_string()).await {
                    Some(pin) => {
                        let _ = req.reply.send(pin);
                    }
                    None => tracing::info!("pairing cancelled by the user"),
                }
            });
        }
    });

    tracing::info!("ready - open Aside on the tablet (same network) and pick this PC");
    loop {
        tokio::select! {
            r = &mut manager => { r??; break; }
            ev = tray_rx.recv() => match ev {
                Some(TrayEvent::DisconnectAll) => { let _ = mgr_tx.send(ManagerCmd::DisconnectAll); }
                Some(TrayEvent::OpenSettings) => open_settings(&[]),
                Some(TrayEvent::AddDevice) => open_settings(&["--pair"]),
                Some(TrayEvent::OpenUpdate) => {
                    if let Err(e) = updater.open_update_page() {
                        tracing::warn!("could not open update page: {e:#}");
                    }
                }
                Some(TrayEvent::OpenLogs) => { let _ = std::process::Command::new("explorer").arg(&log_dir).spawn(); }
                Some(TrayEvent::SetTrusted(id, trusted)) => {
                    let name = clients.list().into_iter().find(|c| c.cert_der_hex == id).map(|c| c.name).unwrap_or_default();
                    if clients.set_trusted(&id, trusted).unwrap_or(false) {
                        tracing::info!("{name}: trusted = {trusted}");
                        tray.send(TrayCmd::Notify { title: strings::s("notify-trust-changed").into(), body: strings::trust_changed(&name, trusted) });
                    }
                }
                Some(TrayEvent::Unpair(id)) => {
                    let name = clients.list().into_iter().find(|c| c.cert_der_hex == id).map(|c| c.name).unwrap_or_default();
                    if clients.unpair(&id).unwrap_or(false) {
                        tracing::info!("unpaired {name}");
                        tray.send(TrayCmd::Notify { title: strings::s("notify-unpaired").into(), body: name });
                    }
                }
                Some(TrayEvent::Quit) | None => {
                    tracing::info!("quit requested");
                    if let Some(q) = quit_signal {
                        q.signal();
                    }
                    let _ = mgr_tx.send(ManagerCmd::Shutdown);
                    let _ = tokio::time::timeout(std::time::Duration::from_secs(3), &mut manager).await;
                    break;
                }
            },
            _ = tokio::signal::ctrl_c() => {
                tracing::info!("shutting down");
                if let Some(q) = quit_signal {
                    q.signal();
                }
                let _ = mgr_tx.send(ManagerCmd::Shutdown);
                let _ = tokio::time::timeout(std::time::Duration::from_secs(3), &mut manager).await;
                break;
            }
        }
        if listeners.iter().any(|l| l.is_finished()) {
            anyhow::bail!("a network listener stopped unexpectedly");
        }
    }
    tray.send(TrayCmd::Quit);
    Ok(())
}

/// IPv4 addresses a tablet could reach this PC on: no loopback, link-local or the 198.18/15
/// range proxies use for their virtual adapters.
fn host_addrs() -> Vec<String> {
    let mut v: Vec<String> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            IpAddr::V4(a) if !a.is_loopback() && !a.is_link_local() && !(a.octets()[0] == 198 && (a.octets()[1] & 0xFE) == 18) => Some(a.to_string()),
            _ => None,
        })
        .collect();
    v.sort();
    v
}
