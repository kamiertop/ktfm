//! 在后台执行本地文件操作，目标同名时保留原有文件。

use std::ffi::{OsStr, OsString};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use archive::JobControl;
use std::{fs, io};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
/// 用于创建空文档或空目录的文件任务。
pub enum CreateKind {
    Document,
    Directory,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
/// 决定传输成功后是否保留源文件。
pub enum TransferMode {
    #[default]
    Copy,
    Move,
}

/// 将单个文件名拼接到父目录。拒绝空名称、路径分隔符和特殊路径组件。
pub fn named_path(parent: &Path, name: &str) -> io::Result<PathBuf> {
    let mut components = Path::new(name).components();
    if name.contains(['/', '\0'])
        || name.trim().is_empty()
        || !matches!(components.next(), Some(Component::Normal(_)))
        || components.next().is_some()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "请输入有效的文件名",
        ));
    }
    Ok(parent.join(name))
}

/// 创建空文件或空目录。如果目标已存在，返回 `AlreadyExists`。
pub fn create(path: &Path, kind: CreateKind) -> io::Result<()> {
    match kind {
        CreateKind::Document => fs::File::create_new(path).map(drop),
        CreateKind::Directory => fs::create_dir(path),
    }
}

/// 重命名且拒绝覆盖已有目标。源路径与目标路径相同时直接成功。
pub fn rename(source: &Path, target: &Path) -> io::Result<()> {
    if source == target {
        return Ok(());
    }
    rename_without_replace(source, target)
}

#[cfg(target_os = "linux")]
fn rename_without_replace(source: &Path, target: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};

    renameat_with(CWD, source, CWD, target, RenameFlags::NOREPLACE).map_err(Into::into)
}

#[cfg(not(target_os = "linux"))]
fn rename_without_replace(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

/// 将源项目传输到指定目录并返回实际目标。跳过同目录复制时返回空目标。
pub fn transfer(
    source: &Path,
    directory: &Path,
    mode: TransferMode,
    duplicate_on_same_directory_paste: bool,
) -> io::Result<Option<PathBuf>> {
    let name = source.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    transfer_named(
        source,
        directory,
        name,
        mode,
        duplicate_on_same_directory_paste,
    )
}

/// 一个移动项目在总进度中的区间。
#[derive(Clone, Copy)]
pub(crate) struct MoveProgress<'a> {
    control: &'a JobControl,
    offset: u64,
}

impl<'a> MoveProgress<'a> {
    const UNITS_PER_ITEM: u64 = 1_000;

    pub(crate) fn prepare(control: &JobControl, count: usize) {
        control.set_total((count as u64).saturating_mul(Self::UNITS_PER_ITEM));
    }

    pub(crate) fn new(control: &'a JobControl, index: usize) -> Self {
        Self {
            control,
            offset: (index as u64).saturating_mul(Self::UNITS_PER_ITEM),
        }
    }

    pub(crate) fn finish(self) {
        self.control
            .set_completed(self.offset.saturating_add(Self::UNITS_PER_ITEM));
    }

    fn check_cancelled(self) -> io::Result<()> {
        if self.control.is_cancelled() {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    }

    #[cfg(target_os = "linux")]
    fn copied(self, bytes: u64, total: u64) {
        if total != 0 {
            let units = (u128::from(bytes) * u128::from(Self::UNITS_PER_ITEM) / u128::from(total))
                .min(u128::from(Self::UNITS_PER_ITEM - 1));
            let units = u64::try_from(units).unwrap_or(Self::UNITS_PER_ITEM - 1);
            self.control
                .set_completed(self.offset.saturating_add(units));
        }
    }
}

pub(crate) fn transfer_named(
    source: &Path,
    directory: &Path,
    name: &OsStr,
    mode: TransferMode,
    duplicate_on_same_directory_paste: bool,
) -> io::Result<Option<PathBuf>> {
    transfer_with_progress(
        source,
        directory,
        name,
        mode,
        duplicate_on_same_directory_paste,
        None,
    )
}

pub(crate) fn transfer_with_progress(
    source: &Path,
    directory: &Path,
    name: &OsStr,
    mode: TransferMode,
    duplicate_on_same_directory_paste: bool,
    progress: Option<MoveProgress<'_>>,
) -> io::Result<Option<PathBuf>> {
    if Path::new(name).file_name() != Some(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let resolved_directory = directory.canonicalize()?;
    let metadata = fs::symlink_metadata(source)?;
    if metadata.is_dir() && resolved_directory.starts_with(source.canonicalize()?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "不能将目录放入自身或子目录",
        ));
    }
    let source_parent = source
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let same_directory = source_parent.canonicalize()? == resolved_directory;
    let target = resolved_directory.join(name);
    if mode == TransferMode::Move {
        if let Some(progress) = progress {
            progress.check_cancelled()?;
        }
        if same_directory {
            return Ok(Some(directory.join(name)));
        }
        match rename_without_replace(source, &target) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::CrossesDevices
                        | io::ErrorKind::Unsupported
                        | io::ErrorKind::InvalidInput
                ) && let Some(progress) = progress =>
            {
                return move_by_copying(source, directory, name, progress).map(Some);
            }
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
                run(Command::new("mv")
                    .args(["-T", "--update=none-fail", "--"])
                    .arg(source)
                    .arg(target))?;
            }
            Err(error) => return Err(error),
        }
        return Ok(Some(directory.join(name)));
    }
    if same_directory && !duplicate_on_same_directory_paste {
        return Ok(None);
    }
    if !same_directory {
        match target.symlink_metadata() {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    // 复制到临时目录，成功后再发布，失败不会留下半份目标文件。
    let staging = tempfile::Builder::new()
        .prefix(".ktfm-copy-")
        .tempdir_in(&resolved_directory)?;
    let staged = staging.path().join(name);
    run(Command::new("cp")
        .args(["-a", "-T", "--"])
        .arg(source)
        .arg(&staged))?;
    if !same_directory {
        rename_without_replace(&staged, &target)?;
        return Ok(Some(directory.join(name)));
    }

    // 同名检查和发布合为一次操作，并发粘贴时也不会覆盖现有项目。
    let name_limit = filename_limit(&resolved_directory);
    let mut index = 1;
    loop {
        let candidate = duplicate_name(name, metadata.is_dir(), index, name_limit);
        match rename_without_replace(&staged, &resolved_directory.join(&candidate)) {
            Ok(()) => return Ok(Some(directory.join(candidate))),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => index += 1,
            Err(error) => return Err(error),
        }
    }
}

#[cfg(target_os = "linux")]
fn snapshot_move_source(
    root: &Path,
    cancelled: impl Fn() -> bool,
) -> io::Result<(std::collections::HashMap<PathBuf, vfs::FileIdentity>, u64)> {
    let mut pending = vec![root.to_owned()];
    let mut entries = std::collections::HashMap::new();
    let mut total = 0u64;
    while let Some(path) = pending.pop() {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let metadata = path.symlink_metadata()?;
        if metadata.is_dir() {
            for child in fs::read_dir(&path)? {
                if cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                pending.push(child?.path());
            }
        } else if metadata.is_file() {
            total = total.saturating_add(metadata.len());
        }
        let identity = vfs::FileIdentity::read(&path)?;
        entries.insert(path, identity);
    }
    Ok((entries, total))
}

#[cfg(target_os = "linux")]
fn move_by_copying(
    source: &Path,
    destination: &Path,
    name: &OsStr,
    progress: MoveProgress<'_>,
) -> io::Result<PathBuf> {
    use std::process::Stdio;
    use std::thread;
    use std::time::Duration;

    use vfs::OutputDirectory;

    let source = std::path::absolute(source)?;
    sys::trash::ensure_removable_payload(&source)?;
    match destination.join(name).symlink_metadata() {
        Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let (original, size) = snapshot_move_source(&source, || progress.control.is_cancelled())?;
    progress.check_cancelled()?;
    let destination = OutputDirectory::open(destination)?;
    let staging = destination.temporary(".ktfm-move-")?;
    let staged = staging.path().join("output");
    let mut stderr = tempfile::tempfile()?;
    let mut child = Command::new("cp")
        .current_dir(staging.path())
        .args(["-a", "-T", "--"])
        .arg(&source)
        .arg("output")
        .stderr(Stdio::from(stderr.try_clone()?))
        .spawn()?;
    let process_io = PathBuf::from(format!("/proc/{}/io", child.id()));
    let status = loop {
        if let Err(cancelled) = progress.check_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {}
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
        if let Ok(output) = fs::read_to_string(&process_io)
            && let Some(bytes) = output.lines().find_map(|line| line.strip_prefix("wchar: "))
            && let Ok(bytes) = bytes.parse()
        {
            progress.copied(bytes, size);
        }
        thread::sleep(Duration::from_millis(40));
    };
    if !status.success() {
        use std::io::{Read, Seek, SeekFrom};
        stderr.seek(SeekFrom::Start(0))?;
        let mut detail = Vec::new();
        stderr.take(64 * 1024).read_to_end(&mut detail)?;
        return Err(io::Error::other(
            String::from_utf8_lossy(&detail).trim().to_owned(),
        ));
    }

    // 发布之前始终保留源项目，取消只会清理临时副本。
    progress.check_cancelled()?;
    if snapshot_move_source(&source, || progress.control.is_cancelled())?.0 != original {
        return Err(io::Error::other("源项目或其内容在移动期间发生变化"));
    }
    progress.check_cancelled()?;
    let target = destination.publish_exact(&staged, name)?;
    // 发布后完成源清理，即使此时取消也保留完整目标项目。
    let remove_source = || {
        if snapshot_move_source(&source, || false)?.0 != original {
            return Err(io::Error::other("源项目或其内容已变化"));
        }
        sys::trash::delete_permanently(&source)
    };
    remove_source().map_err(|error| {
        io::Error::other(format!(
            "已复制到 {}，无法移除源项目：{error}",
            target.display()
        ))
    })?;
    Ok(target)
}

#[cfg(not(target_os = "linux"))]
fn move_by_copying(_: &Path, _: &Path, _: &OsStr, _: MoveProgress<'_>) -> io::Result<PathBuf> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "linux")]
fn filename_limit(directory: &Path) -> usize {
    rustix::fs::statfs(directory)
        .ok()
        .and_then(|info| usize::try_from(info.f_namelen).ok())
        .filter(|&limit| limit != 0)
        .unwrap_or(usize::MAX)
}

#[cfg(not(target_os = "linux"))]
fn filename_limit(_: &Path) -> usize {
    usize::MAX
}

fn duplicate_name(name: &OsStr, is_directory: bool, index: u64, name_limit: usize) -> OsString {
    let suffix = if index == 1 {
        "（副本）".to_owned()
    } else {
        format!("（副本 {index}）")
    };
    let path = Path::new(name);
    let extension = path
        .extension()
        .filter(|extension| !is_directory && suffix.len() + extension.len() + 1 < name_limit);
    let stem = extension.and_then(|_| path.file_stem()).unwrap_or(name);
    let ending_len = suffix.len() + extension.map_or(0, |extension| extension.len() + 1);
    let mut candidate = shorten_stem(stem, name_limit.saturating_sub(ending_len));
    candidate.push(suffix);
    if let Some(extension) = extension {
        candidate.push(".");
        candidate.push(extension);
    }
    candidate
}

fn shorten_stem(stem: &OsStr, limit: usize) -> OsString {
    if stem.len() <= limit {
        return stem.to_os_string();
    }
    if let Some(text) = stem.to_str() {
        return text[..text.floor_char_boundary(limit)].into();
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::{OsStrExt, OsStringExt};
        OsString::from_vec(stem.as_bytes()[..limit].to_vec())
    }
    #[cfg(not(unix))]
    stem.to_os_string()
}

fn run(command: &mut Command) -> io::Result<()> {
    let output = command.output()?;
    if output.status.success() {
        Ok(())
    } else {
        let error = String::from_utf8_lossy(&output.stderr);
        Err(io::Error::other(format!(
            "{}：{}",
            output.status,
            error.trim()
        )))
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn staged_moves_preserve_contents_and_refuse_to_replace_targets() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let destination = root.path().join("destination");
        fs::create_dir(&destination)?;
        let source = root.path().join("source");
        fs::create_dir(&source)?;
        fs::write(source.join("payload"), "要移动的内容")?;
        std::os::unix::fs::symlink("payload", source.join("link"))?;
        let existing = destination.join("existing");
        fs::write(&existing, "已有内容")?;
        let control = JobControl::default();
        let progress = MoveProgress::new(&control, 0);
        assert_eq!(
            move_by_copying(&source, &destination, OsStr::new("existing"), progress)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_to_string(existing)?, "已有内容");
        let moved = move_by_copying(&source, &destination, OsStr::new("moved"), progress)?;
        assert!(!source.exists());
        assert_eq!(fs::read_to_string(moved.join("payload"))?, "要移动的内容");
        assert_eq!(fs::read_link(moved.join("link"))?, Path::new("payload"));
        assert_eq!(fs::read_dir(destination)?.count(), 2);
        Ok(())
    }

    #[test]
    fn in_place_copy_with_a_long_utf8_name_fits_the_directory_limit() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let limit = filename_limit(root.path()).min(255);
        let stem = "文".repeat((limit - 4) / "文".len());
        let source = root.path().join(format!("{stem}.txt"));
        fs::write(&source, b"original")?;
        let copied = transfer(&source, root.path(), TransferMode::Copy, true)?.unwrap();
        let name = copied.file_name().and_then(OsStr::to_str).unwrap();
        assert!(name.ends_with("（副本）.txt"));
        assert!(name.len() <= limit);
        assert_eq!(fs::read(copied)?, b"original");
        assert_eq!(fs::read(source)?, b"original");
        Ok(())
    }

    #[test]
    fn concurrent_in_place_copies_publish_distinct_names() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("note.txt");
        let alias = root.path().join("alias");
        fs::write(&source, b"original")?;
        std::os::unix::fs::symlink(root.path(), &alias)?;
        let (first, second) = std::thread::scope(|scope| {
            let first = scope.spawn(|| transfer(&source, root.path(), TransferMode::Copy, true));
            let second = scope.spawn(|| transfer(&source, &alias, TransferMode::Copy, true));
            (first.join().unwrap(), second.join().unwrap())
        });
        let mut names = [first?.unwrap(), second?.unwrap()]
            .map(|path| path.file_name().unwrap().to_os_string());
        names.sort();
        assert_eq!(names, ["note（副本 2）.txt", "note（副本）.txt"]);
        assert_eq!(fs::read(&source)?, b"original");
        assert_eq!(fs::read(root.path().join(&names[0]))?, b"original");
        assert_eq!(fs::read(root.path().join(&names[1]))?, b"original");
        Ok(())
    }

    #[test]
    fn creates_empty_documents_without_overwriting_existing_entries() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("document.txt");
        create(&path, CreateKind::Document)?;
        assert_eq!(fs::metadata(&path)?.len(), 0);
        fs::write(&path, b"original")?;
        assert_eq!(
            create(&path, CreateKind::Document).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read(&path)?, b"original");

        let link = root.path().join("link");
        let missing = root.path().join("missing");
        std::os::unix::fs::symlink(&missing, &link)?;
        assert_eq!(
            create(&link, CreateKind::Document).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        assert!(!missing.exists());
        Ok(())
    }

    #[test]
    fn preserves_conflicts_and_rejects_recursive_copy() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("source");
        let destination = root.path().join("destination");
        fs::create_dir_all(source.join("child"))?;
        fs::create_dir(&destination)?;
        fs::write(source.join("file"), b"original")?;
        assert!(named_path(root.path(), "../other").is_err());
        assert!(named_path(root.path(), "source/").is_err());
        assert!(transfer(&source, &source.join("child"), TransferMode::Copy, true).is_err());
        transfer(&source, &destination, TransferMode::Copy, false)?;
        assert_eq!(fs::read(destination.join("source/file"))?, b"original");
        assert_eq!(
            transfer(&source, &destination, TransferMode::Copy, false)
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(
            rename(&source, &destination).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        Ok(())
    }

    #[test]
    fn moves_symlinks_without_following_them() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let source = root.path().join("link");
        let dest = root.path().join("dest");
        fs::create_dir(&dest)?;
        std::os::unix::fs::symlink("missing", &source)?;
        transfer(&source, &dest, TransferMode::Move, true)?;
        assert!(source.symlink_metadata().is_err());
        assert_eq!(fs::read_link(dest.join("link"))?, Path::new("missing"));
        Ok(())
    }
}
