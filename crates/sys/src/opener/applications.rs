use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use gio::prelude::*;

pub struct ApplicationChoice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub icon_names: Vec<String>,
    pub icon_file: Option<PathBuf>,
}

pub struct DefaultApplication {
    pub id: String,
    pub name: String,
}

pub struct OpenWithChoices {
    pub is_directory: bool,
    pub applications: Vec<ApplicationChoice>,
    pub associated_count: usize,
}

fn target_content_type(path: &Path) -> io::Result<(bool, String)> {
    let file = gio::File::for_path(path);
    let info = file
        .query_info(
            "standard::type,standard::content-type",
            gio::FileQueryInfoFlags::NONE,
            gio::Cancellable::NONE,
        )
        .map_err(io::Error::other)?;
    let is_directory = match info.file_type() {
        gio::FileType::Directory => true,
        gio::FileType::Regular => false,
        _ => return Err(io::Error::other("只能用应用打开普通文件或文件夹")),
    };
    let content_type = if is_directory {
        "inode/directory".to_owned()
    } else {
        info.content_type().map_or_else(
            || "application/octet-stream".to_owned(),
            |mime| mime.to_string(),
        )
    };
    Ok((is_directory, content_type))
}

/// 查询普通文件的默认应用，返回桌面应用 ID 和显示名称。
pub fn default_file_application(path: &Path) -> io::Result<Option<DefaultApplication>> {
    let (is_directory, content_type) = target_content_type(path)?;
    if is_directory {
        return Ok(None);
    }
    Ok(
        gio::AppInfo::default_for_type(&content_type, false).and_then(|app| {
            Some(DefaultApplication {
                id: app.id()?.to_string(),
                name: app.display_name().to_string(),
            })
        }),
    )
}

/// 查询文件实际类型及桌面登记的应用。符号链接按目标类型查询。
pub fn applications_for(path: &Path) -> io::Result<OpenWithChoices> {
    let (is_directory, content_type) = target_content_type(path)?;
    let default = gio::AppInfo::default_for_type(&content_type, false);
    let default_id = default.as_ref().and_then(AppInfoExt::id);
    let mut seen = HashSet::new();
    let mut to_choice = |app: gio::AppInfo| {
        let id = app.id()?;
        let is_default = Some(&id) == default_id.as_ref();
        if (!is_default && !app.should_show()) || !seen.insert(id.clone()) {
            return None;
        }
        let icon = app.icon();
        let icon_names = icon
            .as_ref()
            .and_then(|icon| icon.downcast_ref::<gio::ThemedIcon>())
            .map_or_default(|icon| icon.names().iter().map(ToString::to_string).collect());
        let icon_file = icon
            .as_ref()
            .and_then(|icon| icon.downcast_ref::<gio::FileIcon>())
            .and_then(|icon| icon.file().path());
        Some(ApplicationChoice {
            id: id.to_string(),
            name: app.display_name().to_string(),
            is_default,
            icon_names,
            icon_file,
        })
    };
    let mut applications: Vec<_> = default
        .into_iter()
        .chain(gio::AppInfo::all_for_type(&content_type))
        .filter_map(&mut to_choice)
        .collect();
    let associated_count = applications.len();
    if !is_directory {
        applications.extend(
            gio::AppInfo::all()
                .into_iter()
                .filter(|app| app.supports_files() || app.supports_uris())
                .filter_map(to_choice),
        );
        applications[associated_count..].sort_by(|a, b| a.name.cmp(&b.name));
    }
    Ok(OpenWithChoices {
        is_directory,
        applications,
        associated_count,
    })
}

/// 通过桌面应用注册项启动，文件路径作为独立的 `GFile` 传给应用。
pub fn open_with(path: &Path, application_id: &str) -> io::Result<()> {
    std::fs::metadata(path)?;
    let app = gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some(application_id))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "此应用已不可用"))?;
    app.launch(&[gio::File::for_path(path)], gio::AppLaunchContext::NONE)
        .map_err(io::Error::other)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Command;
    use std::time::{Duration, Instant};

    #[test]
    fn default_open_uses_the_desktop_association() -> io::Result<()> {
        const FIXTURE: &str = "KTFM_TEST_GIO_DEFAULT_APPLICATION";
        const APP_ID: &str = "io.github.kamiertop.ktfm.Test.desktop";
        const HIDDEN_APP_ID: &str = "io.github.kamiertop.ktfm.TestNoDisplay.desktop";
        if let Some(root) = std::env::var_os(FIXTURE) {
            let root = PathBuf::from(root);
            let file = root.join("含 空格's filename.txt");
            let application = default_file_application(&file)?.expect("测试文件应关联测试应用");
            assert_eq!(application.id, APP_ID);
            assert_eq!(application.name, "Ktfm Test Runner");
            assert!(applications_for(&file)?.applications[0].is_default);
            let invocation = root.join("invocation");
            for (application_id, label) in [(None, "default"), (Some(HIDDEN_APP_ID), "explicit")] {
                if let Some(application_id) = application_id {
                    open_with(&file, application_id)?;
                } else {
                    super::super::open(&file)?;
                }
                let started = Instant::now();
                while !invocation.exists() && started.elapsed() < Duration::from_secs(3) {
                    std::thread::sleep(Duration::from_millis(10));
                }
                assert_eq!(
                    fs::read_to_string(&invocation)?,
                    format!("{label}\n{}", file.display())
                );
                fs::remove_file(&invocation)?;
            }
            assert_eq!(
                open_with(&file, "io.github.kamiertop.ktfm.Missing.desktop")
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::NotFound
            );
            return Ok(());
        }

        let root = tempfile::tempdir()?;
        let apps = root.path().join("applications");
        fs::create_dir(&apps)?;
        fs::write(root.path().join("含 空格's filename.txt"), "文本")?;
        let runner = root.path().join("test-runner");
        fs::write(
            &runner,
            "#!/bin/sh\nprintf '%s\\n%s' \"$1\" \"$2\" > \"$(dirname \"$0\")/invocation.tmp\"\nmv -- \"$(dirname \"$0\")/invocation.tmp\" \"$(dirname \"$0\")/invocation\"\n",
        )?;
        fs::set_permissions(&runner, fs::Permissions::from_mode(0o700))?;
        fs::write(
            apps.join(APP_ID),
            format!(
                "[Desktop Entry]\nType=Application\nName=Ktfm Test Runner\nExec=\"{}\" default %f\nMimeType=text/plain;\n",
                runner.display()
            ),
        )?;
        fs::write(
            apps.join(HIDDEN_APP_ID),
            format!(
                "[Desktop Entry]\nType=Application\nName=Ktfm Hidden Test Runner\nNoDisplay=true\nExec=\"{}\" explicit %f\n",
                runner.display()
            ),
        )?;
        fs::write(
            root.path().join("mimeapps.list"),
            format!("[Default Applications]\ntext/plain={APP_ID};\n"),
        )?;
        // GLib 会缓存 XDG 目录，因此用子进程隔离环境。
        let result = Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "opener::applications::tests::default_open_uses_the_desktop_association",
            ])
            .env(FIXTURE, root.path())
            .env("XDG_DATA_HOME", root.path())
            .env("XDG_CONFIG_HOME", root.path())
            .env_remove("XDG_CURRENT_DESKTOP")
            .output()?;
        assert!(
            result.status.success(),
            "{}{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        );
        Ok(())
    }

    #[test]
    fn looks_up_files_and_directory_symlinks_by_their_actual_type() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let file = root.path().join("note.txt");
        fs::write(&file, b"plain text")?;
        let link = root.path().join("folder-link");
        std::os::unix::fs::symlink(root.path(), &link)?;

        assert!(!applications_for(&file)?.is_directory);
        assert!(applications_for(root.path())?.is_directory);
        assert!(applications_for(&link)?.is_directory);
        assert!(default_file_application(&link)?.is_none());
        assert!(applications_for(&root.path().join("missing")).is_err());
        Ok(())
    }
}
