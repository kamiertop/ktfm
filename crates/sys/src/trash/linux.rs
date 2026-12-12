use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, Metadata};
use std::io::{self, Read as _};
use std::os::unix::ffi::OsStringExt as _;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Component, Path, PathBuf};
use std::time::SystemTime;

use directories::BaseDirs;
use gio::prelude::FileExt as _;
use gio::{Cancellable, File, FileCopyFlags, IOErrorEnum};
use percent_encoding::percent_decode_str;
use rustix::fs::{CWD, Mode, OFlags, RenameFlags, open, renameat_with};

use super::TrashInfo;

struct Mount {
    path: PathBuf,
    fuseblk: bool,
}

struct Bin {
    root: PathBuf,
    base: PathBuf,
}

/// 当前用户在本机各个挂载点上的回收站。
pub struct Trash {
    bins: Vec<Bin>,
    mountpoints: Vec<PathBuf>,
}

impl Trash {
    pub fn open() -> io::Result<Self> {
        let data = BaseDirs::new()
            .ok_or_else(|| io::Error::other("无法定位用户数据目录"))?
            .data_dir()
            .to_owned();
        Ok(Self::discover(
            data,
            mounts()?,
            rustix::process::geteuid().as_raw(),
        ))
    }

    fn discover(data: PathBuf, mounts: Vec<Mount>, uid: u32) -> Self {
        let mut bins = Vec::new();
        let mut seen = HashSet::new();
        let mut add = |root: PathBuf, base: &Path, inherited_mode: Option<(u64, u32)>| {
            let Some(metadata) = owned_directory(&root, uid, inherited_mode) else {
                return;
            };
            if owned_directory(&root.join("files"), uid, inherited_mode).is_some()
                && seen.insert((metadata.dev(), metadata.ino()))
            {
                bins.push(Bin {
                    root,
                    base: base.to_owned(),
                });
            }
        };
        add(data.join("Trash"), &data, None);
        let shared_name = uid.to_string();
        let private_name = format!(".Trash-{uid}");
        for mount in &mounts {
            let mountpoint = &mount.path;
            let shared = mountpoint.join(".Trash");
            if fs::symlink_metadata(&shared)
                .is_ok_and(|metadata| metadata.is_dir() && metadata.mode() & 0o1000 != 0)
            {
                add(shared.join(&shared_name), mountpoint, None);
            }
            // NTFS 等块设备的 FUSE 驱动可为整个卷合成相同的权限位。
            // 只对当前用户拥有的卷及其私有回收站接受这种挂载权限。
            let inherited_mode = mount
                .fuseblk
                .then(|| fs::symlink_metadata(mountpoint).ok())
                .flatten()
                .filter(|metadata| metadata.is_dir() && metadata.uid() == uid)
                .map(|metadata| (metadata.dev(), metadata.mode() & 0o777));
            add(mountpoint.join(&private_name), mountpoint, inherited_mode);
        }
        let mountpoints = mounts.into_iter().map(|mount| mount.path).collect();
        Self { bins, mountpoints }
    }

    pub fn paths(&self, cancelled: impl Fn() -> bool) -> Vec<io::Result<PathBuf>> {
        let mut paths = Vec::new();
        for bin in &self.bins {
            if cancelled() {
                break;
            }
            match fs::read_dir(bin.root.join("files")) {
                Ok(entries) => paths.extend(
                    entries
                        .take_while(|_| !cancelled())
                        .map(|entry| entry.map(|entry| entry.path())),
                ),
                Err(error) => paths.push(Err(io::Error::new(
                    error.kind(),
                    format!("{}：{error}", bin.root.display()),
                ))),
            }
        }
        paths
    }

    /// 目录增删会更新时间戳，供界面在外部操作后触发刷新。
    pub fn stamp(&self) -> impl Eq + use<> {
        self.bins
            .iter()
            .map(|bin| {
                let modified = |name| -> Option<SystemTime> {
                    fs::symlink_metadata(bin.root.join(name))
                        .ok()?
                        .modified()
                        .ok()
                };
                (bin.root.clone(), modified("files"), modified("info"))
            })
            .collect::<Vec<_>>()
    }

    fn bin_for(&self, path: &Path) -> io::Result<&Bin> {
        let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
        self.bins
            .iter()
            .find(|bin| parent == bin.root.join("files"))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "项目已离开回收站"))
    }

    pub fn info(&self, path: &Path) -> io::Result<TrashInfo> {
        let bin = self.bin_for(path)?;
        let info = info_path(bin, path)?;
        let fd = open(
            &info,
            OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK,
            Mode::empty(),
        )?;
        let file = fs::File::from(fd);
        if !file.metadata()?.is_file() {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut contents = String::new();
        file.take(64 * 1024).read_to_string(&mut contents)?;
        Ok(TrashInfo {
            original_path: parse_original_path(&contents, &bin.base),
            deletion_date: parse_deletion_date(&contents),
        })
    }

    pub fn directory(&self, root: &Path, relative: &Path) -> io::Result<PathBuf> {
        self.bin_for(root)?;
        let mut directory = root.to_owned();
        ensure_directory(&directory)?;
        for component in relative.components() {
            let Component::Normal(name) = component else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            directory.push(name);
            ensure_directory(&directory)?;
        }
        Ok(directory)
    }

    /// 校验实际源和目标，返回是否需要在移出后清理顶层元数据。
    pub fn validate_export(&self, source: &Path, destination: &Path) -> io::Result<bool> {
        if self.bins.iter().any(|bin| {
            bin.root
                .canonicalize()
                .is_ok_and(|root| destination.starts_with(root))
        }) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "请选择回收站外的目标文件夹",
            ));
        }
        let (bin, relative) = self
            .bins
            .iter()
            .find_map(|bin| Some((bin, source.strip_prefix(bin.root.join("files")).ok()?)))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "项目已离开回收站"))?;
        let parent = relative.parent().ok_or(io::ErrorKind::InvalidInput)?;
        let mut directory = bin.root.join("files");
        for component in parent.components() {
            let Component::Normal(name) = component else {
                return Err(io::ErrorKind::InvalidInput.into());
            };
            directory.push(name);
            ensure_directory(&directory)?;
        }
        if self
            .mountpoints
            .iter()
            .any(|mount| mount.starts_with(source))
        {
            return Err(io::Error::other("项目包含挂载点"));
        }
        Ok(parent.as_os_str().is_empty())
    }

    pub fn finish_export(&self, source: &Path) -> io::Result<()> {
        remove_info(self.bin_for(source)?, source)
    }

    pub fn restore(&self, path: &Path) -> io::Result<PathBuf> {
        self.restore_checked(path, None)
    }

    pub fn restore_expected(&self, path: &Path, original: &Path) -> io::Result<PathBuf> {
        self.restore_checked(path, Some(original))
    }

    fn restore_checked(&self, path: &Path, expected: Option<&Path>) -> io::Result<PathBuf> {
        let bin = self.bin_for(path)?;
        let original = self
            .info(path)?
            .original_path
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "回收站项目的原位置无效"))?;
        if expected.is_some_and(|expected| expected != original) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "回收站项目的原路径已变化",
            ));
        }
        let parent = original.parent().ok_or(io::ErrorKind::InvalidData)?;
        if self.bins.iter().any(|bin| original.starts_with(&bin.root)) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "原位置在回收站内",
            ));
        }
        fs::create_dir_all(parent)?;
        match renameat_with(CWD, path, CWD, &original, RenameFlags::NOREPLACE) {
            Ok(()) => {}
            Err(
                rustix::io::Errno::XDEV | rustix::io::Errno::INVAL | rustix::io::Errno::OPNOTSUPP,
            ) => {
                move_with_gio(path, &original)?;
            }
            Err(error) => {
                let error = io::Error::from(error);
                return Err(io::Error::new(
                    error.kind(),
                    format!("{}：{error}", original.display()),
                ));
            }
        }
        remove_info(bin, path).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!(
                    "已还原到 {}，但无法清理回收站记录：{error}",
                    original.display()
                ),
            )
        })?;
        Ok(original)
    }

    pub fn remove(&self, path: &Path) -> io::Result<()> {
        let bin = self.bin_for(path)?;
        remove_payload(path, &self.mountpoints)?;
        remove_info(bin, path)
    }
}

pub(super) fn ensure_removable_payload(path: &Path) -> io::Result<()> {
    ensure_no_mounts(&resolve_payload_path(path)?, &mountpoints()?)
}

pub(super) fn delete_permanently(path: &Path) -> io::Result<()> {
    remove_payload(&resolve_payload_path(path)?, &mountpoints()?)
}

fn resolve_payload_path(path: &Path) -> io::Result<PathBuf> {
    let name = path.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let directory = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
        .canonicalize()?;
    Ok(directory.join(name))
}

fn mountpoints() -> io::Result<Vec<PathBuf>> {
    Ok(mounts()?.into_iter().map(|mount| mount.path).collect())
}

fn mounts() -> io::Result<Vec<Mount>> {
    Ok(fs::read("/proc/self/mountinfo")?
        .split(|&byte| byte == b'\n')
        .filter_map(parse_mount)
        .collect())
}

fn parse_mount(line: &[u8]) -> Option<Mount> {
    let mut fields = line.split(|&byte| byte == b' ');
    let fs_type = fields
        .find(|&field| field == b"-")
        .and_then(|_| fields.next());
    Some(Mount {
        path: mount_path(line)?,
        fuseblk: fs_type == Some(b"fuseblk"),
    })
}

fn ensure_no_mounts(path: &Path, mountpoints: &[PathBuf]) -> io::Result<()> {
    if mountpoints.iter().any(|mount| mount.starts_with(path)) {
        Err(io::Error::other("项目包含挂载点"))
    } else {
        Ok(())
    }
}

fn remove_payload(path: &Path, mountpoints: &[PathBuf]) -> io::Result<()> {
    ensure_no_mounts(path, mountpoints)?;
    if fs::symlink_metadata(path)?.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

fn ensure_directory(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    Ok(())
}

fn move_with_gio(path: &Path, original: &Path) -> io::Result<()> {
    File::for_path(path)
        .move_(
            &File::for_path(original),
            FileCopyFlags::NOFOLLOW_SYMLINKS,
            Cancellable::NONE,
            None,
        )
        .map_err(|error| {
            let kind = match error.kind::<IOErrorEnum>() {
                Some(IOErrorEnum::Exists) => io::ErrorKind::AlreadyExists,
                Some(IOErrorEnum::NotFound) => io::ErrorKind::NotFound,
                Some(IOErrorEnum::PermissionDenied) => io::ErrorKind::PermissionDenied,
                _ => io::ErrorKind::Other,
            };
            io::Error::new(kind, format!("{}：{error}", original.display()))
        })
}

fn owned_directory(path: &Path, uid: u32, inherited_mode: Option<(u64, u32)>) -> Option<Metadata> {
    let metadata = fs::symlink_metadata(path).ok()?;
    (metadata.is_dir()
        && metadata.uid() == uid
        && (metadata.mode() & 0o022 == 0
            || inherited_mode == Some((metadata.dev(), metadata.mode() & 0o777))))
    .then_some(metadata)
}

fn info_path(bin: &Bin, path: &Path) -> io::Result<PathBuf> {
    let info = bin.root.join("info");
    if !fs::symlink_metadata(&info)?.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "回收站信息目录无效",
        ));
    }
    let mut name = path
        .file_name()
        .ok_or(io::ErrorKind::InvalidInput)?
        .to_os_string();
    name.push(".trashinfo");
    Ok(info.join(name))
}

fn remove_info(bin: &Bin, path: &Path) -> io::Result<()> {
    match info_path(bin, path).and_then(fs::remove_file) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn parse_original_path(contents: &str, base: &Path) -> Option<PathBuf> {
    let mut lines = contents.lines();
    if lines.next()? != "[Trash Info]" {
        return None;
    }
    let encoded = lines.find_map(|line| line.strip_prefix("Path="))?;
    let bytes = percent_decode_str(encoded).collect::<Vec<_>>();
    if bytes.contains(&0) {
        return None;
    }
    let path = PathBuf::from(OsString::from_vec(bytes));
    path.file_name()?;
    if path
        .components()
        .any(|component| component == Component::ParentDir)
    {
        return None;
    }
    Some(base.join(path))
}

fn parse_deletion_date(contents: &str) -> Option<String> {
    let mut lines = contents.lines();
    if lines.next()? != "[Trash Info]" {
        return None;
    }
    let date = lines.find_map(|line| line.strip_prefix("DeletionDate="))?;
    // 固定宽度的本地时间按字典序排列，与时间顺序一致。
    let [
        y @ ..,
        b'-',
        m1,
        m2,
        b'-',
        d1,
        d2,
        b'T',
        h1,
        h2,
        b':',
        n1,
        n2,
        b':',
        s1,
        s2,
    ] = date.as_bytes()
    else {
        return None;
    };
    (y.len() == 4
        && y.iter()
            .chain([m1, m2, d1, d2, h1, h2, n1, n2, s1, s2])
            .all(u8::is_ascii_digit))
    .then(|| date.to_owned())
}

fn mount_path(line: &[u8]) -> Option<PathBuf> {
    // mountinfo 的挂载路径是第 5 列，空格等字符以八进制转义。
    let field = line.split(|&b| b == b' ').nth(4)?;
    let mut decoded = Vec::with_capacity(field.len());
    let mut tail = field;
    while let Some((&first, rest)) = tail.split_first() {
        if first == b'\\' {
            let [a @ b'0'..=b'3', b @ b'0'..=b'7', c @ b'0'..=b'7', rest @ ..] = rest else {
                return None;
            };
            decoded.push((a - b'0') * 64 + (b - b'0') * 8 + (c - b'0'));
            tail = rest;
        } else {
            decoded.push(first);
            tail = rest;
        }
    }
    let path = PathBuf::from(OsString::from_vec(decoded));
    path.is_absolute().then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt as _, symlink};

    #[test]
    fn reads_metadata_paths_without_losing_non_utf8_names() {
        let base = Path::new("/mnt/data");
        let original = parse_original_path("[Trash Info]\nPath=dir/A%20B%FF%2B\n", base).unwrap();
        assert_eq!(
            original.as_os_str().as_encoded_bytes(),
            b"/mnt/data/dir/A B\xff+"
        );
        assert!(parse_original_path("[Trash Info]\nPath=dir/%2e%2e/out\n", base).is_none());
        assert!(parse_original_path("[Trash Info]\nPath=/bad%00name\n", base).is_none());
        assert_eq!(
            parse_deletion_date("[Trash Info]\nDeletionDate=2026-12-03T09:15:00\n").as_deref(),
            Some("2026-12-03T09:15:00")
        );
        assert!(parse_deletion_date("[Trash Info]\nDeletionDate=2026-9-3T9:15:00\n").is_none());
        assert_eq!(
            mount_path(b"30 29 8:2 / /run/media/USB\\040Disk rw - ext4 /dev/sda2 rw"),
            Some("/run/media/USB Disk".into())
        );
    }

    #[test]
    fn restores_without_replacing_existing_paths_and_removes_trash_metadata() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let trash_root = root.path().join("Trash");
        fs::create_dir_all(trash_root.join("files"))?;
        fs::create_dir_all(trash_root.join("info"))?;
        let stored = trash_root.join("files/report-copy");
        let info = trash_root.join("info/report-copy.trashinfo");
        fs::write(&stored, "已删除的文件")?;
        fs::write(&info, "[Trash Info]\nPath=docs/report%20name\n")?;
        let trash = Trash::discover(
            root.path().to_owned(),
            vec![],
            rustix::process::geteuid().as_raw(),
        );
        let original = root.path().join("docs/report name");
        fs::create_dir_all(root.path().join("docs"))?;
        symlink("missing-target", &original)?;
        assert_eq!(
            trash.restore(&stored).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_link(&original)?, Path::new("missing-target"));
        assert!(stored.is_file() && info.is_file());

        fs::remove_dir_all(root.path().join("docs"))?;
        assert_eq!(trash.restore(&stored)?, original);
        assert_eq!(fs::read_to_string(&original)?, "已删除的文件");
        assert!(!stored.exists() && !info.exists());
        Ok(())
    }

    #[test]
    fn discovers_fuseblk_private_trash_with_synthetic_mount_permissions() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let uid = rustix::process::geteuid().as_raw();
        let private = root.path().join(format!(".Trash-{uid}"));
        let files = private.join("files");
        let info = private.join("info");
        fs::create_dir_all(&files)?;
        fs::create_dir_all(&info)?;
        for path in [root.path(), &private, &files, &info] {
            fs::set_permissions(path, fs::Permissions::from_mode(0o777))?;
        }
        let stored = files.join("example");
        fs::write(&stored, "保留的内容")?;
        fs::write(
            info.join("example.trashinfo"),
            "[Trash Info]\nPath=example\n",
        )?;

        let discover = |fuseblk| {
            Trash::discover(
                root.path().join("data"),
                vec![Mount {
                    path: root.path().to_owned(),
                    fuseblk,
                }],
                uid,
            )
        };
        assert!(discover(false).paths(|| false).is_empty());
        let trash = discover(true);
        assert_eq!(
            trash
                .paths(|| false)
                .into_iter()
                .collect::<io::Result<Vec<_>>>()?,
            std::slice::from_ref(&stored)
        );
        let original = root.path().join("example");
        assert_eq!(trash.restore_expected(&stored, &original)?, original);
        assert_eq!(fs::read_to_string(original)?, "保留的内容");
        Ok(())
    }

    #[test]
    fn discovers_private_and_shared_volume_trash_and_deletes_only_trash_items() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let uid = rustix::process::geteuid().as_raw();
        let shared = root.path().join(".Trash");
        let private = root.path().join(format!(".Trash-{uid}"));
        let shared_user = shared.join(uid.to_string());
        for bin in [&shared_user, &private] {
            fs::create_dir_all(bin.join("files"))?;
            fs::create_dir_all(bin.join("info"))?;
        }
        fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777))?;
        let outside = root.path().join("keep");
        fs::write(&outside, "保留")?;
        let folder = shared_user.join("files/folder");
        fs::create_dir(&folder)?;
        fs::create_dir(folder.join("nested"))?;
        symlink(root.path(), folder.join("folder-link"))?;
        symlink(&outside, folder.join("link"))?;
        fs::write(
            shared_user.join("info/folder.trashinfo"),
            "[Trash Info]\nPath=folder\n",
        )?;
        let stored = private.join("files/hidden");
        fs::write(&stored, "")?;
        let trash = Trash::discover(
            root.path().join("data"),
            vec![Mount {
                path: root.path().to_owned(),
                fuseblk: false,
            }],
            uid,
        );
        assert_eq!(
            trash.directory(&folder, Path::new("nested"))?,
            folder.join("nested")
        );
        assert!(trash.directory(&folder, Path::new("../other")).is_err());
        assert!(trash.directory(&folder, Path::new("folder-link")).is_err());
        assert_eq!(
            trash
                .paths(|| false)
                .into_iter()
                .collect::<io::Result<Vec<_>>>()?,
            [folder.clone(), stored.clone()]
        );
        assert!(trash.remove(&outside).is_err());
        trash.remove(&folder)?;
        trash.remove(&stored)?;
        assert!(trash.paths(|| false).is_empty());
        assert!(!shared_user.join("info/folder.trashinfo").exists());
        assert_eq!(fs::read_to_string(outside)?, "保留");
        Ok(())
    }
}
