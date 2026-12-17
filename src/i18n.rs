//! UI language: English by default, Chinese when OpenIDEA's UI language is Chinese.
//! The manifest's own strings are translated by OpenIDEA from `locales/zh-CN.json`;
//! the text the plugin builds itself (dialog, notices, errors) picks its language here.

use std::sync::atomic::{AtomicBool, Ordering};

static ZH: AtomicBool = AtomicBool::new(false);

/// Follows the IDE's UI language (a BCP 47 tag such as `en` or `zh-CN`).
pub fn set_locale(tag: &str) {
    ZH.store(tag.trim().to_ascii_lowercase().starts_with("zh"), Ordering::Relaxed);
}

pub fn zh() -> bool {
    ZH.load(Ordering::Relaxed)
}

/// The tag the dialog page uses: `zh` or `en`.
pub fn lang() -> &'static str {
    if zh() { "zh" } else { "en" }
}

/// Joins names for a sentence: `、` in Chinese, `, ` in English.
pub fn join(items: &[impl AsRef<str>]) -> String {
    let sep = if zh() { "、" } else { ", " };
    items.iter().map(|s| s.as_ref()).collect::<Vec<_>>().join(sep)
}

/// `tr!("English {x}", "中文 {x}")`: formats the text of the current language.
#[macro_export]
macro_rules! tr {
    ($en:literal, $zh:literal $(, $arg:expr)* $(,)?) => {
        if $crate::i18n::zh() { format!($zh $(, $arg)*) } else { format!($en $(, $arg)*) }
    };
}
