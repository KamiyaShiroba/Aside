//! aside-session: one streaming session, started by aside-daemon (after the RTSP handshake for
//! Moonlight, or on `start` over the Aside control connection).
//!
//! stdin:  first line = JSON `SessionSpec`, then `SessionCmd` lines; closing stdin = "please end".
//! stdout: JSON `SessionEvent` lines for the daemon.  Logs: stderr.
//! All GPU / encoder / input-device resources live and die with this process.

use std::io::{BufRead, Write};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use aside_proto::ipc::{SessionCmd, SessionEvent, SessionSpec};
use aside_proto::rtsp::{serve_pings, StreamState, CONTROL_PORT, VIDEO_PORT};
use tokio::net::UdpSocket;

mod aside;
mod cursor;
mod ime;
mod input;
mod qos;
mod stream;

fn emit(ev: SessionEvent) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{}", serde_json::to_string(&ev).unwrap());
    let _ = out.flush();
}

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .without_time()
        .with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()))
        .init();
    aside_input::set_dpi_aware();
    // 1 ms timer resolution: the video pacing sleeps in 1 ms steps (with the default ~15 ms
    // granularity it fell behind the encoder at high bitrates).
    unsafe {
        windows::Win32::Media::timeBeginPeriod(1);
    }

    // First stdin line: the session description.
    let stdin = std::io::stdin();
    let mut first = String::new();
    stdin.lock().read_line(&mut first).context("reading session start")?;
    // Tolerate a UTF-8 byte-order mark (some Windows writers add one).
    let spec: SessionSpec = serde_json::from_str(first.trim().trim_start_matches('\u{feff}')).context("parsing session start")?;

    let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build()?;
    let reason = rt.block_on(async move {
        let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
        // Further lines are `SessionCmd`s; EOF (daemon closed our stdin) = shut down.
        let (input_tx, input_rx) = tokio::sync::mpsc::unbounded_channel();
        let (stream_tx, stream_rx) = tokio::sync::mpsc::unbounded_channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            while std::io::stdin().lock().read_line(&mut line).map(|n| n > 0).unwrap_or(false) {
                match serde_json::from_str::<SessionCmd>(line.trim()) {
                    Ok(SessionCmd::Input(o)) => {
                        let _ = input_tx.send(o);
                    }
                    Ok(SessionCmd::Stream(c)) => {
                        let _ = stream_tx.send(c);
                    }
                    Err(e) => tracing::warn!("ignoring daemon command: {e}"),
                }
                line.clear();
            }
            let _ = shutdown_tx.send(true);
        });

        match spec {
            SessionSpec::Gamestream(start) => {
                tracing::info!(
                    "session for {}: {}x{}@{} codec={} {} kbps",
                    start.launch.client_ip, start.stream.width, start.stream.height, start.stream.fps, start.stream.video_format, start.stream.bitrate_kbps
                );
                let launch = Arc::new(Mutex::new(Some(start.launch.clone())));
                let state = Arc::new(StreamState::default());
                *state.announced.lock().unwrap() = Some(start.stream.clone());
                *state.played.lock().unwrap() = true;

                let video_sock = Arc::new(UdpSocket::bind(SocketAddr::new(start.bind, VIDEO_PORT)).await?);
                tokio::spawn(serve_pings(video_sock.clone(), launch.clone(), state.clone(), true));
                stream::run(launch, state, video_sock, SocketAddr::new(start.bind, CONTROL_PORT), shutdown_rx, start.input.clone(), input_rx, emit).await
            }
            SessionSpec::Aside(start) => aside::run(start, shutdown_rx, stream_rx, input_rx, emit).await,
        }
    });
    let reason = match reason {
        Ok(r) => r,
        Err(e) => format!("error: {e:#}"),
    };
    tracing::info!("session ended: {reason}");
    emit(SessionEvent::Ended { reason });
    Ok(())
}
