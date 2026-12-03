//! UI text for the host (tray, notifications, dialogs). The same `.ftl` files are bundled into the
//! settings app's web UI, so both sides show identical wording.
//!
//! Lookup order: chosen language -> zh-CN -> en -> the key itself (logged once).
//!
//! ```ignore
//! aside_i18n::set_language(None); // follow Windows
//! let s = aside_i18n::t("notify-recalled", &[("count", 3.into())]);
//! ```

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock, RwLock};

use fluent_bundle::concurrent::FluentBundle;
use fluent_bundle::{FluentArgs, FluentResource};
use unic_langid::LanguageIdentifier;

pub use fluent_bundle::FluentValue as Value;

/// (language tag, display name in that language, Fluent source)
pub const LANGUAGES: &[(&str, &str, &str)] = &[
    ("zh-CN", "简体中文", include_str!("../../../locales/zh-CN/main.ftl")),
    ("en", "English", include_str!("../../../locales/en/main.ftl")),
];
const DEFAULT: &str = "zh-CN";
const LAST_RESORT: &str = "en";

struct Catalog {
    /// Bundles in lookup order.
    chain: Vec<FluentBundle<FluentResource>>,
    tag: &'static str,
}

fn bundle(tag: &str, src: &str) -> FluentBundle<FluentResource> {
    let id: LanguageIdentifier = tag.parse().expect("language tag");
    let mut b = FluentBundle::new_concurrent(vec![id]);
    // No Unicode isolation marks around placeables: they show up as junk in Win32 dialogs and
    // are not needed while every language is left-to-right.
    b.set_use_isolating(false);
    let res = FluentResource::try_new(src.to_string()).unwrap_or_else(|(res, errs)| {
        tracing::error!("{tag}: {} Fluent syntax error(s): {errs:?}", errs.len());
        res
    });
    if let Err(errs) = b.add_resource(res) {
        tracing::error!("{tag}: duplicate Fluent messages: {errs:?}");
    }
    b
}

fn catalog_for(tag: &'static str) -> Catalog {
    let mut order = vec![tag];
    for t in [DEFAULT, LAST_RESORT] {
        if !order.contains(&t) {
            order.push(t);
        }
    }
    let chain = order
        .iter()
        .filter_map(|t| LANGUAGES.iter().find(|(l, _, _)| l == t))
        .map(|(l, _, src)| bundle(l, src))
        .collect();
    Catalog { chain, tag }
}

fn catalog() -> &'static RwLock<Catalog> {
    static C: OnceLock<RwLock<Catalog>> = OnceLock::new();
    C.get_or_init(|| RwLock::new(catalog_for(resolve(None))))
}

/// Picks a supported language: an explicit tag if supported, otherwise the Windows UI language,
/// otherwise the default. Any `zh-*` maps to zh-CN for now; any `en-*` to en.
pub fn resolve(preferred: Option<&str>) -> &'static str {
    let want = preferred.map(str::to_string).or_else(system_language).unwrap_or_default();
    let want = want.to_ascii_lowercase();
    for (tag, _, _) in LANGUAGES {
        if want == tag.to_ascii_lowercase() {
            return tag;
        }
    }
    let primary = want.split(['-', '_']).next().unwrap_or("");
    LANGUAGES.iter().find(|(tag, _, _)| tag.split('-').next() == Some(primary)).map(|(t, _, _)| *t).unwrap_or(DEFAULT)
}

/// `None` = follow the Windows display language. Returns the language actually used.
pub fn set_language(preferred: Option<&str>) -> &'static str {
    let tag = resolve(preferred);
    let mut c = catalog().write().unwrap();
    if c.tag != tag {
        *c = catalog_for(tag);
    }
    tag
}

pub fn current_language() -> &'static str {
    catalog().read().unwrap().tag
}

/// The Windows user-interface language, e.g. "zh-CN".
#[cfg(windows)]
pub fn system_language() -> Option<String> {
    use windows::Win32::Globalization::GetUserDefaultLocaleName;
    let mut buf = [0u16; 85];
    let n = unsafe { GetUserDefaultLocaleName(&mut buf) };
    (n > 1).then(|| String::from_utf16_lossy(&buf[..n as usize - 1]))
}

#[cfg(not(windows))]
pub fn system_language() -> Option<String> {
    None
}

/// Message (`key`) or attribute (`key.attr`), with arguments.
pub fn t(key: &str, args: &[(&str, Value)]) -> String {
    let (id, attr) = match key.split_once('.') {
        Some((i, a)) => (i, Some(a)),
        None => (key, None),
    };
    let fargs = (!args.is_empty()).then(|| {
        let mut a = FluentArgs::new();
        for (k, v) in args {
            a.set(*k, v.clone());
        }
        a
    });
    let c = catalog().read().unwrap();
    for b in &c.chain {
        let Some(msg) = b.get_message(id) else { continue };
        let pattern = match attr {
            Some(a) => msg.get_attribute(a).map(|x| x.value()),
            None => msg.value(),
        };
        let Some(pattern) = pattern else { continue };
        let mut errs = vec![];
        let s = b.format_pattern(pattern, fargs.as_ref(), &mut errs);
        if !errs.is_empty() {
            tracing::warn!("i18n {key}: {errs:?}");
        }
        return s.into_owned();
    }
    static MISSING: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    if MISSING.get_or_init(Default::default).lock().unwrap().insert(key.to_string()) {
        tracing::warn!("i18n: missing text for {key}");
    }
    key.to_string()
}

/// Shorthand for a message without arguments.
pub fn s(key: &str) -> String {
    t(key, &[])
}

#[cfg(test)]
mod tests {
    use super::*;

    /// All languages must parse cleanly and define the same keys and attributes.
    #[test]
    fn locales_parse_and_match() {
        use fluent_bundle::FluentResource;
        let keys = |src: &str| -> std::collections::BTreeSet<String> {
            let res = FluentResource::try_new(src.to_string()).expect("Fluent syntax");
            let mut out = std::collections::BTreeSet::new();
            for e in res.entries() {
                if let fluent_syntax::ast::Entry::Message(m) = e {
                    out.insert(m.id.name.to_string());
                    for a in &m.attributes {
                        out.insert(format!("{}.{}", m.id.name, a.id.name));
                    }
                }
            }
            out
        };
        let base = keys(LANGUAGES[0].2);
        for (tag, _, src) in LANGUAGES {
            let k = keys(src);
            assert_eq!(k, base, "{tag} differs from {}", LANGUAGES[0].0);
        }
    }

    #[test]
    fn formatting_and_fallback() {
        set_language(Some("en"));
        assert_eq!(t("notify-recalled", &[("count", 1.into())]), "Moved 1 window to the main display. It goes back when the tablet reconnects.");
        assert_eq!(s("tray-menu-quit"), "Quit Aside");
        assert_eq!(s("settings-pen-cursor.hidden"), "Nothing");
        set_language(Some("zh-TW"));
        assert_eq!(current_language(), "zh-CN");
        assert_eq!(t("notify-recalled", &[("count", 0.into())]), "虚拟屏上没有窗口。");
        assert_eq!(t("dialog-pin-prompt", &[("device", "roth".into()), ("addr", "1.2.3.4".into())]), "设备“roth”（1.2.3.4）请求配对。\n请输入平板上显示的 4 位 PIN：");
        assert!(t("dialog-confirm-unpair", &[("device", "x".into())]).contains("\n\n"));
        assert_eq!(s("no-such-key"), "no-such-key");
    }
}
