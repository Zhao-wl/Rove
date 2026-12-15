//! Display language is shared by windows on the GPUI thread. The argv file is read only.
use gpui::App;
use rove_base::{Result, Value};
use rove_config::{Scope, Settings};
use rove_i18n::StringTable;
use std::{
    cell::Cell,
    collections::BTreeMap,
    path::Path,
    sync::{Arc, LazyLock},
};

pub const KEY: &str = "rove.locale";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Locale {
    Chinese,
    English,
}

thread_local! {static ACTIVE:Cell<Locale>=const {Cell::new(Locale::Chinese)};}
pub fn current() -> Locale {
    ACTIVE.get()
}

fn choose(explicit: &str, user: Option<&Path>, system: Locale) -> Locale {
    match explicit {
        "en" => return Locale::English,
        "zh-cn" => return Locale::Chinese,
        _ => {}
    }
    let argv = user
        .and_then(|p| std::fs::read_to_string(p.join("argv.json")).ok())
        .and_then(|text| {
            rove_config::jsonc::parse_value(text.trim_start_matches('\u{feff}'))
                .ok()
                .flatten()
        });
    if let Some(Value::Object(obj)) = argv {
        if let Some(Value::String(language)) = obj.get("locale") {
            let code = language.split(['-', '_']).next().unwrap_or_default();
            if code.eq_ignore_ascii_case("zh") {
                return Locale::Chinese;
            }
            if code.eq_ignore_ascii_case("en") {
                return Locale::English;
            }
        }
    }
    system
}

#[cfg(windows)]
fn system_language() -> Locale {
    // PRIMARYLANGID(LANGID) is the lower ten bits. LANG_CHINESE covers all sublanguages.
    let id = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    if id & 0x03ff == 4 {
        Locale::Chinese
    } else {
        Locale::English
    }
}
#[cfg(not(windows))]
fn system_language() -> Locale {
    if std::env::var("LANG").unwrap_or_default().starts_with("zh") {
        Locale::Chinese
    } else {
        Locale::English
    }
}

pub(super) fn select(settings: &dyn Settings, cx: &App) -> Locale {
    let explicit = settings.read(KEY, &Scope::default()).unwrap_or(Value::Null);
    let service = cx.try_global::<crate::settings_ui::SharedSettings>();
    let user = service.and_then(|s| s.0.settings_path().parent());
    // Standalone test and preview windows have no shared profile.
    let fallback = if user.is_some() {
        system_language()
    } else {
        Locale::Chinese
    };
    let locale = choose(
        match &explicit {
            Value::String(s) => s,
            _ => "auto",
        },
        user,
        fallback,
    );
    ACTIVE.set(locale);
    locale
}

pub fn english_entries() -> &'static BTreeMap<String, String> {
    static TABLE: LazyLock<BTreeMap<String, String>> = LazyLock::new(|| {
        serde_json::from_str(include_str!("../../../rove-i18n/en.json"))
            .expect("checked English catalog")
    });
    &TABLE
}
pub(super) fn translate(chinese: StringTable) -> Result<StringTable> {
    if current() == Locale::Chinese {
        return Ok(chinese);
    }
    let entries = english_entries();
    let mut table = StringTable::default();
    for (key, label) in chinese.entries() {
        table.register(
            key,
            entries
                .get(key)
                .map_or_else(|| label.clone(), |s| Arc::from(s.as_str())),
        )?;
    }
    Ok(table)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shared_catalogs_are_isolated_and_released() {
        use super::super::appearance::{message, shared_strings};
        let previous = ACTIVE.replace(Locale::Chinese);
        let zh = shared_strings();
        ACTIVE.set(Locale::English);
        let en = shared_strings();
        assert!(Arc::ptr_eq(&en, &shared_strings()));
        assert_eq!(message(en.as_ref(), "workbench.explorer", &[]), "Explorer");
        assert_ne!(message(zh.as_ref(), "workbench.explorer", &[]), "Explorer");
        ACTIVE.set(Locale::Chinese);
        assert!(Arc::ptr_eq(&zh, &shared_strings()));
        ACTIVE.set(previous);
        let weak = Arc::downgrade(&en);
        drop(en);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn locale_precedence_and_readonly_argv() {
        use Locale::*;
        let dir = tempfile::tempdir().unwrap();
        let user = Some(dir.path());
        let argv = dir.path().join("argv.json");
        for system in [Chinese, English] {
            assert_eq!(choose("auto", user, system), system);
        }
        assert!(!argv.exists());
        std::fs::write(&argv, "{bad").unwrap();
        assert_eq!(choose("auto", user, English), English);
        let json = "{// saved by VS Code\n\"locale\":\"en\",}";
        std::fs::write(&argv, json).unwrap();
        let before = std::fs::metadata(&argv).unwrap().modified().unwrap();
        assert_eq!(choose("auto", user, Chinese), English);
        assert_eq!(choose("zh-cn", user, English), Chinese);
        assert_eq!(std::fs::read_to_string(&argv).unwrap(), json);
        assert_eq!(
            std::fs::metadata(&argv).unwrap().modified().unwrap(),
            before
        );
        std::fs::write(argv, r#"{"locale":"zh-CN"}"#).unwrap();
        assert_eq!(choose("auto", user, English), Chinese);
        assert_eq!(choose("en", user, Chinese), English);
    }
}
