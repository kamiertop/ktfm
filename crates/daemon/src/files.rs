//! 在后台执行本地文件操作，目标同名时保留原有文件。
mod error;
pub use error::FileError;
mod local_edit;
pub use local_edit::LocalEdit;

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
            FileError::InvalidName,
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
    transfer_with_progress(
        source,
        directory,
        name,
        TransferAction::new(mode, duplicate_on_same_directory_paste),
        TransferProgress::new(&JobControl::default(), 0),
        |_| {},
    )
}

/// 一个传输或撤销项目在总进度中的区间。
#[derive(Clone, Copy)]
pub(crate) struct TransferProgress<'a> {
    control: &'a JobControl,
    offset: u64,
    pub(crate) estimate: Option<TransferEstimate>,
}

impl<'a> TransferProgress<'a> {
    const UNITS_PER_ITEM: u64 = 1_000;

    pub(crate) fn prepare(control: &JobControl, count: usize) {
        control.set_total((count as u64).saturating_mul(Self::UNITS_PER_ITEM));
    }

    pub(crate) fn new(control: &'a JobControl, index: usize) -> Self {
        Self {
            control,
            estimate: None,
            offset: (index as u64).saturating_mul(Self::UNITS_PER_ITEM),
        }
    }

    pub(crate) fn finish(self) {
        self.control
            .set_completed(self.offset.saturating_add(Self::UNITS_PER_ITEM));
    }

    pub(crate) fn check_cancelled(self) -> io::Result<()> {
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

/// 普通粘贴仅在同目录按设置生成副本，冲突选择“保留两者”则始终生成副本。
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TransferAction {
    Move,
    Copy { duplicate_in_place: bool },
    KeepBoth,
    Fill(vfs::FileIdentity, vfs::FileIdentity),
}

impl TransferAction {
    pub(crate) fn new(mode: TransferMode, duplicate_in_place: bool) -> Self {
        match mode {
            TransferMode::Move => Self::Move,
            TransferMode::Copy => Self::Copy { duplicate_in_place },
        }
    }
}

pub(crate) fn transfer_with_progress(
    source: &Path,
    directory: &Path,
    name: &OsStr,
    action: TransferAction,
    progress: TransferProgress<'_>,
    mut before_publish: impl FnMut(&Path),
) -> io::Result<Option<PathBuf>> {
    if Path::new(name).file_name() != Some(name) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let resolved_directory = directory.canonicalize()?;
    let metadata = fs::symlink_metadata(source)?;
    if let TransferAction::Fill(expected, destination) = action
        && (!metadata.is_file()
            || vfs::FileIdentity::from_metadata(&metadata)? != expected
            || !destination.same_inode(vfs::FileIdentity::read(&resolved_directory)?))
    {
        return Err(io::Error::other(FileError::CompareChanged));
    }
    if metadata.is_dir() && resolved_directory.starts_with(source.canonicalize()?) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            FileError::RecursiveMove,
        ));
    }
    let source_parent = source
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let same_directory = source_parent.canonicalize()? == resolved_directory;
    let target = resolved_directory.join(name);
    progress.check_cancelled()?;
    if action == TransferAction::Move {
        if same_directory {
            return Ok(Some(directory.join(name)));
        }
        before_publish(source);
        progress.check_cancelled()?;
        match rename_without_replace(source, &target) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::CrossesDevices
                        | io::ErrorKind::Unsupported
                        | io::ErrorKind::InvalidInput
                ) =>
            {
                return move_by_copying(source, directory, name, progress, before_publish)
                    .map(Some);
            }
            Err(error) => return Err(error),
        }
        return Ok(Some(directory.join(name)));
    }
    let unique = match action {
        TransferAction::Copy {
            duplicate_in_place: false,
        } if same_directory => return Ok(None),
        TransferAction::Fill(..) => false,
        TransferAction::KeepBoth => true,
        _ => same_directory,
    };
    if !unique {
        match target.symlink_metadata() {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    let published = copy_payload(
        source,
        &resolved_directory,
        name,
        &metadata,
        if unique {
            TransferAction::KeepBoth
        } else {
            action
        },
        progress,
        before_publish,
    )?;
    Ok(Some(directory.join(published)))
}

fn copy_payload(
    source: &Path,
    directory: &Path,
    name: &OsStr,
    metadata: &fs::Metadata,
    action: TransferAction,
    progress: TransferProgress<'_>,
    mut before_publish: impl FnMut(&Path),
) -> io::Result<OsString> {
    let estimate = match progress.estimate {
        Some(estimate) => estimate,
        None if matches!(action, TransferAction::Fill(..)) => {
            #[cfg(unix)]
            use std::os::unix::fs::MetadataExt as _;
            TransferEstimate {
                logical_bytes: metadata.len(),
                #[cfg(unix)]
                allocated_bytes: metadata.blocks().saturating_mul(512),
                ..TransferEstimate::default()
            }
        }
        None => progress
            .control
            .estimating(|| estimate_copy(source, progress.control))?,
    };
    let size = estimate.logical_bytes;
    #[cfg(target_os = "linux")]
    vfs::check_space(directory, estimate.allocated_bytes)?;
    // 复制到临时目录，成功后再发布，失败不会留下半份目标文件。
    let staging = tempfile::Builder::new()
        .prefix(".ktfm-copy-")
        .tempdir_in(directory)?;
    let staged = staging.path().join(name);
    let mut command = Command::new("cp");
    // 补齐仅允许普通文件，即使预检后路径被换成目录也不递归。
    if matches!(action, TransferAction::Fill(..)) {
        command.args(["-P", "--preserve=all"]);
    } else {
        command.arg("-a");
    }
    command.args(["-T", "--"]).arg(source).arg(&staged);
    run_copy_process(&mut command, progress, size)?;
    before_publish(&staged);
    if let TransferAction::Fill(expected, destination) = action
        && (!fs::symlink_metadata(&staged)?.is_file()
            || vfs::FileIdentity::read(source)? != expected
            || !destination.same_inode(vfs::FileIdentity::read(directory)?))
    {
        return Err(io::Error::other(FileError::CopyChanged));
    }
    progress.check_cancelled()?;
    if action != TransferAction::KeepBoth {
        rename_without_replace(&staged, &directory.join(name))?;
        return Ok(name.to_owned());
    }

    // 同名检查和发布合为一次操作，并发粘贴时也不会覆盖现有项目。
    let name_limit = filename_limit(directory);
    let mut index = 1;
    loop {
        progress.check_cancelled()?;
        let candidate = duplicate_name(name, metadata.is_dir(), index, name_limit);
        match rename_without_replace(&staged, &directory.join(&candidate)) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => index += 1,
            Err(error) => return Err(error),
        }
    }
}

#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct TransferEstimate {
    logical_bytes: u64,
    pub(crate) allocated_bytes: u64,
    files: u64,
    directories: u64,
}

pub(crate) fn estimate_copy(root: &Path, control: &JobControl) -> io::Result<TransferEstimate> {
    scan_source(root, || control.is_cancelled(), |_| Ok(()))
}

// 同一次 cp -a 保留硬链接；不同源项目分别启动 cp，各自计算空间。
fn scan_source(
    root: &Path,
    cancelled: impl Fn() -> bool,
    mut visit: impl FnMut(&Path) -> io::Result<()>,
) -> io::Result<TransferEstimate> {
    #[cfg(unix)]
    use std::os::unix::fs::MetadataExt as _;
    #[cfg(unix)]
    let mut links = std::collections::HashSet::new();
    let mut pending = vec![root.to_owned()];
    let mut estimate = TransferEstimate::default();
    while let Some(path) = pending.pop() {
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let metadata = path.symlink_metadata()?;
        visit(&path)?;
        if metadata.is_dir() {
            estimate.directories += 1;
            for child in fs::read_dir(&path)? {
                if cancelled() {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                pending.push(child?.path());
            }
        } else {
            estimate.files += 1;
            estimate.logical_bytes = estimate.logical_bytes.saturating_add(metadata.len());
            #[cfg(unix)]
            if metadata.nlink() > 1 && !links.insert((metadata.dev(), metadata.ino())) {
                continue;
            }
        }
        #[cfg(unix)]
        let bytes = metadata.blocks().saturating_mul(512);
        #[cfg(not(unix))]
        let bytes = metadata.len();
        estimate.allocated_bytes = estimate.allocated_bytes.saturating_add(bytes);
    }
    Ok(estimate)
}

#[cfg(target_os = "linux")]
fn snapshot_move_source(
    root: &Path,
    cancelled: impl Fn() -> bool,
) -> io::Result<(
    std::collections::HashMap<PathBuf, vfs::FileIdentity>,
    TransferEstimate,
)> {
    let mut entries = std::collections::HashMap::new();
    let total = scan_source(root, cancelled, |path| {
        entries.insert(path.to_owned(), vfs::FileIdentity::read(path)?);
        Ok(())
    })?;
    Ok((entries, total))
}

#[cfg(target_os = "linux")]
fn move_by_copying(
    source: &Path,
    destination: &Path,
    name: &OsStr,
    progress: TransferProgress<'_>,
    mut before_publish: impl FnMut(&Path),
) -> io::Result<PathBuf> {
    use vfs::OutputDirectory;

    let source = std::path::absolute(source)?;
    sys::trash::ensure_removable_payload(&source)?;
    match destination.join(name).symlink_metadata() {
        Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let (original, estimate) = progress
        .control
        .estimating(|| snapshot_move_source(&source, || progress.control.is_cancelled()))?;
    let size = estimate.logical_bytes;
    progress.check_cancelled()?;
    vfs::check_space(destination, estimate.allocated_bytes)?;
    let destination = OutputDirectory::open(destination)?;
    let staging = destination.temporary(".ktfm-move-")?;
    let staged = staging.path().join("output");
    run_copy_process(
        Command::new("cp")
            .current_dir(staging.path())
            .args(["-a", "-T", "--"])
            .arg(&source)
            .arg("output"),
        progress,
        size,
    )?;

    // 发布之前始终保留源项目，取消只会清理临时副本。
    progress.check_cancelled()?;
    if snapshot_move_source(&source, || progress.control.is_cancelled())?.0 != original {
        return Err(io::Error::other(FileError::MoveChanged));
    }
    progress.check_cancelled()?;
    before_publish(&staged);
    progress.check_cancelled()?;
    let target = destination.publish_exact(&staged, name)?;
    // 发布后完成源清理，即使此时取消也保留完整目标项目。
    let remove_source = || {
        if snapshot_move_source(&source, || false)?.0 != original {
            return Err(io::Error::other(FileError::ContentChanged));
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
fn move_by_copying(
    _: &Path,
    _: &Path,
    _: &OsStr,
    _: TransferProgress<'_>,
    _: impl FnMut(&Path),
) -> io::Result<PathBuf> {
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

fn run_copy_process(
    command: &mut Command,
    progress: TransferProgress<'_>,
    size: u64,
) -> io::Result<()> {
    use std::process::Stdio;
    use std::thread;
    use std::time::Duration;

    progress.check_cancelled()?;
    #[cfg(not(target_os = "linux"))]
    let _ = size;
    let mut stderr = tempfile::tempfile()?;
    let mut child = command.stderr(Stdio::from(stderr.try_clone()?)).spawn()?;
    #[cfg(target_os = "linux")]
    let process_io = PathBuf::from(format!("/proc/{}/io", child.id()));
    // 短任务尽快收尾，长任务再降低轮询频率。
    let mut reported = 0_u64;
    let mut poll_interval = Duration::from_millis(4);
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
        #[cfg(target_os = "linux")]
        if let Ok(output) = fs::read_to_string(&process_io)
            && let Some(bytes) = output.lines().find_map(|line| line.strip_prefix("wchar: "))
            && let Ok(bytes) = bytes.parse()
        {
            let current = u64::min(bytes, size);
            progress
                .control
                .add_copied(current.saturating_sub(reported));
            reported = reported.max(current);
            progress.copied(bytes, size);
        }
        thread::sleep(poll_interval);
        poll_interval = Duration::from_millis(40);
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

    progress.control.add_copied(size.saturating_sub(reported));
    progress.check_cancelled()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn cancelling_before_publish_discards_the_staged_copy() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        let original = root.path().join("original");
        let destination = root.path().join("destination");
        fs::create_dir(&destination)?;
        fs::write(&original, "完整内容")?;
        let control = JobControl::default();
        let error = transfer_with_progress(
            &original,
            &destination,
            OsStr::new("original"),
            TransferAction::Copy {
                duplicate_in_place: false,
            },
            TransferProgress::new(&control, 0),
            |staged| {
                assert!(staged.is_file());
                control.cancel();
            },
        )
        .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        assert_eq!(fs::read_dir(&destination)?.count(), 0);
        assert_eq!(fs::read_to_string(&original)?, "完整内容");
        Ok(())
    }

    #[test]
    fn cancellation_stops_an_in_flight_copy_process() -> io::Result<()> {
        use std::thread;
        use std::time::{Duration, Instant};

        let root = tempfile::tempdir()?;
        let started = root.path().join("started");
        let control = JobControl::default();
        thread::scope(|scope| {
            scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(3);
                while !started.exists() && Instant::now() < deadline {
                    thread::sleep(Duration::from_millis(4));
                }
                control.cancel();
            });
            let error = run_copy_process(
                Command::new("sh")
                    .args(["-c", "touch \"$1\"; exec sleep 8", "sh"])
                    .arg(&started),
                TransferProgress::new(&control, 0),
                0,
            )
            .unwrap_err();
            assert!(started.is_file());
            assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        });
        Ok(())
    }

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
        let progress = TransferProgress::new(&control, 0);
        assert_eq!(
            move_by_copying(
                &source,
                &destination,
                OsStr::new("existing"),
                progress,
                |_| {}
            )
            .unwrap_err()
            .kind(),
            io::ErrorKind::AlreadyExists
        );
        assert_eq!(fs::read_to_string(existing)?, "已有内容");
        let moved = move_by_copying(&source, &destination, OsStr::new("moved"), progress, |_| {})?;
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

#[cfg(all(test, unix))]
mod estimate_tests {
    use super::*;
    use std::os::unix::fs::MetadataExt as _;
    #[test]
    fn sparse_hard_links_and_cancellation() -> io::Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("sparse");
        fs::write(&file, b"test")?;
        fs::File::options()
            .write(true)
            .open(&file)?
            .set_len(1 << 30)?;
        fs::hard_link(&file, dir.path().join("alias"))?;
        let control = JobControl::default();
        let estimate = estimate_copy(dir.path(), &control)?;
        assert_eq!((estimate.files, estimate.directories), (2, 1));
        assert_eq!(estimate.logical_bytes, 2 << 30);
        assert_eq!(
            estimate.allocated_bytes,
            (dir.path().metadata()?.blocks() + file.metadata()?.blocks()) * 512
        );
        control.cancel();
        assert_eq!(
            estimate_copy(dir.path(), &control).unwrap_err().kind(),
            io::ErrorKind::Interrupted
        );
        Ok(())
    }
}
