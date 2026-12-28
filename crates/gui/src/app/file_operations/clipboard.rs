//! 应用内剪贴板与系统剪贴板，按任务启动时的版本结算剪切与粘贴。

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use daemon::files::TransferMode;
use daemon::job::{FileJob, JobKind, JobResult, TrashItem};
use gpui_kit::assets::IconName;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme, Icon, h_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Div, Global, Role, Stateful, Window, px};
use vfs::EntryKind;

use super::{App, FileAction, FileJobs};
use crate::app::browser::DirectoryState;
use crate::app::preferences::ActivePreferences;

#[derive(Default)]
pub(in crate::app) struct FileClipboard {
    paths: Arc<[PathBuf]>,
    trash_sources: Option<Arc<[TrashItem]>>,
    transfer_mode: TransferMode,
    pub(super) published: bool,
    pub(super) revision: u64,
    pub(super) pasting: bool,
}

impl Global for FileClipboard {}

fn path_text(action: FileAction, path: &Path, base: Option<&Path>) -> Result<String, &'static str> {
    if action == FileAction::CopyUri {
        return url::Url::from_file_path(path)
            .map(String::from)
            .map_err(|()| tr!("file.could_not_convert_to_file_uri"));
    }
    let path = if action == FileAction::CopyRelative {
        base.and_then(|base| path.strip_prefix(base).ok())
            .ok_or(tr!("file.selection_is_outside_the_current_folder"))?
    } else {
        path
    };
    path.to_str()
        .map(str::to_owned)
        .ok_or(tr!("file.path_is_not_utf_8_use"))
}

impl App {
    pub(super) fn copy_selected_paths(&mut self, action: FileAction, cx: &mut Context<Self>) {
        let browser = &self.pane().browser;
        let lines = browser
            .selected_entries_in_display_order()
            .map(|e| path_text(action, &e.path, self.location()))
            .collect::<Result<Vec<_>, _>>();
        match lines {
            Ok(lines) if !lines.is_empty() => {
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(lines.join("\n")));
                cx.global_mut::<FileClipboard>().clear_transfer();
                self.show_file_operation_notice(
                    tr!("file.paths_copied", value = lines.len()),
                    false,
                    cx,
                );
            }
            Ok(_) => {}
            Err(error) => self.show_file_operation_notice(error.into(), true, cx),
        }
    }
}

impl FileClipboard {
    pub(in crate::app) fn cancellable_mode(&self) -> Option<TransferMode> {
        (!self.pasting && !self.paths.is_empty()).then_some(self.transfer_mode)
    }

    pub(in crate::app) fn cancel(&mut self) {
        if !self.pasting {
            self.clear_transfer();
        }
    }

    fn clear_transfer(&mut self) {
        self.published = false;
        // 已启动的粘贴任务持有独立的源路径，等待它自己结束。
        if !self.paths.is_empty() {
            self.paths = Arc::default();
            self.trash_sources = None;
            self.transfer_mode = TransferMode::Copy;
            self.revision += 1;
        }
    }

    /// 系统剪贴板上的文件与应用内记录不一致时（例如在其他应用中复制了文件），
    /// 以系统剪贴板为准。返回是否替换了应用内剪贴板。
    pub(in crate::app) fn adopt_system_files(&mut self, paths: Vec<PathBuf>, cut: bool) -> bool {
        let mode = if cut {
            TransferMode::Move
        } else {
            TransferMode::Copy
        };
        // 应用内记录会跟随重命名和剪切粘贴更新，系统剪贴板仍是旧路径；
        // 只要系统列表仍被应用内记录覆盖，就保留应用内的回收站来源等信息。
        let known: HashSet<&Path> = self.paths.iter().map(PathBuf::as_path).collect();
        if paths.is_empty()
            || (mode == self.transfer_mode
                && paths.iter().all(|path| known.contains(path.as_path())))
        {
            return false;
        }
        self.published = false;
        self.paths = paths.into();
        self.trash_sources = None;
        self.transfer_mode = mode;
        self.revision += 1;
        true
    }

    pub(in crate::app) fn mode_for_path(&self, path: &Path) -> Option<TransferMode> {
        self.paths
            .iter()
            .any(|source| source == path)
            .then_some(self.transfer_mode)
    }

    pub(super) fn finish_job(&mut self, outcome: &JobResult, revision: u64, pasted: bool) {
        if pasted {
            self.pasting = false;
        }
        if self.revision != revision || self.paths.is_empty() {
            return;
        }
        let sources = outcome
            .items
            .iter()
            .filter(|item| item.result.is_ok())
            .filter_map(|item| item.source.as_deref());
        match outcome.kind {
            JobKind::Rename | JobKind::Undo if self.trash_sources.is_none() => {
                // 先按原路径索引整个批次，避免逐项撤销时反复复制剪贴板。
                let changes: HashMap<_, _> = outcome
                    .changed_items()
                    .filter_map(|item| Some((item.source.as_deref()?, item.target.as_deref())))
                    .collect();
                self.paths = self
                    .paths
                    .iter()
                    .filter_map(|path| {
                        let Some((parent, target)) = path
                            .ancestors()
                            .find_map(|parent| Some((parent, *changes.get(parent)?)))
                        else {
                            return Some(path.clone());
                        };
                        let target = target?;
                        if path == parent {
                            Some(target.to_owned())
                        } else {
                            Some(target.join(path.strip_prefix(parent).ok()?))
                        }
                    })
                    .collect();
            }
            JobKind::Trash
            | JobKind::DeletePermanently
            | JobKind::RestoreTrash
            | JobKind::DeleteFromTrash
            | JobKind::EmptyTrash
            | JobKind::Undo => {
                self.remove_sources(sources);
            }
            JobKind::Transfer {
                mode: TransferMode::Move,
            } => {
                let moved: HashSet<_> = sources.collect();
                self.paths = self
                    .paths
                    .iter()
                    .filter(|path| !moved.contains(path.as_path()))
                    .cloned()
                    .collect();
            }
            JobKind::TransferFromTrash {
                mode: TransferMode::Move,
            } => {
                // 移出成功后即使清理记录失败也不能重复粘贴。
                self.remove_sources(
                    outcome
                        .items
                        .iter()
                        .filter(|item| item.target.is_some())
                        .filter_map(|item| item.source.as_deref()),
                );
            }
            JobKind::Rename
            | JobKind::LocalEdit
            | JobKind::Create
            | JobKind::ExtractArchive
            | JobKind::Compress
            | JobKind::Transfer {
                mode: TransferMode::Copy,
            }
            | JobKind::TransferFromTrash {
                mode: TransferMode::Copy,
            } => return,
        }
        if self.paths.is_empty() {
            self.published = false;
        }
        if let Some(sources) = &mut self.trash_sources {
            let retained: HashSet<_> = self.paths.iter().map(PathBuf::as_path).collect();
            *sources = sources
                .iter()
                .filter(|source| retained.contains(source.path.as_path()))
                .cloned()
                .collect();
        }
    }

    fn remove_sources<'a>(&mut self, sources: impl Iterator<Item = &'a Path>) {
        let removed: HashSet<_> = sources.collect();
        self.paths = self
            .paths
            .iter()
            .filter(|path| !path.ancestors().any(|parent| removed.contains(parent)))
            .cloned()
            .collect();
    }
}

pub(in crate::app) fn clipboard_marker(mode: TransferMode, cx: &gpui_kit::App) -> Stateful<Div> {
    let (icon, label) = match mode {
        TransferMode::Move => (IconName::Scissors, tr!("file.cut_ready_to_paste")),
        TransferMode::Copy => (IconName::Copy, tr!("file.copied_to_clipboard")),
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

impl App {
    pub(in crate::app) fn can_paste(&self, cx: &gpui_kit::App) -> bool {
        self.can_paste_into(None, cx)
    }

    pub(in crate::app) fn can_paste_into(&self, entry: Option<usize>, cx: &gpui_kit::App) -> bool {
        self.paste_directory(entry).is_some() && self.paste_available(cx)
    }

    fn paste_available(&self, cx: &gpui_kit::App) -> bool {
        !cx.global::<FileClipboard>().paths.is_empty() && self.paste_ready(cx)
    }

    /// 除剪贴板内容外的粘贴前提条件。
    fn paste_ready(&self, cx: &gpui_kit::App) -> bool {
        !cx.global::<FileClipboard>().pasting
            && !cx.global::<FileJobs>().undo_running
            && !self.has_regular_file_job()
            && matches!(self.pane().browser.state, DirectoryState::Ready(_))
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

    pub(super) fn copy_to_clipboard(
        &mut self,
        action: FileAction,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let trash_sources = self
            .in_trash()
            .then(|| self.selected_trash_sources().into());
        // 剪切和回收站条目同样发布到系统剪贴板，粘贴时才能判断哪一方更新；
        // 回收站条目在应用内粘贴时仍由专用任务保留原始文件名。
        #[cfg(target_os = "linux")]
        let action_error = sys::clipboard::copy_files(&paths, action == FileAction::Cut)
            .err()
            .map(|error| tr!("file.could_not_copy_to_system_clipboard", error = error));
        #[cfg(not(target_os = "linux"))]
        let action_error = None;
        let clipboard = cx.global_mut::<FileClipboard>();
        clipboard.published = cfg!(target_os = "linux") && action_error.is_none();
        clipboard.revision += 1;
        clipboard.paths = paths.into();
        clipboard.trash_sources = trash_sources;
        clipboard.transfer_mode = if action == FileAction::Cut {
            TransferMode::Move
        } else {
            TransferMode::Copy
        };
        self.pane_mut().browser.action_error = action_error;
        cx.notify();
    }

    /// 后台读取系统剪贴板中的文件，并在需要时替换应用内剪贴板。
    #[cfg(target_os = "linux")]
    pub(in crate::app) fn sync_system_clipboard(&self, cx: &mut Context<Self>) {
        let read = cx.background_spawn(async { sys::clipboard::read_files() });
        cx.spawn(async move |_, cx| {
            if let Ok(Some(files)) = read.await {
                cx.update(|cx| {
                    cx.global_mut::<FileClipboard>()
                        .adopt_system_files(files.paths, files.cut);
                });
            }
        })
        .detach();
    }

    pub(super) fn paste_files(
        &mut self,
        menu_entry: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entry = menu_entry.filter(|&index| {
            self.entry_target(index)
                .is_some_and(|(_, kind)| kind == EntryKind::Directory)
        });
        let Some(directory) = self.paste_directory(entry) else {
            return;
        };
        #[cfg(target_os = "linux")]
        {
            if !self.paste_ready(cx) {
                return;
            }
            // 其他应用复制的文件只存在于系统剪贴板，粘贴前先同步。
            let pane_id = self.pane().id;
            let revision = self.pane().navigation_revision;
            let read = cx.background_spawn(async { sys::clipboard::read_files() });
            cx.spawn_in(window, async move |this, cx| {
                let files = read.await;
                let _ = this.update_in(cx, |this, window, cx| {
                    if let Ok(Some(files)) = files {
                        cx.global_mut::<FileClipboard>()
                            .adopt_system_files(files.paths, files.cut);
                    }
                    this.with_pane(pane_id, |this| {
                        if this.pane().navigation_revision == revision {
                            this.start_paste(directory, window, cx);
                        }
                    });
                });
            })
            .detach();
        }
        #[cfg(not(target_os = "linux"))]
        self.start_paste(directory, window, cx);
    }

    fn start_paste(&mut self, directory: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.paste_available(cx) {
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
}

#[cfg(test)]
mod tests {
    use super::{FileClipboard, JobKind, JobResult, Path, PathBuf};
    use daemon::files::TransferMode;
    use daemon::job::{ItemResult, TrashItem};

    #[test]
    fn path_copy_invalidates_cut_even_during_transfer() {
        let mut state = FileClipboard {
            paths: [PathBuf::from("/source")].into(),
            transfer_mode: TransferMode::Move,
            published: true,
            pasting: true,
            ..Default::default()
        };
        state.clear_transfer();
        assert!(!state.published);
        assert!(state.paths.is_empty());
        assert_eq!(state.revision, 1);
        assert!(state.pasting);
        assert_eq!(state.transfer_mode, TransferMode::Copy);
    }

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
                    undo: Vec::new(),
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
                    undo: Vec::new(),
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
    fn system_clipboard_replaces_only_newer_external_files() {
        let mut clipboard = FileClipboard {
            paths: vec![PathBuf::from("/a"), PathBuf::from("/b-renamed")].into(),
            published: true,
            trash_sources: Some(Vec::new().into()),
            ..FileClipboard::default()
        };
        // 系统剪贴板仍是本应用写入的（部分已重命名的）列表：保留应用内状态。
        assert!(!clipboard.adopt_system_files(vec![PathBuf::from("/a")], false));
        assert!(clipboard.published);
        assert!(clipboard.trash_sources.is_some());
        assert!(!clipboard.adopt_system_files(Vec::new(), false));

        // 其他应用复制了新文件：以系统剪贴板为准。
        assert!(clipboard.adopt_system_files(vec![PathBuf::from("/wechat/x.png")], false));
        assert_eq!(clipboard.paths.as_ref(), [PathBuf::from("/wechat/x.png")]);
        assert!(!clipboard.published);
        assert!(clipboard.trash_sources.is_none());
        assert_eq!(clipboard.revision, 1);

        // 相同文件改为剪切同样需要同步。
        assert!(clipboard.adopt_system_files(vec![PathBuf::from("/wechat/x.png")], true));
        assert_eq!(clipboard.transfer_mode, TransferMode::Move);
    }

    #[test]
    fn batch_undo_updates_nested_clipboard_paths_and_removes_copies() {
        let mut clipboard = FileClipboard {
            paths: ["/moved/a", "/copy/b", "/kept"].map(PathBuf::from).into(),
            ..Default::default()
        };
        let outcome = JobResult {
            kind: JobKind::Undo,
            undo: Vec::new(),
            items: vec![
                ItemResult {
                    source: Some("/moved".into()),
                    target: Some("/original".into()),
                    result: Ok(()),
                },
                ItemResult {
                    source: Some("/copy".into()),
                    target: None,
                    result: Ok(()),
                },
            ],
        };
        clipboard.finish_job(&outcome, 0, false);
        assert_eq!(
            clipboard.paths.as_ref(),
            ["/original/a", "/kept"].map(PathBuf::from)
        );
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
            undo: Vec::new(),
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
                    .map(|path| TrashItem {
                        original_path: None,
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
                undo: Vec::new(),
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

#[cfg(test)]
mod path_tests {
    use super::{FileAction, Path, path_text};
    #[test]
    fn nested_paths_and_encoded_uris() {
        let path = Path::new("/tmp/sub/a b#c");
        assert_eq!(
            path_text(FileAction::CopyRelative, path, Some(Path::new("/tmp"))).unwrap(),
            "sub/a b#c"
        );
        assert!(path_text(FileAction::CopyRelative, path, Some(Path::new("/tmp/sub2"))).is_err());
        assert_eq!(
            path_text(FileAction::CopyUri, path, None).unwrap(),
            "file:///tmp/sub/a%20b%23c"
        );
    }
}
