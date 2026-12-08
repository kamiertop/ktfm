use std::cell::Cell;
use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use archive::format::CompressKind;
use archive::{ArchivePasswordError, CompressionFormat, ExtractOptions, JobControl};
use daemon::files;
use daemon::files::{CreateKind, TransferMode};
use daemon::job::{FileJob, JobKind, JobResult, TrashTransferSource};
use gpui_kit::assets::IconName;
use gpui_kit::base::{Dialog, Disableable as _, POPUP_PRIORITY};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Action, Anchor, AppContext, Bounds, Div, Entity, FocusHandle, FontWeight, Global, MouseButton,
    PathPromptOptions, Pixels, Point, Result, Role, Stateful, Subscription, Window, anchored,
    black, canvas, deferred, div, point, px, relative, rgba,
};
use vfs::{EntryAccess, EntryKind, EntryOrigin};
use zeroize::Zeroizing;

use super::App;
use super::browser::DirectoryState;
use super::directory_properties::{DirectoryProperties, access_details};
use super::keymap::CancelFileName;
use super::preferences::ActivePreferences;
use super::trash::run_trash_with_prompt;
use super::video_properties::VideoProperties;
use super::volumes::SharedStorage;
use crate::components::popup_surface;
use crate::model::entry_appearance;

use super::file_area::format_size;

/// 文件操作命令。既是右键菜单的载荷，也是键绑定的动作：
/// 键盘与菜单共用 [`App::file_action`] 一个分发入口。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FileAction {
    NewFolder,
    NewDocument,
    SelectAll,
    Properties,
    Rename,
    Compress,
    Extract,
    Cut,
    Copy,
    Paste,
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
            Self::SelectAll => "file_manager::SelectAll",
            Self::Properties => "file_manager::Properties",
            Self::Rename => "file_manager::Rename",
            Self::Compress => "file_manager::Compress",
            Self::Extract => "file_manager::Extract",
            Self::Cut => "file_manager::Cut",
            Self::Copy => "file_manager::Copy",
            Self::Paste => "file_manager::Paste",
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

#[derive(Default)]
pub(super) struct FileClipboard {
    paths: Arc<[PathBuf]>,
    trash_sources: Option<Arc<[TrashTransferSource]>>,
    transfer_mode: TransferMode,
    revision: u64,
    pasting: bool,
}

impl Global for FileClipboard {}

impl FileClipboard {
    pub(super) fn cancellable_mode(&self) -> Option<TransferMode> {
        (!self.pasting && !self.paths.is_empty()).then_some(self.transfer_mode)
    }

    pub(super) fn cancel(&mut self) {
        if self.cancellable_mode().is_some() {
            self.paths = Arc::default();
            self.trash_sources = None;
            self.transfer_mode = TransferMode::Copy;
            self.revision += 1;
        }
    }

    pub(super) fn mode_for_path(&self, path: &Path) -> Option<TransferMode> {
        self.paths
            .iter()
            .any(|source| source == path)
            .then_some(self.transfer_mode)
    }

    fn finish_job(&mut self, outcome: &JobResult, revision: u64, pasted: bool) {
        if pasted {
            self.pasting = false;
        }
        if self.revision != revision {
            return;
        }
        let sources = outcome
            .items
            .iter()
            .filter(|item| item.result.is_ok())
            .filter_map(|item| Some((item.source.as_deref()?, item.target.as_deref())));
        match outcome.kind {
            JobKind::Rename => {
                let mut sources = sources;
                if let Some((source, Some(target))) = sources.next()
                    && source != target
                {
                    self.paths = self
                        .paths
                        .iter()
                        .map(|path| match path.strip_prefix(source) {
                            Ok(suffix) if suffix.as_os_str().is_empty() => target.to_owned(),
                            Ok(suffix) => target.join(suffix),
                            Err(_) => path.clone(),
                        })
                        .collect();
                }
            }
            JobKind::Trash
            | JobKind::DeletePermanently
            | JobKind::RestoreTrash
            | JobKind::DeleteFromTrash
            | JobKind::EmptyTrash => {
                let sources = outcome
                    .items
                    .iter()
                    .filter(|item| item.result.is_ok())
                    .filter_map(|item| item.source.as_deref())
                    .collect::<HashSet<_>>();
                self.paths = self
                    .paths
                    .iter()
                    .filter(|path| !path.ancestors().any(|parent| sources.contains(parent)))
                    .cloned()
                    .collect();
            }
            JobKind::Transfer {
                mode: TransferMode::Move,
            } => {
                let sources = sources.map(|(source, _)| source).collect::<HashSet<_>>();
                self.paths = self
                    .paths
                    .iter()
                    .filter(|path| !sources.contains(path.as_path()))
                    .cloned()
                    .collect();
            }
            JobKind::TransferFromTrash {
                mode: TransferMode::Move,
            } => {
                let moved: HashSet<_> = outcome
                    .items
                    .iter()
                    .filter_map(|item| {
                        item.target.as_ref()?;
                        item.source.as_deref()
                    })
                    .collect();
                self.paths = self
                    .paths
                    .iter()
                    .filter(|path| !path.ancestors().any(|parent| moved.contains(parent)))
                    .cloned()
                    .collect();
            }
            JobKind::Create
            | JobKind::ExtractArchive
            | JobKind::Compress
            | JobKind::Transfer {
                mode: TransferMode::Copy,
            }
            | JobKind::TransferFromTrash {
                mode: TransferMode::Copy,
            } => {}
        }
        if let Some(sources) = &mut self.trash_sources {
            let retained: HashSet<_> = self.paths.iter().map(PathBuf::as_path).collect();
            *sources = sources
                .iter()
                .filter(|source| retained.contains(source.path.as_path()))
                .cloned()
                .collect();
            self.paths = sources.iter().map(|source| source.path.clone()).collect();
        }
    }
}

pub(super) fn clipboard_marker(mode: TransferMode, cx: &gpui_kit::App) -> Stateful<Div> {
    let (icon, label) = match mode {
        TransferMode::Move => (IconName::Scissors, "已剪切，等待粘贴"),
        TransferMode::Copy => (IconName::Copy, "已复制到剪贴板"),
    };
    let theme = cx.theme();
    h_flex()
        .id("clipboard-marker")
        .role(Role::Image)
        .aria_label(label)
        .tooltip(move |window, cx| Tooltip::new(label).build(window, cx))
        .size(px(20.))
        .flex_shrink_0()
        .justify_center()
        .rounded_md()
        .bg(theme.accent)
        .text_color(theme.accent_foreground)
        .child(Icon::new(icon).size(px(12.)))
}

#[derive(Default)]
pub struct FileJobs {
    running: usize,
    next_id: u64,
}

impl Global for FileJobs {}

impl FileJobs {
    pub fn quit_if_idle(cx: &mut gpui_kit::App) {
        if cx.windows().is_empty() && cx.global::<Self>().running == 0 {
            cx.quit();
        }
    }
}

pub(super) struct RunningFileJob {
    pub(super) id: u64,
    pub(super) name: Option<String>,
    pub(super) kind: JobKind,
    pub(super) tab_id: uuid::Uuid,
    pub(super) control: Arc<JobControl>,
}

enum NameTarget {
    Create {
        parent: PathBuf,
        kind: CreateKind,
    },
    Rename(RenameTarget),
    Extract {
        source: PathBuf,
        directory: PathBuf,
        password: Entity<InputState>,
        always_create_folder: bool,
    },
    Compress {
        sources: Vec<PathBuf>,
        format: CompressionFormat,
        password: Entity<InputState>,
    },
}

struct RenameTarget {
    source: PathBuf,
    pane_id: uuid::Uuid,
    bounds: Rc<Cell<Option<Bounds<Pixels>>>>,
}

pub(super) struct FileNameEditor {
    target: NameTarget,
    input: Entity<InputState>,
    error: Option<String>,
    _enter: Vec<Subscription>,
}

pub(super) struct FileProperties {
    target: PropertiesTarget,
    focus: FocusHandle,
    video: Option<Entity<VideoProperties>>,
}

enum PropertiesTarget {
    Entry {
        path: PathBuf,
        path_label: &'static str,
        kind: EntryKind,
        size: Option<u64>,
        directory: Option<Entity<DirectoryProperties>>,
        access: Option<EntryAccess>,
        deletion_date: Option<String>,
    },
    Selection {
        count: usize,
    },
    Volume(sys::mount::Volume),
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

    pub(super) fn can_paste(&self, cx: &gpui_kit::App) -> bool {
        self.can_paste_into(None, cx)
    }

    pub(super) fn can_paste_into(&self, entry: Option<usize>, cx: &gpui_kit::App) -> bool {
        self.paste_directory(entry).is_some() && self.paste_available(cx)
    }

    fn paste_available(&self, cx: &gpui_kit::App) -> bool {
        let clipboard = cx.global::<FileClipboard>();
        !clipboard.paths.is_empty()
            && !clipboard.pasting
            && !self.has_regular_file_job()
            && matches!(
                self.panes[self.pane_target].browser.state,
                DirectoryState::Ready(_)
            )
    }

    fn paste_directory(&self, entry: Option<usize>) -> Option<PathBuf> {
        if self.in_trash() {
            return None;
        }
        match entry {
            Some(index) => {
                let (path, EntryKind::Directory) = self.entry_target(index)? else {
                    return None;
                };
                Some(path)
            }
            None => self.location().map(Path::to_owned),
        }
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
        if self.file_name_editor.is_some()
            || self.file_properties.is_some()
            || self.trash_confirmation.is_some()
            || self.trash_failure_prompt.is_some()
            || (self.has_regular_file_job()
                && !matches!(
                    action,
                    FileAction::SelectAll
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
            if target.pane_id != self.panes[self.pane_target].id
                || target.navigation_revision != self.panes[self.pane_target].navigation_revision
            {
                return;
            }
            if let Some(path) = &target.path {
                let Some(index) = self.panes[self.pane_target]
                    .browser
                    .visible_entry_index(path)
                else {
                    return;
                };
                menu_entry = Some(index);
                if self.panes[self.pane_target]
                    .browser
                    .select_for_context_menu(index)
                {
                    cx.notify();
                }
            }
        }
        window.focus(&self.focus, cx);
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
                FileAction::SelectAll | FileAction::Cut | FileAction::Copy | FileAction::Properties
            )
        {
            self.trash_action(action, window, cx);
            return;
        }
        match action {
            FileAction::SelectAll => {
                self.panes[self.pane_target].browser.select_all();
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
                if matches!(
                    self.panes[self.pane_target].browser.state,
                    DirectoryState::Ready(_)
                ) && let Some(path) = self.location()
                {
                    let (kind, default_name) = if action == FileAction::NewFolder {
                        (CreateKind::Directory, "新建文件夹")
                    } else {
                        (CreateKind::Document, "新建文档.txt")
                    };
                    self.edit_file_name(
                        NameTarget::Create {
                            parent: path.to_owned(),
                            kind,
                        },
                        default_name,
                        window,
                        cx,
                    );
                }
            }
            FileAction::Extract => {
                if let Some(source) = self.extraction_source().map(Path::to_owned) {
                    self.edit_extraction(source, ExtractOptions::default(), None, window, cx);
                }
            }
            FileAction::Compress => {
                if let Some(sources) = self.compression_sources() {
                    let name = if let [source] = sources.as_slice() {
                        let file = self
                            .pane()
                            .browser
                            .selected_entries()
                            .next()
                            .is_some_and(|entry| entry.kind == EntryKind::File);
                        let basename = if file {
                            source.file_stem()
                        } else {
                            source.file_name()
                        };
                        basename.map_or_else(|| "归档".into(), |name| name.to_string_lossy())
                    } else {
                        "归档".into()
                    }
                    .into_owned();
                    let password =
                        cx.new(|cx| InputState::new(window, cx).masked(true).placeholder("密码"));
                    self.edit_file_name(
                        NameTarget::Compress {
                            sources,
                            format: CompressionFormat::default(),
                            password,
                        },
                        &name,
                        window,
                        cx,
                    );
                }
            }
            FileAction::Rename => {
                if self.panes[self.pane_target].browser.selection_len() != 1 {
                    return;
                }
                let entry = self.panes[self.pane_target]
                    .browser
                    .selected_entries()
                    .next();
                if let Some(entry) = entry.filter(|entry| entry.kind != EntryKind::Missing) {
                    let path = entry.path.clone();
                    let name = path
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned();
                    let pane = &mut self.panes[self.pane_target];
                    let Some(position) = pane.browser.visible_position(&path) else {
                        return;
                    };
                    pane.browser.restore_row = None;
                    pane.browser.reveal_row = Some(position);
                    let target = NameTarget::Rename(RenameTarget {
                        source: path,
                        pane_id: pane.id,
                        bounds: Rc::default(),
                    });
                    self.edit_file_name(target, &name, window, cx);
                }
            }
            FileAction::Cut | FileAction::Copy | FileAction::Trash => {
                let paths: Vec<_> = self.panes[self.pane_target]
                    .browser
                    .selected_entries()
                    .filter(|entry| entry.kind != EntryKind::Missing)
                    .map(|entry| entry.path.clone())
                    .collect();
                if paths.is_empty() {
                    return;
                }
                if matches!(action, FileAction::Trash) {
                    self.run_file_job(FileJob::Trash(paths), window, cx);
                } else {
                    let trash_sources = self
                        .in_trash()
                        .then(|| self.selected_trash_sources().into());
                    // 回收站条目的复制由专用任务保留原始文件名。
                    #[cfg(target_os = "linux")]
                    let action_error = if action == FileAction::Copy && trash_sources.is_none() {
                        sys::clipboard::copy_files(&paths)
                            .err()
                            .map(|error| format!("无法复制到系统剪贴板：{error}"))
                    } else {
                        None
                    };
                    #[cfg(not(target_os = "linux"))]
                    let action_error = None;
                    let clipboard = cx.global_mut::<FileClipboard>();
                    clipboard.revision += 1;
                    clipboard.paths = paths.into();
                    clipboard.trash_sources = trash_sources;
                    clipboard.transfer_mode = if action == FileAction::Cut {
                        TransferMode::Move
                    } else {
                        TransferMode::Copy
                    };
                    self.panes[self.pane_target].browser.action_error = action_error;
                    cx.notify();
                }
            }
            FileAction::DeletePermanently => self.delete_selected_permanently(window, cx),
            FileAction::Paste => {
                let entry = menu_entry.filter(|&index| {
                    self.entry_target(index)
                        .is_some_and(|(_, kind)| kind == EntryKind::Directory)
                });
                if self.paste_available(cx)
                    && let Some(directory) = self.paste_directory(entry)
                {
                    let duplicate_on_same_directory_paste = cx
                        .global::<ActivePreferences>()
                        .0
                        .operations
                        .duplicate_on_same_directory_paste;
                    let clipboard = cx.global_mut::<FileClipboard>();
                    clipboard.pasting = true;
                    let mode = clipboard.transfer_mode;
                    let job = match &clipboard.trash_sources {
                        Some(sources) => FileJob::TransferFromTrash {
                            sources: sources.clone(),
                            directory,
                            mode,
                        },
                        None => FileJob::Transfer {
                            sources: clipboard.paths.clone(),
                            directory,
                            mode,
                            duplicate_on_same_directory_paste,
                        },
                    };
                    self.run_file_job_inner(job, true, window, cx);
                }
            }
            FileAction::RestoreTrash
            | FileAction::DeleteFromTrash
            | FileAction::EmptyTrash
            | FileAction::CopyTrashTo
            | FileAction::MoveTrashTo => {}
        }
    }

    fn selected_trash_sources(&self) -> Vec<TrashTransferSource> {
        self.pane()
            .browser
            .selected_entries()
            .filter_map(|entry| {
                let EntryOrigin::Trash { identity, .. } = &entry.origin else {
                    return None;
                };
                (entry.kind != EntryKind::Missing).then(|| TrashTransferSource {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    identity: *identity,
                })
            })
            .collect()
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
            TransferMode::Copy => "选择复制目标文件夹",
            TransferMode::Move => "选择移动目标文件夹",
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
        self.panes[self.pane_target].browser.action_error =
            Some(format!("无法选择目标文件夹：{error}"));
        cx.notify();
    }

    fn edit_extraction(
        &mut self,
        source: PathBuf,
        options: ExtractOptions,
        password_error: Option<&ArchivePasswordError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let directory = options.directory.unwrap_or_else(|| {
            source
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."))
                .to_owned()
        });
        let value = directory.to_string_lossy().into_owned();
        let password = cx.new(|cx| {
            let hint = if password_error.is_some() {
                "密码"
            } else {
                "密码（加密归档时填写）"
            };
            InputState::new(window, cx).masked(true).placeholder(hint)
        });
        self.edit_file_name(
            NameTarget::Extract {
                source,
                directory,
                password: password.clone(),
                always_create_folder: options.always_create_folder,
            },
            &value,
            window,
            cx,
        );
        if let Some(password_error) = password_error {
            password.update(cx, |input, cx| input.focus(window, cx));
            if let Some(editor) = &mut self.file_name_editor {
                editor.error = Some(password_error.to_string());
            }
        }
    }

    fn choose_extract_destination(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self
            .file_name_editor
            .as_ref()
            .filter(|editor| matches!(editor.target, NameTarget::Extract { .. }))
        else {
            return;
        };
        let input = editor.input.clone();
        let selection = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择解压目标文件夹".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = selection.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(editor) = &mut this.file_name_editor else {
                    return;
                };
                if editor.input != input {
                    return;
                }
                let NameTarget::Extract { directory, .. } = &mut editor.target else {
                    return;
                };
                match result {
                    Ok(Ok(Some(paths))) => {
                        if let Some(path) = paths.into_iter().next() {
                            *directory = path;
                            let value = directory.to_string_lossy().into_owned();
                            input.update(cx, |input, cx| input.set_value(value, window, cx));
                            editor.error = None;
                        }
                    }
                    Ok(Ok(None)) => {}
                    Ok(Err(error)) => editor.error = Some(error.to_string()),
                    Err(error) => editor.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn editor_job_running(&self) -> bool {
        self.file_name_editor.as_ref().is_some_and(|editor| {
            matches!(
                editor.target,
                NameTarget::Create { .. } | NameTarget::Rename(_)
            ) && self.has_regular_file_job()
        })
    }

    fn edit_file_name(
        &mut self,
        target: NameTarget,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| InputState::new(window, cx).default_value(value.to_owned()));
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.select_all(window, cx);
        });
        let mut enter = vec![cx.subscribe_in(&input, window, Self::file_name_input_event)];
        if let NameTarget::Compress { password, .. } | NameTarget::Extract { password, .. } =
            &target
        {
            enter.push(cx.subscribe_in(password, window, Self::file_name_input_event));
        }
        self.file_name_editor = Some(FileNameEditor {
            target,
            input,
            error: None,
            _enter: enter,
        });
        cx.notify();
    }

    fn file_name_input_event(
        &mut self,
        _: &Entity<InputState>,
        event: &InputEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            event,
            InputEvent::PressEnter {
                secondary: false,
                shift: false
            }
        ) {
            self.submit_file_name(window, cx);
        }
    }

    fn clear_archive_password(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = &self.file_name_editor else {
            return;
        };
        let (NameTarget::Compress { password, .. } | NameTarget::Extract { password, .. }) =
            &editor.target
        else {
            return;
        };
        password.update(cx, |input, cx| input.set_value("", window, cx));
    }

    fn select_compression_format(
        &mut self,
        choice: CompressionFormat,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = &mut self.file_name_editor
            && let NameTarget::Compress {
                format, password, ..
            } = &mut editor.target
            && *format != choice
        {
            *format = choice;
            editor.error = None;
            password.update(cx, |input, cx| input.set_value("", window, cx));
            cx.notify();
        }
    }

    fn close_file_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_archive_password(window, cx);
        self.file_name_editor = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn close_file_name_on_mount(
        &mut self,
        mountpoint: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_name_editor.as_ref().is_some_and(|editor| {
            let path = match &editor.target {
                NameTarget::Create { parent, .. } => parent,
                NameTarget::Rename(rename) => &rename.source,
                NameTarget::Extract { source, .. } => source,
                NameTarget::Compress { sources, .. } => {
                    return sources.iter().any(|source| source.starts_with(mountpoint));
                }
            };
            path.starts_with(mountpoint)
        }) {
            self.close_file_name(window, cx);
        }
    }

    fn submit_file_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor_job_running() {
            return;
        }
        let Some(editor) = &mut self.file_name_editor else {
            return;
        };
        let target = match &editor.target {
            NameTarget::Extract {
                source,
                directory,
                password,
                always_create_folder,
            } => {
                let value = editor.input.read(cx).value();
                let password = Zeroizing::new(password.read(cx).text().to_string());
                if value.trim().is_empty() || value.contains('\0') {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "请输入目标文件夹",
                    ))
                } else if password.contains('\0') {
                    Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "请输入有效的密码",
                    ))
                } else {
                    let directory = if directory.to_string_lossy() == value.as_str() {
                        directory.clone()
                    } else {
                        source
                            .parent()
                            .unwrap_or_else(|| Path::new("."))
                            .join(value.as_str())
                    };
                    Ok(FileJob::ExtractArchive {
                        source: source.clone(),
                        options: ExtractOptions {
                            directory: Some(directory),
                            always_create_folder: *always_create_folder,
                        },
                        password: (!password.is_empty()).then_some(password),
                    })
                }
            }
            NameTarget::Create { parent, kind } => {
                files::named_path(parent, &editor.input.read(cx).value())
                    .map(|path| FileJob::Create { path, kind: *kind })
            }
            NameTarget::Compress {
                sources,
                format,
                password,
            } => {
                let value = editor.input.read(cx).value();
                let suffix = format!(".{}", format.extension());
                let name = value.strip_suffix(&suffix).unwrap_or(&value);
                files::named_path(Path::new(""), name).and_then(|name| {
                    let password = format
                        .requires_password()
                        .then(|| Zeroizing::new(password.read(cx).text().to_string()));
                    if password
                        .as_ref()
                        .is_some_and(|value| value.is_empty() || value.contains('\0'))
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidInput,
                            "请输入有效的密码",
                        ));
                    }
                    Ok(FileJob::Compress {
                        sources: sources.clone(),
                        name: name.into_os_string(),
                        format: *format,
                        password,
                    })
                })
            }
            NameTarget::Rename(RenameTarget { source, .. }) => source
                .parent()
                .ok_or_else(|| io::Error::other("无法修改根目录名称"))
                .and_then(|parent| {
                    let value = editor.input.read(cx).value();
                    let original = source.file_name().unwrap_or_default();
                    if original.to_string_lossy() == value.as_str() {
                        Ok(source.clone())
                    } else {
                        files::named_path(parent, &value)
                    }
                })
                .map(|target| FileJob::Rename {
                    source: source.clone(),
                    target,
                }),
        };
        match target {
            Ok(job) => {
                if job.kind().is_archive() {
                    self.close_file_name(window, cx);
                }
                self.run_file_job(job, window, cx);
            }
            Err(error) => {
                editor.error = Some(error.to_string());
                cx.notify();
            }
        }
    }

    pub(super) fn run_file_job(
        &mut self,
        job: FileJob,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_file_job_inner(job, false, window, cx);
    }

    fn run_file_job_inner(
        &mut self,
        job: FileJob,
        pasted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let kind = job.kind();
        let deletion_selection = match &job {
            FileJob::Trash(paths) | FileJob::DeleteFromTrash(paths) => {
                self.pane().browser.capture_deletion_selection(paths)
            }
            FileJob::DeletePermanently(targets) => self
                .pane()
                .browser
                .capture_deletion_selection(targets.iter().map(|target| &target.path)),
            _ => None,
        };
        let (name, extract_options) = match &job {
            FileJob::ExtractArchive {
                source, options, ..
            } => (
                source
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()),
                Some(options.clone()),
            ),
            FileJob::Compress { name, format, .. } => (
                Some(format!("{}.{}", name.to_string_lossy(), format.extension())),
                None,
            ),
            FileJob::Transfer {
                directory,
                mode: TransferMode::Move,
                ..
            }
            | FileJob::TransferFromTrash {
                directory,
                mode: TransferMode::Move,
                ..
            } => (Some(format!("到 {}", directory.display())), None),
            _ => (None, None),
        };
        let jobs = cx.global_mut::<FileJobs>();
        jobs.running += 1;
        let job_id = jobs.next_id;
        jobs.next_id += 1;
        let tab_id = self.pane().active_tab_id();
        let control = Arc::new(JobControl::default());
        self.file_jobs.push(RunningFileJob {
            id: job_id,
            kind,
            tab_id,
            name,
            control: control.clone(),
        });
        let watched = control.clone();
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let mut previous = None;
            loop {
                executor.timer(Duration::from_millis(125)).await;
                let current = watched.progress();
                let active = this
                    .update(cx, |this, cx| {
                        let active = this.file_jobs.iter().any(|task| task.id == job_id);
                        if active && previous != current {
                            cx.notify();
                        }
                        active
                    })
                    .unwrap_or(false);
                if !active {
                    break;
                }
                previous = current;
            }
        })
        .detach();
        let clipboard_revision = cx.global::<FileClipboard>().revision;
        self.panes[self.pane_target].browser.action_error = None;
        let named_job = matches!(kind, JobKind::Create | JobKind::Rename);
        if named_job && let Some(editor) = &mut self.file_name_editor {
            editor.error = None;
        }
        let pane_id = self.panes[self.pane_target].id;
        let navigation_revision = self.panes[self.pane_target].navigation_revision;
        let executor = cx.background_executor().clone();
        let app_context = cx.to_async();
        cx.spawn_in(window, async move |this, cx| {
            tracing::debug!(job_id, ?kind, "开始文件任务");
            let started = std::time::Instant::now();
            let outcome = match job {
                FileJob::Trash(paths) => run_trash_with_prompt(paths, &this, cx).await,
                job => {
                    let worker_control = control.clone();
                    executor
                        .spawn(async move { job.run_with_control(&worker_control) })
                        .await
                }
            };
            let mut errors = outcome
                .items
                .iter()
                .filter_map(|item| item.result.as_ref().err())
                .filter(|error| {
                    !control.is_cancelled()
                        && error
                            .get_ref()
                            .and_then(|source| source.downcast_ref::<ArchivePasswordError>())
                            .is_none()
                });
            if let Some(error) = errors.next() {
                let failures = 1 + errors.count();
                tracing::warn!(job_id, ?kind, failures, %error, "文件任务存在失败项");
            }
            tracing::debug!(
                job_id,
                ?kind,
                items = outcome.items.len(),
                elapsed_ms = started.elapsed().as_secs_f64() * 1_000.0,
                "结束文件任务"
            );
            // 窗口关闭后仍需结算任务并释放应用内剪贴板。
            app_context.update(|cx| {
                cx.global_mut::<FileJobs>().running -= 1;
                cx.global_mut::<FileClipboard>()
                    .finish_job(&outcome, clipboard_revision, pasted);
                SharedStorage::request_usage_refresh(cx);
                FileJobs::quit_if_idle(cx);
            });
            let _ = this.update_in(cx, |this, window, cx| {
                this.file_jobs.retain(|task| task.id != job_id);
                if control.is_cancelled() && (!kind.is_move() || outcome.items.is_empty()) {
                    cx.notify();
                    return;
                }
                if matches!(
                    kind,
                    JobKind::Transfer {
                        mode: TransferMode::Copy
                    }
                ) && outcome
                    .items
                    .iter()
                    .all(|item| item.result.is_ok() && item.target.is_none())
                {
                    cx.notify();
                    return;
                }
                this.refresh_other_job_panes(pane_id, navigation_revision, &outcome, cx);
                let error_target = if this.panes.iter().any(|pane| pane.id == pane_id) {
                    pane_id
                } else {
                    this.panes[this.active_pane].id
                };
                this.with_pane(error_target, |this| {
                    let still_here = error_target == pane_id
                        && this.pane().active_tab_id() == tab_id
                        && this.pane().navigation_revision == navigation_revision;
                    if still_here
                        && deletion_selection.is_some()
                        && outcome.items.iter().any(|item| item.result.is_ok())
                    {
                        this.panes[this.pane_target].browser.deletion_selection =
                            deletion_selection;
                    }
                    let mut failures = outcome.items.iter().filter_map(|item| {
                        let error = item.result.as_ref().err()?;
                        Some((item, error))
                    });
                    if let Some((item, error)) = failures.next() {
                        if still_here
                            && this.pane_changes_allowed()
                            && let Some(source) = &item.source
                            && let Some(password_error) = error
                                .get_ref()
                                .and_then(|source| source.downcast_ref::<ArchivePasswordError>())
                        {
                            this.edit_extraction(
                                source.clone(),
                                extract_options.unwrap_or_default(),
                                Some(password_error),
                                window,
                                cx,
                            );
                            return;
                        }
                        let failure_count = 1 + failures.count();
                        let path = item.target.as_ref().or(item.source.as_ref());
                        let error = match path {
                            Some(path)
                                if error.kind() == io::ErrorKind::AlreadyExists
                                    && kind != JobKind::RestoreTrash =>
                            {
                                format!("已存在同名项目：{}", path.display())
                            }
                            Some(path) => format!("{}：{error}", path.display()),
                            None => error.to_string(),
                        };
                        if named_job && let Some(editor) = &mut this.file_name_editor {
                            editor.error = Some(error);
                            editor.input.update(cx, |input, cx| input.focus(window, cx));
                        } else {
                            this.panes[this.pane_target].browser.action_error =
                                Some(format!("{failure_count} 项操作失败 · {error}"));
                            if still_here {
                                this.refresh_after_file_operation(None, None, cx);
                            }
                        }
                    } else {
                        if named_job && this.file_name_editor.is_some() {
                            this.close_file_name(window, cx);
                        }
                        if still_here {
                            let reveal = if named_job || kind.is_archive() {
                                outcome.items.first().and_then(|item| item.target.clone())
                            } else {
                                None
                            };
                            let changed = outcome
                                .items
                                .iter()
                                .flat_map(|item| {
                                    [item.source.as_ref(), item.target.as_ref()]
                                        .into_iter()
                                        .flatten()
                                })
                                .cloned()
                                .collect();
                            this.refresh_after_file_operation(reveal, Some(changed), cx);
                        }
                    }
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn refresh_other_job_panes(
        &mut self,
        origin: uuid::Uuid,
        revision: u64,
        outcome: &JobResult,
        cx: &mut Context<Self>,
    ) {
        let paths: Vec<_> = outcome
            .items
            .iter()
            .flat_map(|item| {
                [item.source.as_deref(), item.target.as_deref()]
                    .into_iter()
                    .flatten()
            })
            .collect();
        if paths.is_empty() {
            return;
        }
        for index in 0..self.panes.len() {
            let pane = &self.panes[index];
            if pane.id == origin && pane.navigation_revision == revision {
                continue;
            }
            self.with_pane(pane.id, |this| {
                use settings::config::tab::Location;

                let affected = match this.current_location() {
                    Some(Location::Directory { path }) => paths.iter().any(|changed| {
                        changed.parent() == Some(path.0.as_path())
                            || path.0.starts_with(changed)
                            || (this.recursive_search() && changed.starts_with(&path.0))
                    }),
                    Some(Location::Tag { .. }) => true,
                    Some(Location::Trash | Location::TrashFolder { .. }) => matches!(
                        outcome.kind,
                        JobKind::Trash
                            | JobKind::RestoreTrash
                            | JobKind::DeleteFromTrash
                            | JobKind::EmptyTrash
                            | JobKind::TransferFromTrash {
                                mode: TransferMode::Move
                            }
                    ),
                    None => false,
                };
                if affected {
                    this.refresh_directory(cx);
                }
            });
        }
    }

    fn open_directory_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.location().map(Path::to_owned) else {
            return;
        };
        let directory = DirectoryProperties::load(path.clone(), cx);
        self.show_file_properties(
            PropertiesTarget::Entry {
                path,
                path_label: "路径",
                kind: EntryKind::Directory,
                size: None,
                directory: Some(directory),
                access: None,
                deletion_date: None,
            },
            window,
            cx,
        );
    }

    pub(super) fn open_status_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.pane_changes_allowed() {
            return;
        }
        let count = self.pane().browser.selection_len();
        if count > 1 {
            self.show_file_properties(PropertiesTarget::Selection { count }, window, cx);
            return;
        }
        let Some(entry) = self.pane().browser.single_selected_entry() else {
            self.open_directory_properties(window, cx);
            return;
        };
        let displayed_path = entry.display_path().unwrap_or(&entry.path).to_owned();
        let video_path = entry.path.clone();
        let kind = entry.kind;
        let path_label = match &entry.origin {
            EntryOrigin::Trash {
                original_path: Some(_),
                ..
            } => "原位置",
            _ => "路径",
        };
        let size = entry.size.filter(|_| entry.kind == EntryKind::File);
        let access = entry
            .access
            .clone()
            .filter(|_| kind != EntryKind::Directory);
        let deletion_date = match &entry.origin {
            EntryOrigin::Trash { deletion_date, .. } => deletion_date.clone(),
            EntryOrigin::Local => None,
        };
        let directory = (kind == EntryKind::Directory)
            .then(|| DirectoryProperties::load(video_path.clone(), cx));
        let target = PropertiesTarget::Entry {
            path: displayed_path.clone(),
            path_label,
            kind,
            size,
            directory,
            access,
            deletion_date,
        };
        self.show_file_properties(target, window, cx);
        let video = VideoProperties::for_entry(video_path, &displayed_path, kind, cx);
        if let Some(properties) = &mut self.file_properties {
            properties.video = video;
        }
    }

    pub(super) fn open_volume_properties(
        &mut self,
        volume: sys::mount::Volume,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pane_changes_allowed() {
            self.show_file_properties(PropertiesTarget::Volume(volume), window, cx);
        }
    }

    fn show_file_properties(
        &mut self,
        target: PropertiesTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let focus = cx.focus_handle();
        window.focus(&focus, cx);
        self.file_properties = Some(FileProperties {
            target,
            focus,
            video: None,
        });
        cx.notify();
    }

    fn close_file_properties(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.file_properties = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(super) fn file_properties_dialog(&self, cx: &mut Context<Self>) -> Option<Dialog> {
        let properties = self.file_properties.as_ref()?;
        let owner = cx.weak_entity();
        let details = v_flex().min_w_0().gap_1().text_sm();
        let details = match &properties.target {
            PropertiesTarget::Entry {
                path,
                path_label,
                kind,
                size,
                directory,
                access,
                deletion_date,
            } => {
                let name = path.file_name().unwrap_or(path.as_os_str());
                let (_, kind, _) = entry_appearance(*kind, path);
                details
                    .child(format!("名称　{}", name.to_string_lossy()))
                    .child(format!("类型　{kind}"))
                    .child(format!("{path_label}　{}", path.display()))
                    .when_some(deletion_date.as_ref(), |details, date| {
                        details.child(format!("删除时间　{}", date.replace('T', " ")))
                    })
                    .when_some(*size, |details, size| {
                        details.child(format!("大小　{}", format_size(size)))
                    })
                    .when_some(access.as_ref(), |details, access| {
                        details.child(access_details(access))
                    })
                    .children(directory.clone())
            }
            PropertiesTarget::Volume(volume) => super::volumes::volume_details(details, volume),
            PropertiesTarget::Selection { count } => {
                details.child(format!("已选中　{count} 个项目"))
            }
        };
        Some(
            Dialog::new(cx)
                .focus_handle(properties.focus.clone())
                .on_open_change(move |open, _, window, cx| {
                    if !open {
                        let _ = owner.update(cx, |this, cx| {
                            this.close_file_properties(window, cx);
                        });
                    }
                })
                .backdrop(div().size_full().bg(black().opacity(0.35)).occlude())
                .popup(
                    popup_surface("directory-properties", cx)
                        .occlude()
                        .w(px(440.))
                        .max_w(relative(0.9))
                        .p_5()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .child(div().font_weight(FontWeight::SEMIBOLD).child("属性"))
                        .child(details)
                        .children(properties.video.clone())
                        .child(
                            h_flex().justify_end().child(
                                Button::new("close-directory-properties")
                                    .ghost()
                                    .label("关闭")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_file_properties(window, cx);
                                    })),
                            ),
                        ),
                ),
        )
    }

    pub(super) fn file_rename_anchor(
        &self,
        pane_id: uuid::Uuid,
        path: &Path,
    ) -> Option<impl Fn(Bounds<Pixels>, &mut Window, &mut gpui_kit::App) + use<>> {
        let NameTarget::Rename(rename) = &self.file_name_editor.as_ref()?.target else {
            return None;
        };
        if rename.pane_id != pane_id || rename.source != path {
            return None;
        }
        let bounds = rename.bounds.clone();
        Some(move |target, _: &mut Window, _: &mut gpui_kit::App| bounds.set(Some(target)))
    }

    pub(super) fn close_missing_file_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = &self.file_name_editor
            && let NameTarget::Rename(rename) = &editor.target
            && !self.has_regular_file_job()
        {
            let pane = &self.panes[self.active_pane];
            let entry = pane
                .browser
                .visible_entry_index(&rename.source)
                .and_then(|index| pane.browser.entry(index));
            if pane.id != rename.pane_id
                || entry.is_none_or(|entry| entry.kind == EntryKind::Missing)
            {
                self.close_file_name(window, cx);
            }
        }
    }

    pub(super) fn file_name_dialog(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let editor = self.file_name_editor.as_ref()?;
        let label = match &editor.target {
            NameTarget::Create {
                kind: CreateKind::Directory,
                ..
            } => "新建文件夹",
            NameTarget::Create {
                kind: CreateKind::Document,
                ..
            } => "新建文档",
            NameTarget::Rename(_) => "重命名",
            NameTarget::Compress { .. } => "压缩",
            NameTarget::Extract { .. } => "解压",
        };
        let renaming = matches!(&editor.target, NameTarget::Rename(_));
        let running = self.editor_job_running();
        let theme = cx.theme();
        let danger = theme.danger;
        let input = Input::new(&editor.input)
            .disabled(running)
            .when(renaming, |input| {
                input.bordered(false).rounded_md().bg(theme
                    .popover_foreground
                    .opacity(if running { 0.04 } else { 0.08 }))
            });
        let panel = popup_surface("file-name-dialog", cx)
            .key_context("FileNameEditor")
            .on_action(cx.listener(|this, _: &CancelFileName, window, cx| {
                if !this.editor_job_running() {
                    this.close_file_name(window, cx);
                }
            }))
            .child(
                v_flex()
                    .gap_3()
                    .when(!renaming, |panel| {
                        panel.child(div().font_weight(FontWeight::SEMIBOLD).child(label))
                    })
                    .child(match &editor.target {
                        NameTarget::Compress {
                            format, password, ..
                        } => {
                            let format = *format;
                            v_flex()
                                .gap_3()
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(div().flex_1().min_w_0().child(input))
                                        .child(
                                            div()
                                                .text_sm()
                                                .child(format!(".{}", format.extension())),
                                        ),
                                )
                                .child(
                                    h_flex().flex_wrap().gap_2().children(
                                        [
                                            ("archive-zip", "ZIP", CompressionFormat::Zip),
                                            (
                                                "archive-encrypted-zip",
                                                "加密 ZIP",
                                                CompressionFormat::EncryptedZip,
                                            ),
                                            ("archive-7z", "7z", CompressionFormat::SevenZip),
                                            (
                                                "archive-encrypted-7z",
                                                "加密 7z",
                                                CompressionFormat::EncryptedSevenZip,
                                            ),
                                            ("archive-tar", "TAR", CompressionFormat::Tar),
                                            ("archive-tar-gz", "TAR.GZ", CompressionFormat::TarGz),
                                            (
                                                "archive-tar-bz2",
                                                "TAR.BZ2",
                                                CompressionFormat::TarBz2,
                                            ),
                                            ("archive-tar-xz", "TAR.XZ", CompressionFormat::TarXz),
                                            (
                                                "archive-tar-zst",
                                                "TAR.ZST",
                                                CompressionFormat::TarZst,
                                            ),
                                        ]
                                        .into_iter()
                                        .map(
                                            |(id, label, choice)| {
                                                Button::new(id)
                                                    .label(label)
                                                    .when(format == choice, ButtonVariants::primary)
                                                    .disabled(running)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.select_compression_format(
                                                                choice, window, cx,
                                                            );
                                                        },
                                                    ))
                                            },
                                        ),
                                    ),
                                )
                                .when(format.requires_password(), |panel| {
                                    panel.child(Input::new(password).disabled(running))
                                })
                                .into_any_element()
                        }
                        NameTarget::Extract {
                            source,
                            password,
                            always_create_folder,
                            ..
                        } => v_flex()
                            .gap_3()
                            .child(
                                div().truncate().child(
                                    source
                                        .file_name()
                                        .unwrap_or_default()
                                        .to_string_lossy()
                                        .into_owned(),
                                ),
                            )
                            .child(
                                v_flex()
                                    .gap_1()
                                    .child(div().text_sm().child("解压到"))
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(div().flex_1().min_w_0().child(input))
                                            .child(
                                                Button::new("browse-extract-directory")
                                                    .label("浏览…")
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.choose_extract_destination(
                                                                window, cx,
                                                            )
                                                        },
                                                    )),
                                            ),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .justify_between()
                                    .gap_2()
                                    .child(div().text_sm().child("始终创建同名文件夹"))
                                    .child(
                                        Switch::new("extract-create-folder")
                                            .accessibility_label("始终创建同名文件夹")
                                            .checked(*always_create_folder)
                                            .on_change(cx.listener(
                                                |this, enabled: &bool, _, cx| {
                                                    if let Some(editor) = &mut this.file_name_editor
                                                        && let NameTarget::Extract {
                                                            always_create_folder,
                                                            ..
                                                        } = &mut editor.target
                                                    {
                                                        *always_create_folder = *enabled;
                                                        cx.notify();
                                                    }
                                                },
                                            )),
                                    ),
                            )
                            .child(Input::new(password))
                            .into_any_element(),
                        _ => input.into_any_element(),
                    })
                    .when_some(editor.error.clone(), |panel, error| {
                        panel.child(div().text_sm().text_color(danger).child(error))
                    })
                    .child(
                        h_flex()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("cancel-file-name")
                                    .label("取消")
                                    .disabled(running)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_file_name(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("save-file-name")
                                    .label(label)
                                    .primary()
                                    .disabled(running)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_file_name(window, cx)
                                    })),
                            ),
                    ),
            );
        let overlay = div().absolute().inset_0().occlude();
        if let NameTarget::Rename(rename) = &editor.target {
            let anchor = rename.bounds.clone();
            let panel = panel.w(px(296.)).px_3().pt_3().pb_2().occlude();
            Some(
                overlay
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, window, cx| {
                            if !this.has_regular_file_job() {
                                this.close_file_name(window, cx);
                            }
                        }),
                    )
                    .child(
                        canvas(
                            move |_, window, cx| {
                                let Some(bounds) = anchor.get() else {
                                    return;
                                };
                                // 文件区先完成预绘制，再用这一帧的文件名位置摆放面板。
                                deferred(
                                    anchored()
                                        .attach(bounds, Anchor::BottomLeft)
                                        .offset(point(px(0.), px(6.)))
                                        .snap_to_window_with_margin(px(8.))
                                        .child(panel),
                                )
                                .with_priority(POPUP_PRIORITY)
                                .into_any_element()
                                .prepaint_as_root(
                                    Point::default(),
                                    window.viewport_size().into(),
                                    window,
                                    cx,
                                );
                            },
                            |_, _, _, _| {},
                        )
                        .size_full(),
                    ),
            )
        } else {
            Some(
                overlay
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(rgba(0x00000040))
                    .child(
                        panel
                            .w(px(
                                if matches!(
                                    &editor.target,
                                    NameTarget::Compress { .. } | NameTarget::Extract { .. }
                                ) {
                                    420.
                                } else {
                                    360.
                                },
                            ))
                            .max_w(relative(0.9))
                            .p_5(),
                    ),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FileClipboard, JobKind, JobResult, Path, PathBuf};
    use daemon::files::TransferMode;
    use daemon::job::{ItemResult, TrashTransferSource};

    #[test]
    fn cancels_cut_or_copy_only_when_not_pasting() {
        for mode in [TransferMode::Copy, TransferMode::Move] {
            let paths: std::sync::Arc<[PathBuf]> = [PathBuf::from("/source")].into();
            let mut state = FileClipboard {
                paths: paths.clone(),
                transfer_mode: mode,
                pasting: true,
                ..Default::default()
            };
            state.cancel();
            assert_eq!(state.paths, paths);
            assert_eq!(state.cancellable_mode(), None);

            state.pasting = false;
            assert_eq!(state.cancellable_mode(), Some(mode));
            state.cancel();
            assert!(state.paths.is_empty());
            assert_eq!(state.mode_for_path(Path::new("/source")), None);
            assert_eq!(state.revision, 1);
        }
    }

    #[test]
    fn clipboard_follows_successful_renames_and_removes_trashed_paths() {
        for mode in [TransferMode::Copy, TransferMode::Move] {
            let mut state = FileClipboard {
                paths: ["/source", "/source/file", "/source-other"]
                    .map(PathBuf::from)
                    .into(),
                transfer_mode: mode,
                ..Default::default()
            };
            assert_eq!(state.mode_for_path(Path::new("/source")), Some(mode));
            state.finish_job(
                &JobResult {
                    kind: JobKind::Rename,
                    items: vec![ItemResult {
                        source: Some("/source".into()),
                        target: Some("/renamed".into()),
                        result: Ok(()),
                    }],
                },
                0,
                false,
            );
            assert_eq!(
                state.paths.as_ref(),
                ["/renamed", "/renamed/file", "/source-other"].map(PathBuf::from)
            );
            assert_eq!(state.mode_for_path(Path::new("/source")), None);
            assert_eq!(state.mode_for_path(Path::new("/renamed")), Some(mode));
            state.finish_job(
                &JobResult {
                    kind: JobKind::Trash,
                    items: vec![ItemResult {
                        source: Some("/renamed".into()),
                        target: None,
                        result: Ok(()),
                    }],
                },
                0,
                false,
            );
            assert_eq!(state.paths.as_ref(), [PathBuf::from("/source-other")]);
            assert_eq!(state.mode_for_path(Path::new("/renamed")), None);
        }
    }

    #[test]
    fn cut_paste_removes_only_successful_sources_from_the_same_clipboard() {
        let mut state = FileClipboard {
            paths: ["/moved", "/failed", "/other"].map(PathBuf::from).into(),
            transfer_mode: TransferMode::Move,
            revision: 2,
            pasting: true,
            ..Default::default()
        };
        let result = JobResult {
            kind: JobKind::Transfer {
                mode: TransferMode::Move,
            },
            items: vec![
                ItemResult {
                    source: Some("/moved".into()),
                    target: Some("/target/moved".into()),
                    result: Ok(()),
                },
                ItemResult {
                    source: Some("/failed".into()),
                    target: Some("/target/failed".into()),
                    result: Err(std::io::ErrorKind::AlreadyExists.into()),
                },
            ],
        };
        state.finish_job(&result, 1, true);
        assert_eq!(state.paths.len(), 3);
        state.finish_job(&result, 2, true);
        assert_eq!(
            state.paths.as_ref(),
            ["/failed", "/other"].map(PathBuf::from)
        );
        assert!(!state.pasting);
    }

    #[test]
    fn trash_move_consumes_published_items_and_keeps_failed_cut_entries() {
        let paths = [
            PathBuf::from("/trash/moved"),
            PathBuf::from("/trash/blocked"),
        ];
        let mut state = FileClipboard {
            paths: paths.clone().into(),
            trash_sources: Some(
                paths
                    .map(|path| TrashTransferSource {
                        name: path.file_name().unwrap().to_owned(),
                        path,
                        identity: None,
                    })
                    .into(),
            ),
            transfer_mode: TransferMode::Move,
            pasting: true,
            ..Default::default()
        };
        state.finish_job(
            &JobResult {
                kind: JobKind::TransferFromTrash {
                    mode: TransferMode::Move,
                },
                items: vec![
                    ItemResult {
                        source: Some("/trash/moved".into()),
                        target: Some("/target/moved".into()),
                        result: Err(std::io::Error::other("回收站记录未清理")),
                    },
                    ItemResult {
                        source: Some("/trash/blocked".into()),
                        target: None,
                        result: Err(std::io::ErrorKind::AlreadyExists.into()),
                    },
                ],
            },
            0,
            false,
        );
        assert!(state.pasting);
        assert_eq!(state.paths.as_ref(), [PathBuf::from("/trash/blocked")]);
        assert_eq!(
            state.trash_sources.as_ref().unwrap()[0].path,
            Path::new("/trash/blocked")
        );
        state.pasting = false;
        state.cancel();
        assert!(state.paths.is_empty() && state.trash_sources.is_none());
    }
}
