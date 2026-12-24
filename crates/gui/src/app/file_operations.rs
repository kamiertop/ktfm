//! 文件菜单和快捷键共用的动作分发。

use std::path::{Path, PathBuf};

use archive::ExtractOptions;
use archive::format::CompressKind;
use daemon::files::TransferMode;
use daemon::job::FileJob;
use gpui_kit::prelude::*;
use gpui_kit::{Action, PathPromptOptions, Result, Window};
use settings::config::tab::Location;
use vfs::EntryKind;

use super::App;

mod clipboard;
mod editor;
mod jobs;
mod properties;
mod worker;

pub(super) use clipboard::{FileClipboard, clipboard_marker};
pub(super) use editor::FileNameEditor;
pub use jobs::FileJobs;
pub(super) use jobs::{FileOperationNotice, PendingCopyConflict, RunningFileJob};
pub(super) use properties::FileProperties;

/// 文件操作命令。既是右键菜单的载荷，也是键绑定的动作：
/// 键盘与菜单共用 [`App::file_action`] 一个分发入口。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FileAction {
    NewFolder,
    NewDocument,
    SelectAll,
    SelectPattern,
    InvertSelection,
    CopyPath,
    CopyRelative,
    CopyUri,
    Properties,
    Rename,
    Compress,
    Extract,
    Cut,
    Copy,
    Duplicate,
    Paste,
    Undo,
    Trash,
    DeletePermanently,
    RestoreTrash,
    DeleteFromTrash,
    EmptyTrash,
    CopyTrashTo,
    MoveTrashTo,
}

/// 手工实现 [`Action`]：动作名按变体区分，供 `Unbind` 按名解绑。
/// 不支持从 JSON 构建（本应用不用 JSON 键位表）。
impl Action for FileAction {
    fn boxed_clone(&self) -> Box<dyn Action> {
        Box::new(*self)
    }

    fn partial_eq(&self, action: &dyn Action) -> bool {
        action
            .as_any()
            .downcast_ref::<Self>()
            .is_some_and(|other| other == self)
    }

    fn name(&self) -> &'static str {
        match self {
            Self::NewFolder => "file_manager::NewFolder",
            Self::NewDocument => "file_manager::NewDocument",
            Self::SelectPattern => "file_manager::SelectPattern",
            Self::InvertSelection => "file_manager::InvertSelection",
            Self::CopyPath => "file_manager::CopyPath",
            Self::CopyRelative => "file_manager::CopyRelative",
            Self::CopyUri => "file_manager::CopyUri",
            Self::SelectAll => "file_manager::SelectAll",
            Self::Properties => "file_manager::Properties",
            Self::Rename => "file_manager::Rename",
            Self::Compress => "file_manager::Compress",
            Self::Extract => "file_manager::Extract",
            Self::Cut => "file_manager::Cut",
            Self::Copy => "file_manager::Copy",
            Self::Duplicate => "file_manager::Duplicate",
            Self::Paste => "file_manager::Paste",
            Self::Undo => "file_manager::Undo",
            Self::Trash => "file_manager::Trash",
            Self::DeletePermanently => "file_manager::DeletePermanently",
            Self::RestoreTrash => "file_manager::RestoreTrash",
            Self::DeleteFromTrash => "file_manager::DeleteFromTrash",
            Self::EmptyTrash => "file_manager::EmptyTrash",
            Self::CopyTrashTo => "file_manager::CopyTrashTo",
            Self::MoveTrashTo => "file_manager::MoveTrashTo",
        }
    }

    fn name_for_type() -> &'static str {
        "file_manager::FileAction"
    }

    fn build(_: serde_json::Value) -> Result<Box<dyn Action>> {
        Err(anyhow::anyhow!("FileAction 不支持按名称构建"))
    }
}

#[derive(Clone)]
pub(super) struct FileMenuTarget {
    pub(super) pane_id: uuid::Uuid,
    pub(super) navigation_revision: u64,
    pub(super) path: Option<PathBuf>,
}

impl App {
    /// 键盘快捷键的分发入口（由 `keymap::SHORTCUTS` 的键绑定触发）。
    ///
    /// 焦点在输入框（重命名、搜索等）时不拦截也不执行，让按键继续
    /// 传给输入框做文本复制等操作。
    pub(super) fn file_shortcut(
        &mut self,
        action: FileAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.focus.is_focused(window) || self.file_name_editor.is_some() {
            cx.propagate();
            return;
        }
        cx.stop_propagation();
        self.file_action(action, None, window, cx);
    }

    pub(super) fn has_regular_file_job(&self) -> bool {
        self.file_jobs.iter().any(|job| !job.kind.is_archive())
    }

    pub(super) fn extraction_source(&self) -> Option<&Path> {
        let entry = self.pane().browser.single_selected_entry()?;
        (entry.kind == EntryKind::File && CompressKind::for_path(&entry.path).is_supported())
            .then_some(entry.path.as_path())
    }

    pub(super) fn compression_sources(&self) -> Option<Vec<PathBuf>> {
        let mut selected = self.pane().browser.selected_entries();
        let first = selected.next()?;
        let parent = first.path.parent()?;
        let mut sources = Vec::new();
        for entry in std::iter::once(first).chain(selected) {
            if !matches!(entry.kind, EntryKind::File | EntryKind::Directory)
                || entry.path.parent() != Some(parent)
            {
                return None;
            }
            sources.push(entry.path.clone());
        }
        Some(sources)
    }

    pub(super) fn file_action(
        &mut self,
        action: FileAction,
        menu_target: Option<&FileMenuTarget>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.pane_changes_allowed()
            || (self.has_regular_file_job()
                && !matches!(
                    action,
                    FileAction::SelectAll
                        | FileAction::SelectPattern
                        | FileAction::InvertSelection
                        | FileAction::CopyPath
                        | FileAction::CopyRelative
                        | FileAction::CopyUri
                        | FileAction::Properties
                        | FileAction::Cut
                        | FileAction::Copy
                        | FileAction::Compress
                        | FileAction::Extract
                ))
        {
            return;
        }
        let mut menu_entry = None;
        if let Some(target) = menu_target {
            if target.pane_id != self.pane().id
                || target.navigation_revision != self.pane().navigation_revision
            {
                return;
            }
            if let Some(path) = &target.path {
                let Some(index) = self.pane().browser.visible_entry_index(path) else {
                    return;
                };
                menu_entry = Some(index);
                if self.pane_mut().browser.select_for_context_menu(index) {
                    cx.notify();
                }
            }
        }
        window.focus(&self.focus, cx);
        // 最近访问中的删除操作仅移除记录，失效路径也可清理。
        if self.current_location() == Some(&Location::Recent)
            && matches!(action, FileAction::Trash | FileAction::DeletePermanently)
        {
            self.remove_selected_recent(cx);
            return;
        }
        if self.in_trash() && matches!(action, FileAction::CopyTrashTo | FileAction::MoveTrashTo) {
            let mode = if action == FileAction::CopyTrashTo {
                TransferMode::Copy
            } else {
                TransferMode::Move
            };
            self.choose_trash_destination(mode, window, cx);
            return;
        }
        if self.in_trash()
            && !matches!(
                action,
                FileAction::SelectAll
                    | FileAction::InvertSelection
                    | FileAction::SelectPattern
                    | FileAction::Cut
                    | FileAction::Copy
                    | FileAction::Properties
                    | FileAction::Undo
            )
        {
            self.trash_action(action, window, cx);
            return;
        }
        match action {
            FileAction::Undo => {
                if self.can_undo_file_operation(cx) {
                    let steps = cx.global_mut::<FileJobs>().take_undo();
                    self.run_file_job(FileJob::Undo(steps), window, cx);
                }
            }
            FileAction::CopyPath | FileAction::CopyRelative | FileAction::CopyUri => {
                self.copy_selected_paths(action, cx)
            }
            FileAction::SelectPattern => self.edit_pattern(window, cx),
            FileAction::InvertSelection => {
                self.pane_mut()
                    .browser
                    .select_matching(|_, selected| !selected);
                cx.notify();
            }
            FileAction::SelectAll => {
                self.pane_mut().browser.select_all();
                cx.notify();
            }
            FileAction::Properties => {
                if menu_target.is_some() && menu_entry.is_none() {
                    self.open_directory_properties(window, cx);
                } else {
                    self.open_status_properties(window, cx);
                }
            }
            FileAction::NewFolder | FileAction::NewDocument => {
                self.edit_new_file(action, window, cx)
            }
            FileAction::Extract => {
                if let Some(source) = self.extraction_source().map(Path::to_owned) {
                    self.edit_extraction(source, ExtractOptions::default(), None, window, cx);
                }
            }
            FileAction::Compress => self.edit_compression(window, cx),
            FileAction::Duplicate => {
                let Some(directory) = self.location().map(Path::to_owned) else {
                    return;
                };
                if self.recursive_search() {
                    return;
                }
                let sources: Vec<_> = self
                    .pane()
                    .browser
                    .selected_paths_in_display_order()
                    .filter(|path| path.parent() == Some(directory.as_path()))
                    .map(Path::to_owned)
                    .collect();
                if !sources.is_empty() {
                    self.run_file_job(
                        FileJob::Transfer {
                            sources: sources.into(),
                            directory,
                            mode: TransferMode::Copy,
                            duplicate_on_same_directory_paste: true,
                        },
                        window,
                        cx,
                    );
                }
            }
            FileAction::Rename => self.edit_rename(window, cx),
            FileAction::Cut | FileAction::Copy | FileAction::Trash => {
                let paths: Vec<_> = self
                    .pane()
                    .browser
                    .selected_paths_in_display_order()
                    .map(Path::to_owned)
                    .collect();
                if paths.is_empty() {
                    return;
                }
                if matches!(action, FileAction::Trash) {
                    self.run_file_job(FileJob::Trash(paths), window, cx);
                } else {
                    self.copy_to_clipboard(action, paths, cx);
                }
            }
            FileAction::DeletePermanently => self.delete_selected_permanently(window, cx),
            FileAction::Paste => self.paste_files(menu_entry, window, cx),
            FileAction::RestoreTrash
            | FileAction::DeleteFromTrash
            | FileAction::EmptyTrash
            | FileAction::CopyTrashTo
            | FileAction::MoveTrashTo => {}
        }
    }

    fn choose_trash_destination(
        &mut self,
        mode: TransferMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sources = self.selected_trash_sources();
        if sources.is_empty() {
            return;
        }
        let pane = self.pane().id;
        let revision = self.pane().navigation_revision;
        let label = match mode {
            TransferMode::Copy => tr!("task.choose_copy_destination"),
            TransferMode::Move => tr!("task.choose_move_destination"),
        };
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(label.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = selection.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.with_pane(pane, |this| {
                    if this.pane().navigation_revision != revision || this.has_regular_file_job() {
                        return;
                    }
                    match result {
                        Ok(Ok(Some(paths))) => {
                            if let Some(directory) = paths.into_iter().next() {
                                this.run_file_job(
                                    FileJob::TransferFromTrash {
                                        sources: sources.into(),
                                        directory,
                                        mode,
                                    },
                                    window,
                                    cx,
                                );
                            }
                        }
                        Ok(Ok(None)) => {}
                        Ok(Err(error)) => this.show_destination_error(&error.to_string(), cx),
                        Err(error) => this.show_destination_error(&error.to_string(), cx),
                    }
                });
            });
        })
        .detach();
    }

    fn show_destination_error(&mut self, error: &str, cx: &mut Context<Self>) {
        self.pane_mut().browser.action_error =
            Some(tr!("task.could_not_choose_destination", error = error));
        cx.notify();
    }
}
