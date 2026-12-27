//! 新建、重命名和归档共用的编辑器。

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use archive::CompressionFormat;
use daemon::files::{self, CreateKind};
use daemon::job::FileJob;
use gpui_kit::base::{Disableable as _, POPUP_PRIORITY};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AppContext, Bounds, Entity, EntityId, FocusHandle, FontWeight, MouseButton, Pixels,
    Point, Subscription, Window, anchored, canvas, deferred, div, point, px, relative, rgba,
};

use super::{App, FileJobs};

use crate::app::keymap::{
    ActivatePatternButton, CancelFileName, NextPatternControl, PreviousPatternControl,
};
use crate::components::popup_surface;

mod archive_dialog;
mod batch;
mod local;
mod pattern;

enum NameTarget {
    Pattern {
        submit: FocusHandle,
        cancel: FocusHandle,
    },
    Batch(Box<batch::Batch>),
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

pub(in crate::app) struct FileNameEditor {
    target: NameTarget,
    input: Entity<InputState>,
    error: Option<String>,
    _enter: Vec<Subscription>,
}

impl FileNameEditor {
    pub(super) fn id(&self) -> EntityId {
        self.input.entity_id()
    }
}

impl App {
    pub(super) fn set_editor_error(
        &mut self,
        error: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = &mut self.file_name_editor {
            editor.error = error;
            if editor.error.is_some() {
                editor.input.update(cx, |input, cx| input.focus(window, cx));
            }
        }
    }

    fn editor_job_running(&self) -> bool {
        self.file_name_editor.as_ref().is_some_and(|editor| {
            matches!(
                editor.target,
                NameTarget::Create { .. } | NameTarget::Rename(_) | NameTarget::Batch(_)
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
        if let NameTarget::Batch(batch) = &target {
            for field in &batch.fields {
                enter.push(cx.subscribe_in(field, window, Self::file_name_input_event));
            }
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
        if matches!(event, InputEvent::Change) {
            self.preview_batch(cx);
        }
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

    pub(super) fn close_file_name(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_archive_password(window, cx);
        self.file_name_editor = None;
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(in crate::app) fn close_file_name_on_mount(
        &mut self,
        mountpoint: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.file_name_editor.as_ref().is_some_and(|editor| {
            let path = match &editor.target {
                NameTarget::Create { parent, .. } => parent,
                NameTarget::Pattern { .. } => return false,
                NameTarget::Rename(rename) => &rename.source,
                NameTarget::Batch(batch) => {
                    return batch
                        .sources
                        .iter()
                        .any(|(source, _)| source.starts_with(mountpoint));
                }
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
        let origin = (self.pane().id, self.pane().navigation_revision);
        let Some(editor) = &mut self.file_name_editor else {
            return;
        };
        let target = match &mut editor.target {
            NameTarget::Pattern { .. } => {
                self.submit_pattern(window, cx);
                return;
            }
            _ if cx.global::<FileJobs>().undo_running => {
                editor.error = Some(tr!("file.wait_for_undo_to_finish").into());
                cx.notify();
                return;
            }
            NameTarget::Batch(batch) => {
                if batch.origin != origin {
                    editor.error = Some(tr!("file.folder_changed_select_the_files_again").into());
                    batch.plan = None;
                    cx.notify();
                    return;
                }
                if let Some(plan) = batch.plan.take() {
                    self.close_file_name(window, cx);
                    self.run_file_job(FileJob::BatchRename(plan), window, cx);
                }
                return;
            }
            NameTarget::Extract {
                source,
                directory,
                password,
                always_create_folder,
            } => archive_dialog::extract_job(
                source,
                directory,
                password.read(cx),
                *always_create_folder,
                &editor.input.read(cx).value(),
            ),
            NameTarget::Compress {
                sources,
                format,
                password,
            } => archive_dialog::compress_job(
                sources,
                *format,
                password.read(cx),
                &editor.input.read(cx).value(),
            ),
            NameTarget::Create { parent, kind } => {
                files::named_path(parent, &editor.input.read(cx).value())
                    .map(|path| FileJob::Create { path, kind: *kind })
            }
            NameTarget::Rename(RenameTarget { source, .. }) => source
                .parent()
                .ok_or_else(|| io::Error::other(tr!("file.cannot_rename_the_root_folder")))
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
                editor.error = Some(crate::i18n::file_error(&error));
                cx.notify();
            }
        }
    }

    pub(in crate::app) fn file_name_dialog(
        &self,
        height: Pixels,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let editor = self.file_name_editor.as_ref()?;
        let label = match &editor.target {
            NameTarget::Create {
                kind: CreateKind::Directory,
                ..
            } => tr!("file.new_folder"),
            NameTarget::Create {
                kind: CreateKind::Document,
                ..
            } => tr!("file.new_document"),
            NameTarget::Rename(_) => tr!("file.rename"),
            NameTarget::Pattern { .. } => tr!("file.select_by_pattern"),
            NameTarget::Batch(_) => tr!("file.batch_rename_dialog"),
            NameTarget::Compress { .. } => tr!("archive.compress"),
            NameTarget::Extract { .. } => tr!("archive.extract"),
        };
        let compact_batch = height < px(520.) && matches!(editor.target, NameTarget::Batch(_));
        let renaming = matches!(&editor.target, NameTarget::Rename(_));
        let running = self.editor_job_running();
        let can_submit =
            !running && !matches!(&editor.target, NameTarget::Batch(batch) if batch.plan.is_none());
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
            .key_context(if matches!(editor.target, NameTarget::Pattern { .. }) {
                "FileNameEditor PatternDialog"
            } else {
                "FileNameEditor"
            })
            .on_action(cx.listener(|app, _: &NextPatternControl, window, cx| {
                app.cycle_pattern_focus(false, window, cx)
            }))
            .on_action(cx.listener(|app, _: &PreviousPatternControl, window, cx| {
                app.cycle_pattern_focus(true, window, cx)
            }))
            .on_action(cx.listener(|this, _: &CancelFileName, window, cx| {
                if !this.editor_job_running() {
                    this.close_file_name(window, cx);
                }
            }))
            .child(
                v_flex()
                    .gap_3()
                    .when(compact_batch, Styled::gap_2)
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
                                                tr!("archive.encrypted_zip"),
                                                CompressionFormat::EncryptedZip,
                                            ),
                                            ("archive-7z", "7z", CompressionFormat::SevenZip),
                                            (
                                                "archive-encrypted-7z",
                                                tr!("archive.encrypted_7z"),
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
                                    .child(div().text_sm().child(tr!("archive.extract_to")))
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(div().flex_1().min_w_0().child(input))
                                            .child(
                                                Button::new("browse-extract-directory")
                                                    .label(tr!("archive.browse"))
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
                                    .child(
                                        div()
                                            .text_sm()
                                            .child(tr!("archive.create_matching_folder")),
                                    )
                                    .child(
                                        Switch::new("extract-create-folder")
                                            .accessibility_label(tr!(
                                                "archive.create_matching_folder"
                                            ))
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
                        NameTarget::Batch(batch) => {
                            batch.panel(input, running, height, cx).into_any_element()
                        }
                        _ => input.into_any_element(),
                    })
                    .when_some(editor.error.clone(), |panel, error| {
                        panel.child(div().text_sm().text_color(danger).child(error))
                    })
                    .child(
                        h_flex()
                            .when(matches!(editor.target, NameTarget::Pattern { .. }), |row| {
                                row.key_context("PatternButtons").on_action(cx.listener(
                                    |app, _: &ActivatePatternButton, window, cx| {
                                        let Some(FileNameEditor {
                                            target: NameTarget::Pattern { submit, cancel },
                                            ..
                                        }) = &app.file_name_editor
                                        else {
                                            return;
                                        };
                                        if submit.is_focused(window) {
                                            app.submit_file_name(window, cx);
                                        } else if cancel.is_focused(window) {
                                            app.close_file_name(window, cx);
                                        }
                                        cx.stop_propagation();
                                    },
                                ))
                            })
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("cancel-file-name")
                                    .map(|button| match &editor.target {
                                        NameTarget::Pattern { cancel, .. } => {
                                            button.track_focus(cancel)
                                        }
                                        _ => button,
                                    })
                                    .label(tr!("task.cancel"))
                                    .disabled(running)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.close_file_name(window, cx)
                                    })),
                            )
                            .child(
                                Button::new("save-file-name")
                                    .map(|button| match &editor.target {
                                        NameTarget::Pattern { submit, .. } => {
                                            button.track_focus(submit)
                                        }
                                        _ => button,
                                    })
                                    .label(label)
                                    .primary()
                                    .disabled(!can_submit)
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
                            .w(px(if matches!(editor.target, NameTarget::Batch(_)) {
                                620.
                            } else if matches!(
                                &editor.target,
                                NameTarget::Compress { .. } | NameTarget::Extract { .. }
                            ) {
                                420.
                            } else {
                                360.
                            }))
                            .max_w(relative(0.9))
                            .p_5()
                            .when(compact_batch, Styled::py_3),
                    ),
            )
        }
    }
}
