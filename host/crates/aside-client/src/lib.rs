//! Aside client core. Built for Android with cargo-ndk (see android/app/build.gradle.kts) and
//! loaded by the Kotlin app (`dev.aside.client.Native`). Protocol code is shared with the host
//! through aside-proto; the UI, permissions and input capture stay in Kotlin.
//!
//! The Kotlin side polls state (`hosts()` as JSON) instead of receiving callbacks: simpler JNI,
//! and the UI only needs to refresh about once a second.

pub mod adapt;
#[cfg(target_os = "android")]
pub mod decoder;
pub mod hosts;
pub mod net;
pub mod pair;
pub mod paired;
pub mod stream;

use std::path::PathBuf;
use std::sync::OnceLock;

use aside_proto::v1::client::HelloInfo;
use aside_proto::v1::identity::ClientIdentity;

/// Core version, shown in the app's settings page.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub struct Core {
    pub runtime: tokio::runtime::Runtime,
    pub identity: ClientIdentity,
    pub hello: HelloInfo,
    pub hosts: hosts::Hosts,
    pub paired: paired::PairedStore,
}

static CORE: OnceLock<Core> = OnceLock::new();

/// One-time setup. `data_dir`: app-private directory for the client certificate.
pub fn init(data_dir: PathBuf, hello: HelloInfo) -> anyhow::Result<&'static Core> {
    if let Some(c) = CORE.get() {
        return Ok(c);
    }
    let runtime = tokio::runtime::Builder::new_multi_thread().worker_threads(2).thread_name("aside-rt").enable_all().build()?;
    let identity = ClientIdentity::load_or_create(&data_dir)?;
    log::info!("client certificate {}", &aside_proto::v1::fingerprint(&identity.cert_der)[..16]);
    let paired = paired::PairedStore::load(data_dir.join("paired-hosts.json"));
    let _ = CORE.set(Core { runtime, identity, hello, hosts: hosts::Hosts::default(), paired });
    Ok(CORE.get().unwrap())
}

pub fn core() -> Option<&'static Core> {
    CORE.get()
}

#[cfg(target_os = "android")]
mod jni_api {
    use jni::objects::{JClass, JString};
    use jni::sys::jstring;
    use jni::JNIEnv;

    use aside_proto::v1::client::HelloInfo;

    fn string(env: &mut JNIEnv, s: &JString) -> String {
        env.get_string(s).map(Into::into).unwrap_or_default()
    }

    fn jstr(env: &mut JNIEnv, s: &str) -> jstring {
        env.new_string(s).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
    }

    /// Native.init(dataDir, deviceId, deviceName, appVersion)
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_init(mut env: JNIEnv, _class: JClass, data_dir: JString, device_id: JString, device_name: JString, app: JString) {
        android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("aside"));
        let dir = string(&mut env, &data_dir);
        let hello = HelloInfo { app: string(&mut env, &app), device_id: string(&mut env, &device_id), device_name: string(&mut env, &device_name) };
        match super::init(dir.into(), hello) {
            Ok(_) => log::info!("aside-client {} ready", super::VERSION),
            Err(e) => log::error!("init failed: {e:#}"),
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_version(mut env: JNIEnv, _class: JClass) -> jstring {
        jstr(&mut env, super::VERSION)
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_discoveryStart(_env: JNIEnv, _class: JClass) {
        if let Some(c) = super::core() {
            c.hosts.start(c);
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_discoveryStop(_env: JNIEnv, _class: JClass) {
        if let Some(c) = super::core() {
            c.hosts.stop();
        }
    }

    /// Pull-to-refresh: re-checks every host now. Blocking (call off the UI thread).
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_refresh(_env: JNIEnv, _class: JClass) {
        if let Some(c) = super::core() {
            super::hosts::refresh_now(c);
        }
    }

    /// JSON array of hosts (see hosts::HostView).
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_hosts(mut env: JNIEnv, _class: JClass) -> jstring {
        let json = super::core().map(|c| c.hosts.json(&c.paired)).unwrap_or_else(|| "[]".into());
        jstr(&mut env, &json)
    }

    /// Blocking (call off the UI thread). Returns pair::PairResult as JSON.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_pairQr(mut env: JNIEnv, _class: JClass, uri: JString) -> jstring {
        let uri = string(&mut env, &uri);
        let json = match super::core() {
            Some(c) => super::pair::pair_with_qr(c, &uri).json(),
            None => r#"{"ok":false,"error":"failed"}"#.into(),
        };
        jstr(&mut env, &json)
    }

    /// Blocking (call off the UI thread). Returns pair::PairResult as JSON.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_pairCode(mut env: JNIEnv, _class: JClass, host_id: JString, code: JString) -> jstring {
        let (id, code) = (string(&mut env, &host_id), string(&mut env, &code));
        let json = match super::core() {
            Some(c) => super::pair::pair_with_code(c, &id, &code).json(),
            None => r#"{"ok":false,"error":"failed"}"#.into(),
        };
        jstr(&mut env, &json)
    }

    /// Forgets a paired host on this tablet.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_forget(mut env: JNIEnv, _class: JClass, host_id: JString) {
        let id = string(&mut env, &host_id);
        if let Some(c) = super::core() {
            let pinned = c.paired.get(&id);
            c.paired.remove(&id);
            c.hosts.forget(&id);
            // Tell the PC too, so it stops listing this tablet (best effort: if it is offline,
            // it keeps the entry, and the tablet shows it as not paired anyway).
            if let (Some(p), Some((addr, _, _))) = (pinned, c.hosts.online(&id)) {
                c.runtime.spawn(super::pair::unpair_on_host(c, addr, p.fingerprint));
            }
        }
    }

    /// The one running stream.
    static STREAM: std::sync::Mutex<Option<super::stream::Stream>> = std::sync::Mutex::new(None);

    /// Native.streamStart(hostId, surface, width, height, fps, bitrateKbps, codecs "hevc,h264", viewOnly)
    /// Returns at once; `streamStats()` reports progress. False if it couldn't even begin.
    #[no_mangle]
    #[allow(clippy::too_many_arguments)]
    pub extern "system" fn Java_dev_aside_client_Native_streamStart(
        mut env: JNIEnv,
        _class: JClass,
        host_id: JString,
        surface: jni::objects::JObject,
        width: jni::sys::jint,
        height: jni::sys::jint,
        fps: jni::sys::jint,
        bitrate_kbps: jni::sys::jint,
        codecs: JString,
        view_only: jni::sys::jboolean,
        ten_bit: jni::sys::jboolean,
        hdr_max_nits: jni::sys::jfloat,
        hdr_max_avg_nits: jni::sys::jfloat,
        hdr_min_nits: jni::sys::jfloat,
    ) -> jni::sys::jboolean {
        let Some(core) = super::core() else { return 0 };
        let id = string(&mut env, &host_id);
        let codecs: Vec<String> = string(&mut env, &codecs).split(',').filter(|c| !c.is_empty()).map(str::to_string).collect();
        let window = unsafe { super::decoder::ANativeWindow_fromSurface(env.get_raw() as *mut _, surface.as_raw() as *mut _) };
        let Some(window) = (unsafe { super::decoder::Window::from_raw(window) }) else {
            log::error!("no native window for the surface");
            return 0;
        };
        let render = std::sync::Arc::new(super::stream::RenderCounter::default());
        let decoder = Box::new(super::decoder::MediaCodecDecoder::new(window, render.clone()));
        let req = aside_proto::v1::msg::StartRequest {
            width: width.max(16) as u32,
            height: height.max(16) as u32,
            fps: fps.max(1) as u32,
            bitrate_kbps: bitrate_kbps.max(1000) as u32,
            codecs,
            udp_port: 0,
            view_only: view_only != 0,
            ten_bit: ten_bit != 0,
            orientation: None,
            probe_kbps: None,
            hdr: (hdr_max_nits > 0.0).then_some(aside_proto::v1::msg::HdrCaps { max_nits: hdr_max_nits, max_avg_nits: hdr_max_avg_nits, min_nits: hdr_min_nits }),
        };
        let mut slot = STREAM.lock().unwrap();
        // A previous stream (if any) stops before the new one takes the surface.
        slot.take();
        *slot = Some(super::stream::start(core, &id, req, decoder, render));
        1
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamStop(_env: JNIEnv, _class: JClass) {
        if let Some(s) = STREAM.lock().unwrap().take() {
            s.stop();
        }
    }

    /// Change parameters mid-stream; 0 = unchanged. `ten_bit`: -1 unchanged, 0 / 1.
    /// `orientation`: -1 unchanged, else degrees to rotate the virtual display to.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamChange(
        _env: JNIEnv, _class: JClass, width: jni::sys::jint, height: jni::sys::jint, fps: jni::sys::jint, bitrate_kbps: jni::sys::jint,
        ten_bit: jni::sys::jint, orientation: jni::sys::jint,
    ) {
        let some = |v: jni::sys::jint| (v > 0).then_some(v as u32);
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.change(aside_proto::v1::msg::StreamChange {
                width: some(width),
                height: some(height),
                fps: some(fps),
                bitrate_kbps: some(bitrate_kbps),
                ten_bit: (ten_bit >= 0).then_some(ten_bit == 1),
                orientation: (orientation >= 0).then_some(orientation as u32),
                ..Default::default()
            });
        }
    }

    /// Design mode (M4.3): adaptation gives up frame rate first.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamDesign(_env: JNIEnv, _class: JClass, on: jni::sys::jboolean) {
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.set_design(on != 0);
        }
    }

    /// Bitrate adaptation on / off (M4.3 "lock parameters").
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamAdaptive(_env: JNIEnv, _class: JClass, on: jni::sys::jboolean) {
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.set_adaptive(on != 0);
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamHideCursor(_env: JNIEnv, _class: JClass, on: jni::sys::jboolean) {
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.set_hide_cursor(on != 0);
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamDetachTouch(_env: JNIEnv, _class: JClass, on: jni::sys::jboolean) {
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.set_detach_touch(on != 0);
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamCursorSerial(_env: JNIEnv, _class: JClass) -> jni::sys::jint {
        STREAM.lock().unwrap().as_ref().map(|s| s.cursor_serial() as i32).unwrap_or(0)
    }

    /// The PC's cursor: [visible u8][width, height, hotX, hotY as i32 LE][premultiplied RGBA];
    /// empty when there is none yet.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamCursor(env: JNIEnv, _class: JClass) -> jni::sys::jbyteArray {
        let c = STREAM.lock().unwrap().as_ref().and_then(|s| s.cursor());
        let mut out = Vec::new();
        if let Some((visible, w, h, hx, hy, rgba)) = c {
            out.push(visible as u8);
            for v in [w, h, hx, hy] { out.extend_from_slice(&(v as i32).to_le_bytes()); }
            out.extend_from_slice(&rgba);
        }
        env.byte_array_from_slice(&out).map(|a| a.into_raw()).unwrap_or(std::ptr::null_mut())
    }

    /// Native.streamImeActive(on): the keyboard panel's input-method page is open.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamImeActive(_env: JNIEnv, _class: JClass, on: jni::sys::jboolean) {
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.set_ime_active(on != 0);
        }
    }

    /// Native.streamIme(): [changes, resets, password 0/1, has caret 0/1, x, y, w, h] (caret
    /// normalised to the video frame).
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamIme(env: JNIEnv, _class: JClass) -> jni::sys::jfloatArray {
        let (serial, resets, password, caret) = STREAM.lock().unwrap().as_ref().map(|s| s.ime()).unwrap_or((0, 0, false, None));
        let c = caret.unwrap_or([0.0; 4]);
        let v = [serial as f32, resets as f32, password as u8 as f32, caret.is_some() as u8 as f32, c[0], c[1], c[2], c[3]];
        let Ok(a) = env.new_float_array(v.len() as i32) else { return std::ptr::null_mut() };
        let _ = env.set_float_array_region(&a, 0, &v);
        a.into_raw()
    }

    /// Native.inputText(text): types Unicode text on the PC (KEYEVENTF_UNICODE), in events of
    /// at most 32 UTF-8 bytes (the input packet limit), then sends.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_inputText(mut env: JNIEnv, _class: JClass, text: JString) {
        let text = string(&mut env, &text);
        let mut chunk = String::new();
        for ch in text.chars() {
            if chunk.len() + ch.len_utf8() > 32 {
                send(aside_proto::input::InputEvent::Text(std::mem::take(&mut chunk)));
            }
            chunk.push(ch);
        }
        if !chunk.is_empty() {
            send(aside_proto::input::InputEvent::Text(chunk));
        }
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.flush_input();
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamViewOnly(_env: JNIEnv, _class: JClass, on: jni::sys::jboolean) {
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.set_view_only(on != 0);
        }
    }

    fn send(ev: aside_proto::input::InputEvent) {
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.send_input(&ev);
        }
    }

    fn touch_type(t: jni::sys::jint) -> aside_proto::input::TouchEventType {
        use aside_proto::input::TouchEventType::*;
        match t {
            0 => Hover,
            1 => Down,
            2 => Up,
            3 => Move,
            4 => Cancel,
            5 => ButtonOnly,
            6 => HoverLeave,
            _ => CancelAll,
        }
    }

    fn rot(deg: jni::sys::jint) -> u16 {
        if deg < 0 { aside_proto::input::ROT_UNKNOWN } else { (deg % 360) as u16 }
    }

    /// Native.inputTouch(type, pointerId, x, y, pressure, major, minor, rotationDeg|-1)
    /// x, y, major, minor: normalised to the video (0..1).
    #[no_mangle]
    #[allow(clippy::too_many_arguments)]
    pub extern "system" fn Java_dev_aside_client_Native_inputTouch(_env: JNIEnv, _class: JClass, t: jni::sys::jint, id: jni::sys::jint, x: f32, y: f32, pressure: f32, major: f32, minor: f32, rotation: jni::sys::jint) {
        send(aside_proto::input::InputEvent::Touch { event: touch_type(t), pointer_id: id as u32, rotation: rot(rotation), x, y, pressure_or_distance: pressure, area_major: major, area_minor: minor });
    }

    /// Native.inputPen(type, tool 1 pen | 2 eraser, buttons, x, y, pressure, rotationDeg|-1, tiltDeg|-1)
    #[no_mangle]
    #[allow(clippy::too_many_arguments)]
    pub extern "system" fn Java_dev_aside_client_Native_inputPen(_env: JNIEnv, _class: JClass, t: jni::sys::jint, tool: jni::sys::jint, buttons: jni::sys::jint, x: f32, y: f32, pressure: f32, rotation: jni::sys::jint, tilt: jni::sys::jint) {
        let tilt = if tilt < 0 { aside_proto::input::TILT_UNKNOWN } else { tilt.min(90) as u8 };
        send(aside_proto::input::InputEvent::Pen { event: touch_type(t), tool: tool as u8, buttons: buttons as u8, x, y, pressure_or_distance: pressure, rotation: rot(rotation), tilt, area_major: 0.0, area_minor: 0.0 });
    }

    /// Native.inputKey(windowsVk, down, modifiers MOD_*)
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_inputKey(_env: JNIEnv, _class: JClass, vk: jni::sys::jint, down: jni::sys::jboolean, modifiers: jni::sys::jint) {
        send(aside_proto::input::InputEvent::Key { vk: vk as u16, down: down != 0, flags: 0, modifiers: modifiers as u8 });
    }

    /// Native.inputFlush(): sends the input queued since the last flush (one datagram).
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_inputFlush(_env: JNIEnv, _class: JClass) {
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.flush_input();
        }
    }

    /// Native.inputMouseMove(x, y) normalised to the video.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_inputMouseMove(_env: JNIEnv, _class: JClass, x: f32, y: f32) {
        const R: i16 = i16::MAX;
        let c = |v: f32| (v.clamp(0.0, 1.0) * R as f32) as i16;
        send(aside_proto::input::InputEvent::MouseAbs { x: c(x), y: c(y), width: R, height: R });
    }

    /// Native.inputMouseRel(dx, dy): relative movement (captured touchpad / mouse).
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_inputMouseRel(_env: JNIEnv, _class: JClass, dx: jni::sys::jint, dy: jni::sys::jint) {
        let c = |v: jni::sys::jint| v.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        send(aside_proto::input::InputEvent::MouseRel { dx: c(dx), dy: c(dy) });
    }

    /// Native.inputMouseButton(1 left | 2 middle | 3 right | 4 back | 5 forward, down)
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_inputMouseButton(_env: JNIEnv, _class: JClass, button: jni::sys::jint, down: jni::sys::jboolean) {
        send(aside_proto::input::InputEvent::Button { button: button as u8, down: down != 0 });
    }

    /// Native.inputScroll(vertical, horizontal) in 1/120 notches (positive = up / right).
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_inputScroll(_env: JNIEnv, _class: JClass, v: jni::sys::jint, h: jni::sys::jint) {
        if v != 0 {
            send(aside_proto::input::InputEvent::Scroll(v.clamp(i16::MIN as i32, i16::MAX as i32) as i16));
        }
        if h != 0 {
            send(aside_proto::input::InputEvent::HScroll(h.clamp(i16::MIN as i32, i16::MAX as i32) as i16));
        }
    }

    /// JSON (stream::StreamStats), or "{}" when no stream.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamStats(mut env: JNIEnv, _class: JClass) -> jstring {
        let json = STREAM.lock().unwrap().as_ref().map(|s| s.stats_json()).unwrap_or_else(|| "{}".into());
        jstr(&mut env, &json)
    }
}
