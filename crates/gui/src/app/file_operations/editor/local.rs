use super::{App, NameTarget, RenameTarget};
use crate::app::browser::DirectoryState;
use crate::app::file_operations::FileAction;
use daemon::files::CreateKind;
use gpui_kit::prelude::*;
use gpui_kit::{Bounds, Pixels, Window};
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
        if matches!(self.pane().browser.state, DirectoryState::Ready(_))
            && let Some(path) = self.location()
        {
            let (kind, default_name) = if action == FileAction::NewFolder {
                (CreateKind::Directory, tr!("file.new_folder"))
            } else {
                (CreateKind::Document, tr!("file.new_document_txt"))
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
