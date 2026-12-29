use settings::config::general::{FileManagerMode, StartupBehavior};

use super::{AppConfig, BlankDoubleClickAction, PreferenceValues, ThemePreference, ViewMode};

#[test]
fn general_settings_are_opt_in_and_merge_independently() {
    let mut config = AppConfig::default();
    let baseline = PreferenceValues::from(&config);
    assert!(!baseline.general.check_updates);
    assert!(!baseline.general.file_chooser);
    assert_eq!(baseline.general.file_manager_mode, FileManagerMode::Off);
    let mut draft = baseline.clone();
    draft.general.file_chooser = true;
    draft.general.file_manager_mode = FileManagerMode::Always;
    config.general.check_updates = true;
    draft.merge_into(baseline, &mut config);
    assert!(config.general.check_updates);
    assert!(config.general.file_chooser);
    assert_eq!(config.general.file_manager_mode, FileManagerMode::Always);
}

#[test]
fn unrelated_changes_keep_external_file_manager_mode() {
    let baseline = PreferenceValues::from(&AppConfig::default());
    let mut draft = baseline.clone();
    draft.general.check_updates = true;
    let mut latest = AppConfig::default();
    latest.general.file_chooser = true;
    latest.general.file_manager_mode = FileManagerMode::WhileRunning;
    draft.merge_into(baseline, &mut latest);
    assert!(latest.general.file_chooser);
    assert_eq!(
        latest.general.file_manager_mode,
        FileManagerMode::WhileRunning
    );
}

#[test]
fn preference_draft_does_not_overwrite_unedited_fields() {
    let mut baseline = PreferenceValues::from(&AppConfig::default());
    baseline.blank_double_click = BlankDoubleClickAction::GoUp;
    let mut draft = baseline.clone();
    draft.view.recent.enabled = true;
    let mut latest = AppConfig::default();
    latest.general.theme = ThemePreference::Dark;
    latest.general.startup_behavior = StartupBehavior::OpenSpecifiedDir("/tmp".into());
    latest.shortcuts.new_tab = vec!["ctrl-shift-t".into(), "f11".into()];
    latest.view.view_mode = ViewMode::Grid;
    latest.actions.blank_double_click = BlankDoubleClickAction::Refresh;
    latest.operations.duplicate_on_same_directory_paste = false;

    draft.merge_into(baseline, &mut latest);

    assert_eq!(latest.shortcuts.new_tab.as_slice(), ["ctrl-shift-t", "f11"]);
    assert_eq!(latest.general.theme, ThemePreference::Dark);
    assert_eq!(
        latest.general.startup_behavior,
        StartupBehavior::OpenSpecifiedDir("/tmp".into())
    );
    assert_eq!(latest.view.view_mode, ViewMode::Grid);
    assert!(latest.view.recent.enabled);
    assert!(!latest.operations.duplicate_on_same_directory_paste);
    assert_eq!(
        latest.actions.blank_double_click,
        BlankDoubleClickAction::Refresh
    );
}

#[test]
fn script_settings_preserve_external_changes_when_untouched() {
    let mut config = AppConfig::default();
    let baseline = PreferenceValues::from(&config);
    config.custom_actions.push(super::CustomAction {
        name: "编辑".into(),
        command: "code".into(),
        ..super::CustomAction::default()
    });
    baseline.clone().merge_into(baseline, &mut config);
    assert_eq!(config.custom_actions.len(), 1);
    let baseline = PreferenceValues::from(&config);
    let mut draft = baseline.clone();
    draft.custom_actions[0].enabled = false;
    draft.merge_into(baseline, &mut config);
    assert!(!config.custom_actions[0].enabled);
}

#[test]
fn language_changes_merge_independently() {
    use settings::config::general::LanguagePreference;
    let mut config = AppConfig::default();
    let baseline = PreferenceValues::from(&config);
    config.general.language = LanguagePreference::English;
    baseline.clone().merge_into(baseline.clone(), &mut config);
    assert_eq!(config.general.language, LanguagePreference::English);
    let mut draft = baseline.clone();
    draft.general.language = LanguagePreference::ChineseSimplified;
    draft.merge_into(baseline, &mut config);
    assert_eq!(
        config.general.language,
        LanguagePreference::ChineseSimplified
    );
}

#[test]
fn preference_draft_saves_a_changed_theme() {
    let mut config = AppConfig::default();
    let baseline = PreferenceValues::from(&config);
    let mut draft = baseline.clone();
    draft.general.theme = ThemePreference::Light;
    config.general.theme = ThemePreference::Dark;

    draft.merge_into(baseline, &mut config);

    assert_eq!(config.general.theme, ThemePreference::Light);
}
