//! Aside settings window. A thin Tauri shell: the web UI (ui/) talks to aside-daemon through the
//! `daemon` command, which forwards one JSON request over the daemon's named pipe
//! (`aside_proto::daemon_api`) and returns the JSON response. The daemon owns all settings.
#![windows_subsystem = "windows"]

mod backdrop;

use std::time::Duration;

use aside_proto::daemon_api::PIPE_NAME;
use std::sync::atomic::{AtomicBool, Ordering};

use tauri::{Emitter, Manager};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::ClientOptions;

/// Sends one request (a `daemon_api::Request` as JSON) and returns the response JSON.
/// Err(message) when the daemon isn't running.
#[tauri::command]
async fn daemon(request: serde_json::Value) -> Result<serde_json::Value, String> {
    let pipe = loop {
        match ClientOptions::new().open(PIPE_NAME) {
            Ok(p) => break p,
            // All instances busy: the daemon creates the next one right away.
            Err(e) if e.raw_os_error() == Some(231) => tokio::time::sleep(Duration::from_millis(20)).await,
            Err(e) => return Err(format!("daemon not reachable: {e}")),
        }
    };
    let (r, mut w) = tokio::io::split(pipe);
    let mut line = serde_json::to_string(&request).map_err(|e| e.to_string())?;
    line.push('\n');
    w.write_all(line.as_bytes()).await.map_err(|e| e.to_string())?;
    let mut resp = String::new();
    tokio::time::timeout(Duration::from_secs(25), BufReader::new(r).read_line(&mut resp))
        .await
        .map_err(|_| "daemon did not answer".to_string())?
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&resp).map_err(|e| e.to_string())
}

/// Frosted-glass background with the page's tint (RGBA). False = not available; the page then
/// paints a solid background.
#[tauri::command]
async fn glass(window: tauri::WebviewWindow, rgba: [u8; 4]) -> bool {
    let Ok(hwnd) = window.hwnd() else { return false };
    let hwnd = hwnd.0 as isize;
    let (tx, rx) = tokio::sync::oneshot::channel();
    // Composition objects live on the window's (main) thread.
    if window.run_on_main_thread(move || { let _ = tx.send(backdrop::apply(hwnd, rgba)); }).is_err() {
        return false;
    }
    rx.await.unwrap_or(false)
}

/// Launched by the tray's "Add a device…" (`--pair`): the UI opens the pairing dialog once.
static START_PAIRING: AtomicBool = AtomicBool::new(false);

#[tauri::command]
fn started_for_pairing() -> bool {
    START_PAIRING.swap(false, Ordering::Relaxed)
}

/// Exits the settings window as soon as `Aside.exe` signals its shutdown event.
fn watch_daemon_quit(app: tauri::AppHandle) {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateEventW, WaitForSingleObject, INFINITE};
    let name: Vec<u16> = aside_proto::daemon_api::QUIT_EVENT_NAME.encode_utf16().chain([0]).collect();
    unsafe {
        let Ok(h) = CreateEventW(None, true, false, PCWSTR(name.as_ptr())) else { return };
        let res = WaitForSingleObject(h, INFINITE);
        let _ = CloseHandle(h);
        if res == WAIT_OBJECT_0 {
            app.exit(0);
        }
    }
}

fn main() {
    START_PAIRING.store(std::env::args().any(|a| a == "--pair"), Ordering::Relaxed);
    tauri::Builder::default()
        .setup(|app| {
            let handle = app.handle().clone();
            let _ = std::thread::Builder::new()
                .name("aside-quit-watch".into())
                .spawn(move || watch_daemon_quit(handle));
            Ok(())
        })
        // A second launch (tray "Settings…" again) just brings the window forward.
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
            if args.iter().any(|a| a == "--pair") {
                let _ = app.emit("open-pairing", ());
            }
        }))
        // The window starts hidden (no white flash); show it once the page has loaded.
        .on_page_load(|webview, payload| {
            if payload.event() == tauri::webview::PageLoadEvent::Finished {
                let _ = webview.window().show();
            }
        })
        .invoke_handler(tauri::generate_handler![daemon, glass, started_for_pairing])
        .run(tauri::generate_context!())
        .expect("running the settings window");
}
