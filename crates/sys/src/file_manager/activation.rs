//! 仅管理当前用户的 D-Bus 激活文件，不修改发行版或其他程序的配置。
use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use directories::BaseDirs;
use gio::glib;
use zbus::{Connection, fdo};

use super::NAME;

pub const ACTIVATION_ARG: &str = "--file-manager-service";

fn contents(exe: &Path) -> io::Result<String> {
    let quoted = glib::shell_quote(exe);
    let command = quoted
        .to_str()
        .filter(|s| !s.contains(['\n', '\r', '\\']))
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "程序路径无法用于 D-Bus 激活")
        })?;
    Ok(format!(
        "[D-BUS Service]\n# Managed by ktfm\nName={NAME}\nExec={command} {ACTIVATION_ARG}\n"
    ))
}

fn change(dir: &Path, exe: &Path, enabled: bool) -> io::Result<bool> {
    let path = dir.join(format!("{NAME}.service"));
    let data = contents(exe)?;
    match fs::symlink_metadata(&path) {
        Ok(metadata) => {
            // 只删除与本程序生成内容完全一致的普通文件，保留符号链接和手工修改。
            if !metadata.is_file()
                || metadata.len() != data.len() as u64
                || fs::read(&path)? != data.as_bytes()
            {
                if !enabled {
                    return Ok(false);
                }
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    path.display().to_string(),
                ));
            }
            if enabled {
                return Ok(false);
            }
            fs::remove_file(path)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !enabled {
                return Ok(false);
            }
            fs::create_dir_all(dir)?;
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            file.write_all(data.as_bytes())?;
            file.as_file().sync_all()?;
            file.persist_noclobber(path).map_err(|error| error.error)?;
        }
        Err(error) => return Err(error),
    }
    // 发布或删除已经完成，目录同步失败不应让调用方误判为未修改。
    if let Err(error) = fs::File::open(dir).and_then(|directory| directory.sync_all()) {
        glib::g_warning!("ktfm", "服务文件已更新，但无法同步目录：{error}");
    }
    Ok(true)
}

pub fn set_activation(enabled: bool) -> io::Result<bool> {
    let base = BaseDirs::new().ok_or_else(|| io::Error::other("无法定位用户数据目录"))?;
    let dir = base.data_dir().join("dbus-1/services");
    change(&dir, &std::env::current_exe()?, enabled)
}

// 部分会话总线不会监视新建的服务目录，保存完成后主动请求重新读取。
pub async fn reload_services() -> zbus::Result<()> {
    let connection = Connection::session().await?;
    fdo::DBusProxy::new(&connection)
        .await?
        .reload_config()
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn activation_is_reversible_and_preserves_other_services() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("services");
        let exe = Path::new("/opt/my files/ktfm");
        let path = dir.join(format!("{NAME}.service"));
        assert!(!change(&dir, exe, false)?);
        assert!(change(&dir, exe, true)?);
        assert!(
            fs::read_to_string(&path)?.contains("Exec='/opt/my files/ktfm' --file-manager-service")
        );
        assert!(!change(&dir, exe, true)?);
        assert!(change(&dir, exe, false)?);
        assert!(!path.exists());
        fs::write(&path, "another service")?;
        assert!(change(&dir, exe, true).is_err());
        assert!(!change(&dir, exe, false)?);
        assert_eq!(fs::read_to_string(&path)?, "another service");
        fs::remove_file(&path)?;
        symlink(tmp.path().join("missing"), &path)?;
        assert!(change(&dir, exe, true).is_err());
        assert!(!change(&dir, exe, false)?);
        assert!(path.is_symlink());
        Ok(())
    }
}
