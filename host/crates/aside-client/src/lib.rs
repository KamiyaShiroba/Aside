//! Aside client core. Built for Android with cargo-ndk (see android/app/build.gradle.kts) and
//! loaded by the Kotlin app (`dev.aside.client.Native`). Protocol code is shared with the host
//! through aside-proto; the UI, permissions and input capture stay in Kotlin.
//!
//! The Kotlin side polls state (`hosts()` as JSON) instead of receiving callbacks: simpler JNI,
//! and the UI only needs to refresh about once a second.

pub mod hosts;
pub mod pair;
pub mod paired;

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
}
