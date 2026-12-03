//! Aside client core. Built for Android with cargo-ndk (see android/app/build.gradle.kts) and
//! loaded by the Kotlin app (`dev.aside.client.Native`). Protocol code is shared with the host
//! through aside-proto; the UI, permissions and input capture stay in Kotlin.
//!
//! The Kotlin side polls state (`hosts()` as JSON) instead of receiving callbacks: simpler JNI,
//! and the UI only needs to refresh about once a second.

#[cfg(target_os = "android")]
pub mod decoder;
pub mod hosts;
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
            c.paired.remove(&id);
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

    /// Change parameters mid-stream; 0 = unchanged.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamChange(_env: JNIEnv, _class: JClass, width: jni::sys::jint, height: jni::sys::jint, fps: jni::sys::jint, bitrate_kbps: jni::sys::jint) {
        let some = |v: jni::sys::jint| (v > 0).then_some(v as u32);
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.change(aside_proto::v1::msg::StreamChange { width: some(width), height: some(height), fps: some(fps), bitrate_kbps: some(bitrate_kbps) });
        }
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamViewOnly(_env: JNIEnv, _class: JClass, on: jni::sys::jboolean) {
        if let Some(s) = STREAM.lock().unwrap().as_ref() {
            s.set_view_only(on != 0);
        }
    }

    /// JSON (stream::StreamStats), or "{}" when no stream.
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_streamStats(mut env: JNIEnv, _class: JClass) -> jstring {
        let json = STREAM.lock().unwrap().as_ref().map(|s| s.stats_json()).unwrap_or_else(|| "{}".into());
        jstr(&mut env, &json)
    }
}
