use gpui_kit::{Context, Global, Window, component::input::InputState};
use settings::config::general::LanguagePreference;
use std::borrow::Cow;

pub struct LanguageChanged;
impl Global for LanguageChanged {}

/// 只更新占位符，保留用户输入、选区和焦点。
pub fn input(key: &'static str, window: &mut Window, cx: &mut Context<InputState>) -> InputState {
    cx.observe_global_in::<LanguageChanged>(window, move |input, window, cx| {
        input.set_placeholder(text(key), window, cx);
    })
    .detach();
    InputState::new(window, cx).placeholder(text(key))
}

fn resolve(language: LanguagePreference, system: Option<&str>) -> &'static str {
    match language {
        LanguagePreference::ChineseSimplified => "zh-CN",
        LanguagePreference::System
            if system.is_some_and(|s| {
                s.split(['-', '_', '.'])
                    .next()
                    .is_some_and(|part| part.eq_ignore_ascii_case("zh"))
            }) =>
        {
            "zh-CN"
        }
        _ => "en",
    }
}

pub fn apply(language: LanguagePreference, cx: &mut gpui_kit::App) {
    let locale = resolve(language, sys_locale::get_locale().as_deref());
    // 组件和应用共享 rust-i18n 的全局语言。
    gpui_kit::component::set_locale(locale);
    cx.set_global(LanguageChanged);
    cx.refresh_windows();
}

// 内嵌词典返回静态字符串，便于菜单、快捷键和表格直接借用。
pub fn lookup(key: &'static str, locale: &str) -> &'static str {
    match rust_i18n::t!(key, locale = locale) {
        Cow::Borrowed(text) => text,
        Cow::Owned(_) => key,
    }
}

pub fn text(key: &'static str) -> &'static str {
    lookup(key, &rust_i18n::locale())
}

macro_rules! tr {
    ($key:literal) => { $crate::i18n::text($key) };
    ($key:literal, $($name:ident = $value:expr),+ $(,)?) => {
        rust_i18n::t!($key, $($name = $value),+).into_owned()
    };
}

macro_rules! tr_count {
    ($plural:literal, $single:literal, $name:ident = $value:expr) => {{
        let count = $value;
        if count == 1 {
            tr!($single, $name = count)
        } else {
            tr!($plural, $name = count)
        }
    }};
}

pub fn file_error(error: &std::io::Error) -> String {
    use daemon::files::FileError;
    let Some(reason) = error
        .get_ref()
        .and_then(|cause| cause.downcast_ref::<FileError>())
    else {
        return error.to_string();
    };
    match reason {
        FileError::InvalidName => tr!("operation.invalid_name").into(),
        FileError::RecursiveMove => tr!("operation.recursive_move").into(),
        FileError::MoveChanged => tr!("operation.move_changed").into(),
        FileError::ContentChanged => tr!("operation.content_changed").into(),
        FileError::ItemChanged => tr!("operation.item_changed").into(),
        FileError::FileChanged => tr!("operation.file_changed").into(),
        FileError::ConflictChanged => tr!("operation.conflict_changed").into(),
        FileError::InvalidDestination => tr!("operation.invalid_destination").into(),
        FileError::SourceChanged => tr!("operation.source_changed").into(),
        FileError::DestinationChanged => tr!("operation.destination_changed").into(),
        FileError::TrashChanged => tr!("operation.trash_changed").into(),
        FileError::DeleteChanged => tr!("operation.delete_changed").into(),
        FileError::InvalidTrashPath => tr!("operation.invalid_trash_path").into(),
        FileError::UndoFolderChanged => tr!("operation.undo_folder_changed").into(),
        FileError::UndoItemChanged => tr!("operation.undo_item_changed").into(),
        FileError::MountLoop => tr!("operation.mount_loop").into(),
        FileError::PreviewChanged => tr!("operation.preview_changed").into(),
        FileError::RenameRoot => tr!("operation.rename_root").into(),
        FileError::InvalidUtf8 => tr!("operation.invalid_utf8").into(),
        FileError::NumberOverflow => tr!("operation.number_overflow").into(),
        FileError::NumberFormat => tr!("operation.number_format").into(),
        FileError::ChangedPath(path) => tr!("operation.changed_path", path = path.display()),
        FileError::DuplicateTarget(path) => {
            tr!("operation.duplicate_target", path = path.display())
        }
        FileError::TargetExists(path) => tr!("operation.target_exists", path = path.display()),
    }
}

pub fn settings_error(error: settings::Error) -> String {
    use settings::Error;
    match error {
        Error::TagDatabase(e) => tr!("error.tag_database", error = e),
        Error::InvalidTagData(e) => tr!("error.invalid_tag", error = e),
        Error::TagPathEncoding(e) => tr!("error.tag_path", error = e),
        Error::NoConfigDir => tr!("error.config_dir").into(),
        Error::Io(e) => tr!("error.io", error = e),
        Error::InvalidShortcuts(e) => tr!("error.shortcuts", error = e),
        Error::InvalidScriptId => tr!("error.script_id").into(),
        Error::ScriptsChanged(_) => tr!("error.scripts_changed").into(),
        Error::ChooserNotInstalled => tr!("chooser.install").into(),
        Error::FileManagerConflict(path) => tr!("error.file_manager_conflict", path = path),
        Error::InvalidExternalTerminal(e) => tr!("error.terminal", error = e),
        Error::ConfigParse(e) => tr!("error.parse", error = e),
        Error::ConfigSerialize(e) => tr!("error.serialize", error = e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn system_locale_and_manual_override() {
        use LanguagePreference::{ChineseSimplified, English, System};
        for system in ["zh-CN", "zh_TW.UTF-8", "ZH", "zh-Hans-SG"] {
            assert_eq!(resolve(System, Some(system)), "zh-CN");
        }
        assert_eq!(resolve(System, None), "en");
        assert_eq!(resolve(System, Some("de-DE")), "en");
        assert_eq!(resolve(English, Some("zh-CN")), "en");
        assert_eq!(resolve(ChineseSimplified, Some("en-US")), "zh-CN");
    }

    #[test]
    fn embedded_catalogs_match_source_files() {
        for (locale, source) in [
            ("en", include_str!("../locales/en.json")),
            ("zh-CN", include_str!("../locales/zh-CN.json")),
        ] {
            let catalog: BTreeMap<String, BTreeMap<String, String>> =
                serde_json::from_str(source).unwrap();
            for (group, entries) in catalog {
                for (name, value) in entries {
                    let key = format!("{group}.{name}");
                    assert_eq!(
                        rust_i18n::t!(&key, locale = locale),
                        value,
                        "{locale}: {key}"
                    );
                }
            }
        }
    }

    #[test]
    fn localized_counts_and_interpolation() {
        assert_eq!(
            tr_count!("browser.items", "browser.items_one", count = 1),
            "1 item"
        );
        assert_eq!(
            tr_count!("browser.items", "browser.items_one", count = 0),
            "0 items"
        );
        assert_eq!(
            rust_i18n::t!("browser.items", locale = "zh-CN", count = 2),
            "2 个项目"
        );
        assert_eq!(
            rust_i18n::t!(
                "shortcut.conflict",
                locale = "zh-CN",
                label = "复制",
                value = "粘贴"
            ),
            "“复制”和“粘贴”不能使用相同的快捷键"
        );
        assert_eq!(lookup("command.copy", "fr"), "Copy");
    }
}
