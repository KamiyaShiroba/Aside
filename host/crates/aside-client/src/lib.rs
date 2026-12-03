//! Aside client core. Built for Android with cargo-ndk (see android/app/build.gradle.kts) and
//! loaded by the Kotlin app (`dev.aside.client.Native`). Protocol code is shared with the host
//! through aside-proto (from M3.1); the UI, permissions and input capture stay in Kotlin.

/// Core version, shown in the app's settings page.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(target_os = "android")]
mod jni_api {
    use jni::objects::JClass;
    use jni::sys::jstring;
    use jni::JNIEnv;

    /// Called once from `Native.init()`: routes Rust `log` output to logcat (tag "aside").
    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_init(_env: JNIEnv, _class: JClass) {
        android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info).with_tag("aside"));
        log::info!("aside-client {} loaded", super::VERSION);
    }

    #[no_mangle]
    pub extern "system" fn Java_dev_aside_client_Native_version(env: JNIEnv, _class: JClass) -> jstring {
        env.new_string(super::VERSION).map(|s| s.into_raw()).unwrap_or(std::ptr::null_mut())
    }
}
