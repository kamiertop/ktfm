use gpui_kit::{AppContext as _, Context, Focusable, Window};
use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
use vfs::EntryKind;

use super::App;

#[derive(Default)]
pub(super) struct QuickPreview {
    pending: bool,
    parent_handle: Option<ashpd::WindowIdentifier>,
}

impl App {
    pub(super) fn quick_preview_shortcut(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let pane = self.pane();
        let list_focused = pane
            .file_table
            .as_ref()
            .is_some_and(|table| table.read(cx).focus_handle(cx).contains_focused(window, cx));
        if !(self.focus.is_focused(window) || list_focused) || !self.pane_changes_allowed() {
            cx.propagate();
            return;
        }
        if self.preview.pending {
            return;
        }
        if self
            .pane()
            .browser
            .single_selected_entry()
            .is_some_and(|entry| entry.kind == EntryKind::Directory)
        {
            self.open_status_properties(window, cx);
            return;
        }
        let Some(path) = self
            .pane()
            .browser
            .selected_entries()
            .find(|entry| {
                matches!(
                    entry.kind,
                    EntryKind::File | EntryKind::Directory | EntryKind::Symlink
                )
            })
            .map(|entry| entry.path.clone())
        else {
            return;
        };
        let pane = self.pane().id;
        let revision = self.pane().navigation_revision;
        let retained_parent = self.preview.parent_handle.as_ref().map(ToString::to_string);
        let parent = if retained_parent.is_none() {
            preview_parent(window)
        } else {
            None
        };
        self.preview.pending = true;
        self.panes[self.pane_target].browser.action_error = None;
        cx.notify();

        cx.spawn(async move |owner, cx| {
            let (identifier, parent) = if let Some(parent) = retained_parent {
                (None, parent)
            } else {
                let identifier = match parent {
                    Some((window, display)) => {
                        ashpd::WindowIdentifier::from_raw_handle(&window, Some(&display)).await
                    }
                    None => None,
                };
                let parent = identifier
                    .as_ref()
                    .map_or_else(|| "x11:0".to_owned(), ToString::to_string);
                (identifier, parent)
            };
            let result = cx
                .background_spawn(async move { sys::preview::show(&path, &parent) })
                .await;
            let _ = owner.update(cx, |this, cx| {
                this.preview.pending = false;
                if let Some(identifier) = identifier {
                    this.preview.parent_handle = Some(identifier);
                }
                if let Err(error) = result {
                    this.with_pane(pane, |this| {
                        if this.pane().navigation_revision == revision {
                            this.panes[this.pane_target].browser.action_error =
                                Some(format!("无法快速预览：{error}"));
                            cx.notify();
                        }
                    });
                }
            });
        })
        .detach();
    }
}

fn preview_parent(window: &Window) -> Option<(RawWindowHandle, RawDisplayHandle)> {
    Some((
        HasWindowHandle::window_handle(window).ok()?.as_raw(),
        HasDisplayHandle::display_handle(window).ok()?.as_raw(),
    ))
}
