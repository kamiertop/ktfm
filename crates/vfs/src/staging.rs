//! 将临时输出和发布操作绑定到已打开的目标目录。

use std::ffi::{OsStr, OsString};
use std::fs::{self, DirBuilder, File, Metadata};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};

use rustix::fs::{CWD, Mode, OFlags, RenameFlags, open, renameat_with};
use rustix::io::Errno;

/// 将临时文件、目录和发布操作绑定到一个已打开的目录。
pub struct OutputDirectory {
    original: PathBuf,
    file: File,
    fd_path: PathBuf,
}

impl OutputDirectory {
    /// 打开目标目录以便后续创建和发布临时输出。
    pub fn open(path: &Path) -> io::Result<Self> {
        let file = File::from(open(
            path,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?);
        let fd_path = directory_fd_path(&file);
        Ok(Self {
            original: path.to_owned(),
            file,
            fd_path,
        })
    }

    #[must_use]
    pub fn file(&self) -> &File {
        &self.file
    }

    pub fn temporary(&self, prefix: &str) -> io::Result<tempfile::TempDir> {
        // TempDir 必须在 OutputDirectory 前释放，父目录被改名时仍可清理原位置。
        tempfile::Builder::new()
            .prefix(prefix)
            .tempdir_in(&self.fd_path)
    }

    fn visible_path(&self, name: &OsStr) -> PathBuf {
        let original_is_current = fs::metadata(&self.original)
            .and_then(|original| {
                self.file
                    .metadata()
                    .map(|opened| identity(&original) == identity(&opened))
            })
            .unwrap_or(false);
        if original_is_current {
            self.original.join(name)
        } else {
            fs::read_link(&self.fd_path)
                .unwrap_or_else(|_| self.original.clone())
                .join(name)
        }
    }

    /// 发布为指定名称，保留任何已经存在的项目。
    pub fn publish_exact(&self, staged: &Path, name: &OsStr) -> io::Result<PathBuf> {
        if Path::new(name).file_name() != Some(name) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        publish_without_replace(staged, &self.fd_path.join(name))?;
        Ok(self.visible_path(name))
    }

    /// 发布输出，遇到同名时给新项目编号。
    pub fn publish(
        &self,
        staged: &Path,
        stem: &OsStr,
        extension: Option<&OsStr>,
    ) -> io::Result<PathBuf> {
        for index in 1.. {
            let mut candidate = OsString::from(stem);
            if index > 1 {
                candidate.push(format!(" ({index})"));
            }
            if let Some(extension) = extension {
                candidate.push(".");
                candidate.push(extension);
            }
            match self.publish_exact(staged, &candidate) {
                Ok(path) => return Ok(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::ErrorKind::AlreadyExists.into())
    }
}

fn directory_fd_path(file: &File) -> PathBuf {
    Path::new("/proc/self/fd").join(file.as_raw_fd().to_string())
}

fn identity(metadata: &Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

fn publish_without_replace(staged: &Path, target: &Path) -> io::Result<()> {
    match renameat_with(CWD, staged, CWD, target, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => {
            let metadata = staged.symlink_metadata()?;
            if metadata.is_file() || metadata.file_type().is_symlink() {
                // 硬链接原子地拒绝同名。临时路径由 TempDir 清理。
                fs::hard_link(staged, target)
            } else if metadata.is_dir() {
                publish_directory(staged, target, &metadata)
            } else {
                Err(io::ErrorKind::Unsupported.into())
            }
        }
        Err(error) => Err(error.into()),
    }
}

/// 在不支持 `RENAME_NOREPLACE` 的文件系统上，独占创建每个目录和文件名。
fn publish_directory(staged: &Path, target: &Path, metadata: &Metadata) -> io::Result<()> {
    DirBuilder::new().mode(0o700).create(target)?;
    let mut created = Vec::new();
    let result = (|| {
        let destination = open_created_directory(target, target, &mut created)?;
        link_children(staged, &destination, target, &mut created)?;
        destination.set_permissions(metadata.permissions())
    })();
    if result.is_err() {
        // 逆序清理本次创建的项目，保留并发创建的文件和非空目录。
        for entry in created.into_iter().rev() {
            entry.remove();
        }
    }
    result
}

fn link_children(
    staged: &Path,
    target: &File,
    rollback_path: &Path,
    created: &mut Vec<Created>,
) -> io::Result<()> {
    let destination = directory_fd_path(target);
    for entry in fs::read_dir(staged)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        let output = destination.join(&name);
        let rollback_path = rollback_path.join(&name);
        let metadata = path.symlink_metadata()?;
        if metadata.is_dir() {
            fs::create_dir(&output)?;
            let directory = open_created_directory(&output, &rollback_path, created)?;
            link_children(&path, &directory, &rollback_path, created)?;
        } else if metadata.is_file() || metadata.file_type().is_symlink() {
            fs::hard_link(&path, &output)?;
            created.push(Created {
                path: rollback_path,
                key: identity(&metadata),
                directory: false,
            });
        } else {
            return Err(io::ErrorKind::Unsupported.into());
        }
    }
    Ok(())
}

fn open_created_directory(
    path: &Path,
    rollback_path: &Path,
    created: &mut Vec<Created>,
) -> io::Result<File> {
    let file = File::from(open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    created.push(Created {
        path: rollback_path.to_owned(),
        key: identity(&file.metadata()?),
        directory: true,
    });
    Ok(file)
}

struct Created {
    path: PathBuf,
    key: (u64, u64),
    directory: bool,
}

impl Created {
    fn remove(self) {
        if self
            .path
            .symlink_metadata()
            .is_ok_and(|metadata| identity(&metadata) == self.key)
        {
            let _ = if self.directory {
                fs::remove_dir(&self.path)
            } else {
                fs::remove_file(&self.path)
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;

    #[test]
    fn staging_follows_the_open_directory_after_rename() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let old = root.path().join("old");
        let moved = root.path().join("moved");
        fs::create_dir(&old)?;
        let directory = OutputDirectory::open(&old)?;
        let temporary = directory.temporary(".ktfm-compress-")?;
        let output = temporary.path().join("output");
        fs::write(&output, "压缩内容")?;
        fs::rename(old, &moved)?;
        let published =
            directory.publish(&output, OsStr::new("archive"), Some(OsStr::new("zip")))?;
        temporary.close()?;
        assert_eq!(published, moved.join("archive.zip"));
        assert_eq!(fs::read_to_string(published)?, "压缩内容");
        assert_eq!(fs::read_dir(moved)?.count(), 1);
        Ok(())
    }

    #[test]
    fn directory_fallback_preserves_existing_targets_and_copies_symlinks() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("source");
        let target = root.path().join("target");
        fs::create_dir_all(source.join("nested"))?;
        fs::write(source.join("nested/file"), "数据")?;
        symlink("nested/file", source.join("link"))?;
        let metadata = fs::metadata(&source)?;
        publish_directory(&source, &target, &metadata)?;
        assert_eq!(
            fs::read_link(target.join("link"))?,
            Path::new("nested/file")
        );
        assert_eq!(fs::read_to_string(target.join("nested/file"))?, "数据");
        assert_eq!(
            publish_directory(&source, &target, &metadata)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        Ok(())
    }

    #[test]
    fn rollback_does_not_touch_unrelated_entries() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let target = root.path().join("created");
        fs::create_dir(&target)?;
        let mut created = Vec::new();
        let directory = open_created_directory(&target, &target, &mut created)?;
        let staged = root.path().join("staged");
        fs::create_dir(&staged)?;
        fs::write(staged.join("temporary"), "临时")?;
        link_children(&staged, &directory, &target, &mut created)?;
        fs::write(target.join("other"), "已有")?;
        for entry in created.into_iter().rev() {
            entry.remove();
        }
        assert!(!target.join("temporary").exists());
        assert_eq!(fs::read_to_string(target.join("other"))?, "已有");
        Ok(())
    }
}
