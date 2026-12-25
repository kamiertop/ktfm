use super::{App, NameTarget, RenameTarget};
use crate::app::browser::DirectoryState;
use crate::app::file_operations::FileAction;
use daemon::files::CreateKind;
use gpui_kit::prelude::*;
use gpui_kit::{Bounds, Pixels, Window};
use std::collections::HashSet;
use std::ffi::OsStr;
use std::path::Path;
use std::rc::Rc;
use vfs::EntryKind;

impl App {
    pub(in crate::app::file_operations) fn edit_new_file(
        &mut self,
        action: FileAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let DirectoryState::Ready(snapshot) = &self.pane().browser.state
            && let Some(path) = self.location()
        {
            let (kind, base_name) = if action == FileAction::NewFolder {
                (CreateKind::Directory, tr!("file.new_folder"))
            } else {
                (CreateKind::Document, tr!("file.new_document_txt"))
            };
            let existing: HashSet<&OsStr> = snapshot
                .directory
                .entries
                .iter()
                .map(|entry| entry.name.as_os_str())
                .collect();
            let default_name = unique_default_name(base_name, |name| {
                existing.contains(OsStr::new(name)) || path.join(name).exists()
            });
            self.edit_file_name(
                NameTarget::Create {
                    parent: path.to_owned(),
                    kind,
                },
                &default_name,
                window,
                cx,
            );
        }
    }

    pub(in crate::app::file_operations) fn edit_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pane().browser.selection_len() > 1 {
            self.edit_batch(window, cx);
            return;
        }
        if let Some(entry) = self
            .pane()
            .browser
            .single_selected_entry()
            .filter(|entry| entry.kind != EntryKind::Missing)
        {
            let path = entry.path.clone();
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let pane = self.pane_mut();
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

    pub(in crate::app) fn file_rename_anchor(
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

    pub(in crate::app) fn close_missing_file_rename(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = &self.file_name_editor
            && let NameTarget::Rename(rename) = &editor.target
            && !self.has_regular_file_job()
        {
            let pane = self.tab().focused_pane();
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
}

/// 当默认名称已存在时，按 `_1`、`_2` 依次递增编号，保留文件扩展名。
fn unique_default_name(base: &str, mut exists: impl FnMut(&str) -> bool) -> String {
    if !exists(base) {
        return base.to_owned();
    }
    let path = Path::new(base);
    let stem = path.file_stem().and_then(OsStr::to_str).unwrap_or(base);
    let ext = path.extension().and_then(OsStr::to_str);
    let mut index = 1usize;
    loop {
        let candidate = match ext {
            Some(ext) => format!("{stem}_{index}.{ext}"),
            None => format!("{stem}_{index}"),
        };
        if !exists(&candidate) {
            return candidate;
        }
        index += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::unique_default_name;
    use std::collections::HashSet;

    #[test]
    fn appends_incrementing_suffix_when_default_name_exists() {
        let names = HashSet::from([
            "New folder",
            "New folder_1",
            "New document.txt",
            "New document_1.txt",
        ]);
        assert_eq!(
            unique_default_name("Empty folder", |name| names.contains(name)),
            "Empty folder"
        );
        assert_eq!(
            unique_default_name("New folder", |name| names.contains(name)),
            "New folder_2"
        );
        assert_eq!(
            unique_default_name("New document.txt", |name| names.contains(name)),
            "New document_2.txt"
        );
    }
}
