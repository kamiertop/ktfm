//! 新建、重命名和归档共用的编辑器。

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use archive::{ArchivePasswordError, CompressionFormat, ExtractOptions};
use daemon::files::{self, CreateKind};
use daemon::job::FileJob;
use gpui_kit::base::{Disableable as _, POPUP_PRIORITY};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::{
    Anchor, AppContext, Bounds, Entity, FontWeight, MouseButton, PathPromptOptions, Pixels, Point,
    Subscription, Window, anchored, canvas, deferred, div, point, px, relative, rgba,
};
use vfs::EntryKind;
use zeroize::Zeroizing;

use super::{App, FileAction, FileJobs};
use crate::app::browser::DirectoryState;
use crate::app::keymap::CancelFileName;
use crate::components::popup_surface;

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

pub(in crate::app) struct FileNameEditor {
    target: NameTarget,
    input: Entity<InputState>,
    error: Option<String>,
    _enter: Vec<Subscription>,
}

impl App {
    pub(super) fn edit_new_file(
        &mut self,
        action: FileAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn edit_compression(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn edit_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn edit_extraction(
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
        if cx.global::<FileJobs>().undo_running {
            if let Some(editor) = &mut self.file_name_editor {
                editor.error = Some("请等待撤销操作完成".into());
                cx.notify();
            }
            return;
        }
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

    pub(in crate::app) fn file_name_dialog(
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
