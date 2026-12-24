//! 文件、选区和卷的属性对话框。

use std::path::{Path, PathBuf};

use gpui_kit::base::Dialog;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{Entity, FocusHandle, FontWeight, Window, black, div, px, relative};
use vfs::{EntryAccess, EntryKind, EntryOrigin};

use super::App;
use crate::app::directory_properties::{DirectoryProperties, access_details};
use crate::app::file_area::format_size;
use crate::app::video_properties::VideoProperties;
use crate::app::volumes::volume_details;
use crate::components::popup_surface;
use crate::model::entry_appearance;

pub(in crate::app) struct FileProperties {
    target: PropertiesTarget,
    focus: FocusHandle,
    video: Option<Entity<VideoProperties>>,
}

enum PropertiesTarget {
    Entry {
        path: PathBuf,
        path_label_key: &'static str,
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

impl App {
    pub(super) fn open_directory_properties(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(path) = self.location().map(Path::to_owned) else {
            return;
        };
        let directory = DirectoryProperties::load(path.clone(), cx);
        self.show_file_properties(
            PropertiesTarget::Entry {
                path,
                path_label_key: "properties.path",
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

    pub(in crate::app) fn open_status_properties(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
        let entry = entry.clone();
        self.open_entry_properties(&entry, window, cx);
    }

    pub(in crate::app) fn open_entry_properties(
        &mut self,
        entry: &vfs::Entry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let displayed_path = entry.display_path().unwrap_or(&entry.path).to_owned();
        let video_path = entry.path.clone();
        let kind = entry.kind;
        let path_label_key = match &entry.origin {
            EntryOrigin::Trash {
                original_path: Some(_),
                ..
            } => "properties.original_location",
            _ => "properties.path",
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
            path_label_key,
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

    pub(in crate::app) fn open_volume_properties(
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

    pub(in crate::app) fn file_properties_dialog(&self, cx: &mut Context<Self>) -> Option<Dialog> {
        let properties = self.file_properties.as_ref()?;
        let owner = cx.weak_entity();
        let details = v_flex().min_w_0().gap_1().text_sm();
        let details = match &properties.target {
            PropertiesTarget::Entry {
                path,
                path_label_key,
                kind,
                size,
                directory,
                access,
                deletion_date,
            } => {
                let name = path.file_name().unwrap_or(path.as_os_str());
                let (_, kind, _) = entry_appearance(*kind, path);
                details
                    .child(tr!("properties.name_value", value = name.to_string_lossy()))
                    .child(tr!("properties.type_value", kind = kind))
                    .child(tr!(
                        "properties.labeled_path",
                        label = crate::i18n::text(path_label_key),
                        path = path.display()
                    ))
                    .when_some(deletion_date.as_ref(), |details, date| {
                        details.child(tr!("properties.deleted", value = date.replace('T', " ")))
                    })
                    .when_some(*size, |details, size| {
                        details.child(tr!("properties.size", value = format_size(size)))
                    })
                    .when_some(access.as_ref(), |details, access| {
                        details.child(access_details(access))
                    })
                    .children(directory.clone())
            }
            PropertiesTarget::Volume(volume) => volume_details(details, volume),
            PropertiesTarget::Selection { count } => {
                details.child(tr!("properties.selected", count = count))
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
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(tr!("file.properties")),
                        )
                        .child(details)
                        .children(properties.video.clone())
                        .child(
                            h_flex().justify_end().child(
                                Button::new("close-directory-properties")
                                    .ghost()
                                    .label(tr!("common.close"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_file_properties(window, cx);
                                    })),
                            ),
                        ),
                ),
        )
    }
}
