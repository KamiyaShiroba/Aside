//! User-facing text, from the shared Fluent files (`host/locales/*/main.ftl`) via aside-i18n.

pub use aside_i18n::{s, t};

pub fn recalled(n: usize) -> String {
    t("notify-recalled", &[("count", n.into())])
}

pub fn mode_added(w: u32, h: u32, hz: u32) -> String {
    t("notify-mode-added-body", &[("mode", format!("{w}×{h} @ {hz} Hz").into())])
}

pub fn hdr_range(device: &str, max_nits: f64) -> String {
    t("notify-hdr-range-body", &[("device", device.to_string().into()), ("nits", format!("{max_nits:.0}").into())])
}

pub fn pin_prompt(device: &str, addr: &str) -> String {
    t("dialog-pin-prompt", &[("device", device.into()), ("addr", addr.into())])
}

pub fn confirm_unpair(name: &str) -> String {
    t("dialog-confirm-unpair", &[("device", name.into())])
}

pub fn connect_prompt(device: &str, addr: &str, timeout_s: u32) -> String {
    t("dialog-connect-prompt", &[("device", device.into()), ("addr", addr.into()), ("seconds", timeout_s.into())])
}

pub fn trust_changed(device: &str, trusted: bool) -> String {
    t(if trusted { "notify-trusted" } else { "notify-untrusted" }, &[("device", device.into())])
}
