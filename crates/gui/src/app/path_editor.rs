use std::path::{MAIN_SEPARATOR, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    AnyElement, Entity, Focusable, Result, Role, ScrollStrategy, Task, UniformListScrollHandle,
    Window, deferred, div, px, relative, uniform_list,
};

use super::App;
use super::browser::{FilterPhase, is_navigation_path};
use super::keymap::{NextPathSuggestion, PreviousPathSuggestion};
use crate::components::popup_surface;
use crate::style::file_selection_color;

const RESULTS_CONTEXT: &str = "SearchField SearchResults";
const SUGGESTION_DELAY: Duration = Duration::from_millis(200);
const VISIBLE_ROWS: u8 = 10;
const ROW_HEIGHT: f32 = 24.0;

// 同一批候选共享目录前缀，仅为可见行和选中项拼接完整路径。
#[derive(Default)]
struct Suggestions {
    prefix: String,
    names: Vec<String>,
}

impl Suggestions {
    fn complete(&self, input: &str, selected: Option<usize>, tabs: u8) -> Option<String> {
        if let Some(index) = selected {
            return self.path(index);
        }
        if self.prefix.strip_suffix(MAIN_SEPARATOR) == Some(input)
            && (tabs == 1 || self.names.is_empty())
        {
            return Some(self.prefix.clone());
        }
        self.path(0)
    }

    fn path(&self, index: usize) -> Option<String> {
        self.names
            .get(index)
            .map(|name| format!("{}{name}", self.prefix))
    }
}

#[derive(Default)]
pub(super) struct PathEditor {
    suggestions: Arc<Suggestions>,
    // 重置编辑器时释放唯一的强引用，让后台扫描及时退出。
    request: Arc<()>,
    pending_tabs: Option<u8>,
    reuse_prefix: bool,
    scroll: UniformListScrollHandle,
    selected: Option<usize>,
    error: Option<String>,
    work: Option<Task<()>>,
}

impl App {
    pub(super) fn reset_path_suggestions(&mut self) {
        self.pane_mut().path_editor = PathEditor::default();
    }

    pub(super) fn check_path_input(
        &mut self,
        submit: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pane = self.pane();
        let value = pane.search.read(cx).value();
        if !pane.browser.search_options.accepts_paths()
            || !pane.search_visible()
            || !is_navigation_path(&value)
        {
            self.reset_path_suggestions();
            cx.notify();
            return;
        }
        // 补上分隔符后仍是同一目录，保留已有列表供下一次 Tab 使用。
        if !submit
            && pane.path_editor.reuse_prefix
            && pane.path_editor.suggestions.prefix == value.as_ref()
        {
            self.pane_mut().path_editor.reuse_prefix = false;
            return;
        }
        if submit {
            if !self.pane_changes_allowed() {
                return;
            }
            let editor = &pane.path_editor;
            if let Some(suggestion) = editor
                .selected
                .and_then(|index| editor.suggestions.path(index))
            {
                fill_path_suggestion(&pane.search, &suggestion, window, cx);
                return;
            }
        }
        let pane_id = pane.id;
        let show_hidden = pane.browser.show_hidden;
        let home = self.home().map(Path::to_owned);
        let base = self.location().map(Path::to_owned).or_else(|| home.clone());
        self.reset_path_suggestions();
        cx.notify();
        let editor = &mut self.pane_mut().path_editor;

        // 防抖和扫描期间记录 Tab，输入变化时随编辑器一起重置。
        editor.pending_tabs = (!submit).then_some(0);
        let request = Arc::downgrade(&editor.request);
        editor.work = Some(cx.spawn_in(window, async move |this, cx| {
            let executor = cx.background_executor();
            if !submit {
                executor.timer(SUGGESTION_DELAY).await;
            }
            let scan_request = request.clone();
            let result = executor
                .spawn(async move {
                    if submit {
                        PathLookup::Open(validate_location(
                            &value,
                            base.as_deref(),
                            home.as_deref(),
                        ))
                    } else {
                        PathLookup::Suggest(scan_suggestions(
                            &value,
                            base.as_deref(),
                            home.as_deref(),
                            show_hidden,
                            || scan_request.strong_count() == 0,
                        ))
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.with_pane(pane_id, |this| {
                    // 只允许当前请求回填候选或执行待处理的 Tab。
                    if !request.ptr_eq(&Arc::downgrade(&this.pane().path_editor.request)) {
                        return;
                    }
                    match result {
                        PathLookup::Open(Ok((path, kind))) => {
                            this.cancel_search(window, cx);
                            if kind == vfs::EntryKind::Directory {
                                this.navigate(path, window, cx);
                            } else {
                                this.open_file_target(path, kind, window, cx);
                            }
                        }
                        PathLookup::Open(Err(error)) => {
                            this.pane_mut().path_editor.error = Some(error);
                        }
                        PathLookup::Suggest(suggestions) => {
                            let editor = &mut this.pane_mut().path_editor;
                            editor.suggestions = Arc::new(suggestions);
                            let tabs = editor.pending_tabs.take().unwrap_or_default();
                            if tabs > 0 {
                                this.complete_path(tabs, window, cx);
                            }
                        }
                    }
                    cx.notify();
                });
            });
        }));
    }

    fn complete_path(&mut self, tabs: u8, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.pane_mut();
        let editor = &mut pane.path_editor;
        if let Some(pending) = &mut editor.pending_tabs {
            *pending = pending.saturating_add(tabs);
            return;
        }
        let input = pane.search.read(cx).value();
        if let Some(value) = editor.suggestions.complete(&input, editor.selected, tabs) {
            editor.reuse_prefix = value == editor.suggestions.prefix;
            fill_path_suggestion(&pane.search, &value, window, cx);
        }
    }

    fn address_key_context(&self, cx: &Context<Self>) -> &'static str {
        let pane = self.pane();
        let browser = &pane.browser;
        if browser.search_options.accepts_paths()
            && is_navigation_path(&pane.search.read(cx).value())
        {
            "SearchField PathInput"
        } else if !browser.query.is_empty()
            && !browser.visible.is_empty()
            && browser.search_error().is_none()
            // 本地过滤完成前仍显示旧列表，递归搜索可以直接选择已返回的结果。
            && (self.recursive_search() || browser.filtering == FilterPhase::Idle)
        {
            RESULTS_CONTEXT
        } else {
            "SearchField"
        }
    }

    pub(super) fn focus_file_boundary(
        &mut self,
        first: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_changes_allowed() {
            cx.propagate();
            return;
        }
        let pane_id = self.tab().focused_pane().id;
        self.with_pane(pane_id, |this| {
            let search = this.pane().search.read(cx).focus_handle(cx);
            let from_results =
                search.is_focused(window) && this.address_key_context(cx) == RESULTS_CONTEXT;
            if !this.focus.is_focused(window) && !from_results {
                cx.propagate();
                return;
            }
            if this.pane_mut().browser.select_file_boundary(first) {
                cx.stop_propagation();
                window.focus(&this.focus, cx);
                cx.notify();
            }
        });
    }

    fn move_path_suggestion(&mut self, forward: bool, cx: &mut Context<Self>) {
        let editor = &mut self.pane_mut().path_editor;
        let count = editor.suggestions.names.len();
        if count == 0 {
            cx.propagate();
            return;
        }
        let selected = match (editor.selected, forward) {
            (Some(index), true) => (index + 1) % count,
            (Some(index), false) => (index + count - 1) % count,
            (None, true) => 0,
            (None, false) => count - 1,
        };
        editor.selected = Some(selected);
        editor
            .scroll
            .scroll_to_item(selected, ScrollStrategy::Nearest);
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn path_editor_view(
        &self,
        field: AnyElement,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let pane = self.pane();
        let editor = &pane.path_editor;
        let input = pane.search.clone();
        let danger = cx.theme().danger;
        let hover = cx.theme().list_hover;
        let selected_bg = file_selection_color(cx.theme().mode);
        let selected_fg = cx.theme().popover_foreground;
        let muted = cx.theme().muted_foreground;
        v_flex()
            .id("navigation-input")
            .key_context(self.address_key_context(cx))
            .on_action(
                cx.listener(|this, _: &super::keymap::ToggleRipgrep, window, cx| {
                    if this.location().is_none()
                        || this.pane().browser.search_options.local_filter()
                    {
                        cx.propagate();
                        return;
                    }
                    cx.stop_propagation();
                    let pane = this.pane();
                    if pane.browser.search_options.accepts_paths()
                        && is_navigation_path(&pane.search.read(cx).value())
                    {
                        this.complete_path(1, window, cx);
                        return;
                    }
                    let mut options = this.pane().browser.search_options.clone();
                    options = options.toggled();
                    this.change_search_options(options, window, cx);
                }),
            )
            .on_action(cx.listener(|this, _: &NextPathSuggestion, _, cx| {
                this.move_path_suggestion(true, cx);
            }))
            .on_action(cx.listener(|this, _: &PreviousPathSuggestion, _, cx| {
                this.move_path_suggestion(false, cx);
            }))
            .min_w_0()
            .flex_1()
            .relative()
            .child(field)
            .when_some(editor.error.clone(), |view, error| {
                view.child(
                    div()
                        .id("path-editor-error")
                        .truncate()
                        .text_xs()
                        .text_color(danger)
                        .child(error.clone())
                        .tooltip(move |window, cx| Tooltip::new(error.clone()).build(window, cx)),
                )
            })
            .when(!editor.suggestions.names.is_empty(), |view| {
                let suggestions = editor.suggestions.clone();
                let selection = editor.selected;
                let rows = u8::try_from(suggestions.names.len())
                    .unwrap_or(VISIBLE_ROWS)
                    .min(VISIBLE_ROWS);
                let height = px(ROW_HEIGHT * f32::from(rows));
                view.child(deferred(
                    popup_surface("path-completions", cx)
                        .absolute()
                        .left_0()
                        .right_0()
                        .top(relative(1.))
                        .occlude()
                        .p_1()
                        .child(
                            uniform_list(
                                "path-results",
                                suggestions.names.len(),
                                move |range, _, _| {
                                    range
                                        .map(|index| {
                                            let parent = &suggestions.prefix;
                                            let name = &suggestions.names[index];
                                            let input = input.clone();
                                            let suggestion = format!("{parent}{name}");
                                            let value = suggestion.clone();
                                            let selected = selection == Some(index);
                                            h_flex()
                                                .id(("path-suggestion", index))
                                                .h(px(ROW_HEIGHT))
                                                .min_w_0()
                                                .px_1()
                                                .text_sm()
                                                .rounded_sm()
                                                .role(Role::Button)
                                                .when(selected, |row| row.bg(selected_bg))
                                                .cursor_pointer()
                                                .when(!selected, |row| {
                                                    row.hover(move |style| style.bg(hover))
                                                })
                                                .on_click(move |_, window, cx| {
                                                    fill_path_suggestion(&input, &value, window, cx)
                                                })
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_color(if selected {
                                                            selected_fg
                                                        } else {
                                                            muted
                                                        })
                                                        .child(parent.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .child(name.to_owned()),
                                                )
                                                .tooltip({
                                                    move |window, cx| {
                                                        Tooltip::new(suggestion.clone())
                                                            .build(window, cx)
                                                    }
                                                })
                                        })
                                        .collect()
                                },
                            )
                            .track_scroll(&editor.scroll)
                            .h(height)
                            .w_full(),
                        )
                        .when(
                            editor.suggestions.names.len() > usize::from(VISIBLE_ROWS),
                            |popup| {
                                popup
                                    .child(Scrollbar::vertical(&editor.scroll).id("path-scrollbar"))
                            },
                        ),
                ))
            })
    }
}

fn fill_path_suggestion(
    input: &Entity<InputState>,
    value: &str,
    window: &mut Window,
    cx: &mut gpui_kit::App,
) {
    input.update(cx, |input, cx| {
        input.replace_all(value.to_owned(), window, cx);
        input.focus(window, cx);
    });
}

enum PathLookup {
    Open(Result<(PathBuf, vfs::EntryKind), String>),
    Suggest(Suggestions),
}

fn resolve_path(value: &str, base: Option<&Path>, home: Option<&Path>) -> Option<PathBuf> {
    let path = Path::new(value);
    if path.is_absolute() {
        Some(path.to_owned())
    } else if value == "~" {
        home.map(Path::to_owned)
    } else if let Some(rest) = value.strip_prefix("~/") {
        home.map(|home| home.join(rest.trim_start_matches('/')))
    } else {
        base.map(|base| base.join(path))
    }
}

fn validate_location(
    value: &str,
    base: Option<&Path>,
    home: Option<&Path>,
) -> Result<(PathBuf, vfs::EntryKind), String> {
    let path = resolve_path(value, base, home).ok_or(tr!("pane.enter_a_valid_absolute_path"))?;
    let path = path.canonicalize().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => tr!("pane.folder_not_found").into(),
        std::io::ErrorKind::PermissionDenied => tr!("pane.permission_denied_for_this_path").into(),
        _ => tr!("pane.could_not_open_folder", error = error),
    })?;
    let metadata = path
        .metadata()
        .map_err(|error| tr!("pane.could_not_access_path", error = error))?;
    let kind = if metadata.is_dir() {
        vfs::EntryKind::Directory
    } else if metadata.is_file() {
        vfs::EntryKind::File
    } else {
        return Err(tr!("pane.not_a_regular_file_or_folder").into());
    };
    Ok((path, kind))
}

fn scan_suggestions(
    value: &str,
    base: Option<&Path>,
    home: Option<&Path>,
    show_hidden: bool,
    cancelled: impl Fn() -> bool,
) -> Suggestions {
    if cancelled() {
        return Suggestions::default();
    }
    let Some(path) = resolve_path(value, base, home) else {
        return Suggestions::default();
    };
    let (entries, prefix, partial) = match path.read_dir() {
        Ok(entries) => {
            let mut prefix = value.to_owned();
            if !prefix.ends_with(MAIN_SEPARATOR) {
                prefix.push(MAIN_SEPARATOR);
            }
            (entries, prefix, "")
        }
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) && !value.ends_with(MAIN_SEPARATOR) =>
        {
            let start = value
                .rfind(MAIN_SEPARATOR)
                .map_or(0, |index| index + MAIN_SEPARATOR.len_utf8());
            let (parent, partial) = value.split_at(start);
            let Some(entries) =
                resolve_path(parent, base, home).and_then(|path| path.read_dir().ok())
            else {
                return Suggestions::default();
            };
            (entries, parent.to_owned(), partial)
        }
        Err(_) => return Suggestions::default(),
    };
    let mut names = Vec::new();
    for entry in entries.flatten() {
        if cancelled() {
            return Suggestions::default();
        }
        let Ok(mut entry_name) = entry.file_name().into_string() else {
            continue;
        };
        if !entry_name.starts_with(partial)
            || entry_name == partial
            || (!show_hidden && !partial.starts_with('.') && entry_name.starts_with('.'))
        {
            continue;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let directory = kind.is_dir() || (kind.is_symlink() && entry.path().is_dir());
        if directory {
            entry_name.push(MAIN_SEPARATOR);
            names.push(entry_name);
        } else if kind.is_file() || (kind.is_symlink() && entry.path().is_file()) {
            names.push(entry_name);
        }
    }
    if cancelled() {
        return Suggestions::default();
    }
    names.sort_unstable();
    Suggestions { prefix, names }
}

#[cfg(test)]
mod tests {
    use super::{Path, resolve_path, scan_suggestions, validate_location};

    fn path_suggestions(
        value: &str,
        base: Option<&Path>,
        home: Option<&Path>,
        show_hidden: bool,
    ) -> Vec<String> {
        let results = scan_suggestions(value, base, home, show_hidden, || false);
        (0..results.names.len())
            .filter_map(|i| results.path(i))
            .collect()
    }

    #[test]
    fn tab_completes_directory_before_its_children() {
        let mut results = super::Suggestions {
            prefix: "/data/".into(),
            names: vec!["item".into(), "other/".into()],
        };
        assert_eq!(
            results.complete("/data", None, 1).as_deref(),
            Some("/data/")
        );
        assert_eq!(
            results.complete("/data/", None, 1).as_deref(),
            Some("/data/item")
        );
        assert_eq!(
            results.complete("/data", None, 2).as_deref(),
            Some("/data/item")
        );
        assert_eq!(
            results.complete("/data", Some(1), 1).as_deref(),
            Some("/data/other/")
        );
        assert_eq!(
            results.complete("/data/it", None, 1).as_deref(),
            Some("/data/item")
        );
        results.names.clear();
        assert_eq!(
            results.complete("/data", None, 1).as_deref(),
            Some("/data/")
        );
        assert_eq!(results.complete("/data/", None, 1), None);
    }

    #[test]
    fn expands_home_and_resolves_relative_paths_against_the_current_directory() {
        let home = Path::new("/home/test");
        let base = Path::new("/work");
        for (input, expected) in [
            ("~", "/home/test"),
            ("~//my files", "/home/test/my files"),
            ("my files", "/work/my files"),
            ("/tmp/my files", "/tmp/my files"),
        ] {
            assert_eq!(
                resolve_path(input, Some(base), Some(home)).as_deref(),
                Some(Path::new(expected)),
            );
        }
        assert_eq!(resolve_path("relative", None, None), None);
    }

    #[test]
    fn suggests_matching_entries_and_validates_the_destination() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("ktfm-test-path-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root)?;
        let result = (|| {
            std::fs::create_dir_all(root.join("my folder").join("child"))?;
            std::fs::create_dir(root.join(".hidden folder"))?;
            std::fs::write(root.join("my file"), "")?;
            assert_eq!(
                path_suggestions("~/", Some(&root), Some(&root), false),
                ["~/my file", "~/my folder/"]
            );
            assert_eq!(
                path_suggestions("./", Some(&root), None, false),
                ["./my file", "./my folder/"]
            );
            assert_eq!(
                path_suggestions("./", Some(&root), None, true),
                ["./.hidden folder/", "./my file", "./my folder/"]
            );
            let matches = scan_suggestions("./my folder", Some(&root), None, false, || false);
            let directory = matches.complete("./my folder", None, 1).unwrap();
            assert_eq!(directory, "./my folder/");
            assert_eq!(
                matches.complete(&directory, None, 1).as_deref(),
                Some("./my folder/child/")
            );
            for input in ["./my folder", "./my folder/"] {
                assert_eq!(
                    path_suggestions(input, Some(&root), None, false),
                    ["./my folder/child/"],
                );
            }
            assert_eq!(
                path_suggestions("./my fold", Some(&root), None, false),
                ["./my folder/"]
            );
            assert_eq!(
                path_suggestions("./my file", Some(&root), None, false),
                Vec::<String>::new()
            );
            assert_eq!(
                validate_location("my folder/..", Some(&root), None),
                Ok((root.canonicalize()?, vfs::EntryKind::Directory))
            );
            assert_eq!(
                validate_location("my file", Some(&root), None).unwrap().1,
                vfs::EntryKind::File
            );
            assert!(validate_location("missing", Some(&root), None).is_err());
            Ok(())
        })();
        std::fs::remove_dir_all(root)?;
        result
    }

    #[test]
    fn keeps_matches_beyond_the_visible_rows() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("ktfm-test-many-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root)?;
        let expected: Vec<_> = (0..36)
            .map(|i| format!("{}/item-{i:02}", root.display()))
            .collect();
        for path in expected.iter().rev() {
            std::fs::write(path, "")?;
        }
        let checks = std::cell::Cell::new(0);
        let cancelled = scan_suggestions("./", Some(&root), None, false, || {
            checks.set(checks.get() + 1);
            checks.get() >= 5
        });
        assert_eq!(cancelled.names, Vec::<String>::new());
        assert_eq!(checks.get(), 5);
        for suffix in ["", "/", "/item-"] {
            assert_eq!(
                path_suggestions(&format!("{}{suffix}", root.display()), None, None, false),
                expected
            );
        }
        std::fs::remove_dir_all(root)
    }

    #[test]
    fn chinese_completion_preserves_spaces_and_unicode() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("ktfm-test-input-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root)?;
        std::fs::create_dir(root.join("设计 文档📁"))?;
        assert_eq!(
            path_suggestions("./设计 文", Some(&root), None, false),
            ["./设计 文档📁/"]
        );
        std::fs::remove_dir_all(root)
    }
    #[test]
    fn completes_only_the_last_component_of_a_path() -> std::io::Result<()> {
        let root = std::env::temp_dir().join(format!("ktfm-test-path-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root)?;
        let result = (|| {
            std::fs::create_dir_all(root.join("a/b/cxx-work"))?;
            std::fs::create_dir_all(root.join("a/b/.cxx-cache"))?;
            std::fs::create_dir(root.join("a/b/notes"))?;
            std::fs::write(root.join("a/b/cxx.txt"), "")?;

            for prefix in [
                "a/b/".into(),
                "~/a/b/".into(),
                format!("{}/a/b/", root.display()),
            ] {
                assert_eq!(
                    path_suggestions(&format!("{prefix}cxx"), Some(&root), Some(&root), false),
                    [format!("{prefix}cxx-work/"), format!("{prefix}cxx.txt")]
                );
            }
            assert_eq!(
                path_suggestions("a/b/.cx", Some(&root), None, false),
                ["a/b/.cxx-cache/"]
            );
            assert_eq!(
                path_suggestions("a/b/cxx/", Some(&root), None, false),
                Vec::<String>::new()
            );
            assert_eq!(
                path_suggestions("a/missing/cxx", Some(&root), None, false),
                Vec::<String>::new()
            );
            Ok(())
        })();
        std::fs::remove_dir_all(root)?;
        result
    }
}
