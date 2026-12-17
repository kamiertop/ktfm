use super::{App, NameTarget};
use archive::{ArchivePasswordError, CompressionFormat, ExtractOptions};
use daemon::files;
use daemon::job::FileJob;
use gpui_kit::component::input::InputState;
use gpui_kit::prelude::*;
use gpui_kit::{AppContext, PathPromptOptions, Window};
use std::io;
use std::path::{Path, PathBuf};
use vfs::EntryKind;
use zeroize::Zeroizing;

impl App {
    pub(in crate::app::file_operations) fn edit_compression(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(in crate::app::file_operations) fn edit_extraction(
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

    pub(super) fn choose_extract_destination(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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

    pub(super) fn clear_archive_password(&self, window: &mut Window, cx: &mut Context<Self>) {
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

    pub(super) fn select_compression_format(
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
}

pub(super) fn extract_job(
    source: &Path,
    directory: &Path,
    password: &InputState,
    always_create_folder: bool,
    value: &str,
) -> io::Result<FileJob> {
    let password = Zeroizing::new(password.text().to_string());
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
        let directory = if directory.to_string_lossy() == value {
            directory.to_owned()
        } else {
            source
                .parent()
                .unwrap_or_else(|| Path::new("."))
                .join(value)
        };
        Ok(FileJob::ExtractArchive {
            source: source.to_owned(),
            options: ExtractOptions {
                directory: Some(directory),
                always_create_folder,
            },
            password: (!password.is_empty()).then_some(password),
        })
    }
}

pub(super) fn compress_job(
    sources: &[PathBuf],
    format: CompressionFormat,
    password: &InputState,
    value: &str,
) -> io::Result<FileJob> {
    let suffix = format!(".{}", format.extension());
    let name = value.strip_suffix(&suffix).unwrap_or(value);
    files::named_path(Path::new(""), name).and_then(|name| {
        let password = format
            .requires_password()
            .then(|| Zeroizing::new(password.text().to_string()));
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
            sources: sources.to_vec(),
            name: name.into_os_string(),
            format,
            password,
        })
    })
}
