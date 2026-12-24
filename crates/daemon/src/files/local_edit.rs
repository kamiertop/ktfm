#[cfg(target_os = "linux")]
use crate::files::FileError;
use std::fs;
use std::{
    io::{self, Write},
    path::Path,
};
#[derive(Clone, Copy)]
pub enum LocalEdit {
    Template(&'static str),
    #[cfg(target_os = "linux")]
    Soft(vfs::FileIdentity),
    #[cfg(target_os = "linux")]
    Hard(vfs::FileIdentity),
    #[cfg(target_os = "linux")]
    Mode(vfs::FileIdentity, u32),
}
impl LocalEdit {
    pub fn target(self, path: &Path) -> std::path::PathBuf {
        match self {
            #[cfg(target_os = "linux")]
            Self::Soft(_) => path.with_added_extension("link"),
            #[cfg(target_os = "linux")]
            Self::Hard(_) => path.with_added_extension("hardlink"),
            _ => path.to_owned(),
        }
    }
    pub fn apply(self, path: &Path) -> io::Result<()> {
        match self {
            Self::Template(body) => {
                let mut file = tempfile::NamedTempFile::new_in(
                    path.parent().ok_or(io::ErrorKind::InvalidInput)?,
                )?;
                file.write_all(body.as_bytes())?;
                file.as_file().sync_all()?;
                file.persist_noclobber(path)?;
            }
            #[cfg(target_os = "linux")]
            Self::Soft(identity) => {
                if vfs::FileIdentity::read(path)? != identity {
                    return Err(io::Error::other(FileError::ItemChanged));
                }
                std::os::unix::fs::symlink(path, self.target(path))?;
            }
            #[cfg(target_os = "linux")]
            Self::Hard(identity) => {
                use rustix::fs::{AtFlags, CWD, Mode, OFlags, linkat, open};
                use std::os::fd::AsRawFd;
                // 固定源 inode，路径被替换时也不会链接到替换文件。
                let fd = fs::File::from(open(
                    path,
                    OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )?);
                verify(&fd, identity)?;
                linkat(
                    CWD,
                    format!("/proc/self/fd/{}", fd.as_raw_fd()),
                    CWD,
                    self.target(path),
                    AtFlags::SYMLINK_FOLLOW,
                )?;
            }
            #[cfg(target_os = "linux")]
            Self::Mode(identity, bits) => {
                use rustix::fs::{Mode, OFlags, fchmod, open};
                let fd = open(
                    path,
                    OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
                    Mode::empty(),
                )?;
                let f = fs::File::from(fd);
                verify(&f, identity)?;
                if bits > 0o777 {
                    return Err(io::ErrorKind::InvalidInput.into());
                }
                fchmod(&f, Mode::from_raw_mode(bits))?;
            }
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn verify(file: &fs::File, identity: vfs::FileIdentity) -> io::Result<()> {
    let meta = file.metadata()?;
    if !meta.is_file() || vfs::FileIdentity::from_metadata(&meta)? != identity {
        return Err(io::Error::other(FileError::FileChanged));
    }
    Ok(())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;
    #[test]
    fn replaced_source_is_rejected() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("source");
        fs::write(&path, "original")?;
        let id = vfs::FileIdentity::read(&path)?;
        fs::rename(&path, dir.path().join("old"))?;
        fs::write(&path, "replacement")?;
        for action in [
            LocalEdit::Soft(id),
            LocalEdit::Hard(id),
            LocalEdit::Mode(id, 0o755),
        ] {
            assert!(action.apply(&path).is_err());
        }
        Ok(())
    }
    #[test]
    fn template_links_and_permissions_preserve_existing_targets() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("中文 笔记.md");
        LocalEdit::Template("原内容").apply(&path)?;
        assert!(LocalEdit::Template("新内容").apply(&path).is_err());
        let id = vfs::FileIdentity::read(&path)?;
        LocalEdit::Soft(id).apply(&path)?;
        LocalEdit::Hard(id).apply(&path)?;
        assert!(LocalEdit::Hard(id).apply(&path).is_err());
        assert!(
            LocalEdit::Mode(vfs::FileIdentity::read(&path)?, 0o777)
                .apply(&path.with_added_extension("link"))
                .is_err()
        );
        LocalEdit::Mode(vfs::FileIdentity::read(&path)?, 0o600).apply(&path)?;
        let other = path.with_added_extension("hardlink");
        assert_eq!(fs::metadata(&path)?.ino(), fs::metadata(other)?.ino());
        assert_eq!(fs::metadata(&path)?.mode() & 0o777, 0o600);
        assert_eq!(fs::read_to_string(path)?, "原内容");
        Ok(())
    }
}
