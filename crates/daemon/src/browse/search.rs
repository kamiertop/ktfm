use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{RecvTimeoutError, sync_channel};
use std::time::{Duration, Instant};
use std::{io, thread};

use ignore::{DirEntry, WalkBuilder, WalkState};
use vfs::{Directory, EntryKind, PathEntryReader};

use super::{ContentFilter, ContentLine, NameMatcher, Previews};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct Hit {
    pub lines: Vec<ContentLine>,
    pub incomplete: bool,
}

const SEARCH_THREADS: usize = 4;
const BATCH_SIZE: usize = 256;
const BATCH_INTERVAL: Duration = Duration::from_millis(50);

/// 递归匹配文件名。回调返回 false 时停止搜索。
/// 子目录读取失败计入结果，根目录读取失败直接返回错误。
pub fn search_directory(
    root: &Path,
    matcher: &NameMatcher,
    show_hidden: bool,
    cancelled: &AtomicBool,
    mut publish: impl FnMut(Directory) -> bool,
) -> io::Result<()> {
    walk_matches(
        root,
        show_hidden,
        cancelled,
        &ContentFilter::default(),
        || {
            let matcher = matcher.clone();
            move |entry| Ok(matcher.matches(entry.file_name()).then(Hit::default))
        },
        |batch, _| publish(batch),
    )
}

/// 每个遍历线程独享匹配器和读取缓冲区，命中路径共用分批发布流程。
pub(super) fn walk_matches<F>(
    root: &Path,
    show_hidden: bool,
    cancelled: &AtomicBool,
    filter: &ContentFilter,
    worker: impl Fn() -> F + Sync,
    mut publish: impl FnMut(Directory, Previews) -> bool,
) -> io::Result<()>
where
    F: FnMut(&DirEntry) -> io::Result<Option<Hit>> + Send,
{
    if cancelled.load(Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    if !root.metadata()?.is_dir() {
        return Err(io::ErrorKind::NotADirectory.into());
    }
    let excluded = filter.excluded.clone();
    let walk = WalkBuilder::new(root)
        .standard_filters(false)
        .hidden(!show_hidden)
        .git_ignore(filter.git_ignore)
        .require_git(false)
        .filter_entry(move |entry| {
            entry.depth() == 0
                || !entry.file_type().is_some_and(|ty| ty.is_dir())
                || !excluded
                    .iter()
                    .any(|name| entry.file_name() == name.as_str())
        })
        .follow_links(false)
        .skip_stdout(false)
        .threads(SEARCH_THREADS)
        .build_parallel();

    thread::scope(|scope| {
        let (send, receive) = sync_channel(BATCH_SIZE);
        let worker = &worker;
        scope.spawn(move || {
            walk.run(|| {
                let send = &send;
                let mut matches = worker();
                Box::new(move |result| {
                    if cancelled.load(Relaxed) {
                        return WalkState::Quit;
                    }
                    let hit = match result {
                        Ok(entry) if entry.depth() == 0 => return WalkState::Continue,
                        Ok(entry) => match matches(&entry) {
                            Ok(Some(lines)) => Ok((entry.into_path(), lines)),
                            Ok(None) => return WalkState::Continue,
                            Err(error) => Err(ignore::Error::Io(error)),
                        },
                        Err(error) => Err(error),
                    };
                    if send.send(hit).is_ok() {
                        WalkState::Continue
                    } else {
                        WalkState::Quit
                    }
                })
            });
        });

        let mut paths = Vec::with_capacity(BATCH_SIZE);
        let mut metadata = PathEntryReader::default();
        let mut read_errors = 0;
        let mut deadline: Option<Instant> = None;
        loop {
            if cancelled.load(Relaxed) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let result = match deadline {
                Some(deadline) => {
                    receive.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                }
                None => receive.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let finished = matches!(result, Err(RecvTimeoutError::Disconnected));
            let flush =
                result.is_err() || deadline.is_some_and(|deadline| Instant::now() >= deadline);
            match result {
                Ok(Ok(path)) => paths.push(path),
                Ok(Err(error)) if error.depth() == Some(0) => {
                    let message = error.to_string();
                    return Err(error
                        .into_io_error()
                        .unwrap_or_else(|| io::Error::other(message)));
                }
                Ok(Err(_)) => read_errors += 1,
                Err(_) => {}
            }
            if paths.len() == BATCH_SIZE || flush {
                if !paths.is_empty() || read_errors != 0 {
                    let mut batch = Directory {
                        entries: Vec::with_capacity(paths.len()),
                        read_errors: std::mem::take(&mut read_errors),
                    };
                    let mut previews = HashMap::new();
                    for (path, Hit { lines, incomplete }) in paths.drain(..) {
                        batch.read_errors += usize::from(incomplete);
                        if cancelled.load(Relaxed) {
                            return Err(io::ErrorKind::Interrupted.into());
                        }
                        let entry = metadata.read(path);
                        if entry.kind == EntryKind::Missing {
                            batch.read_errors += 1;
                        } else {
                            if !lines.is_empty() {
                                previews.insert(entry.path.clone(), lines);
                            }
                            batch.entries.push(entry);
                        }
                    }
                    if !publish(batch, previews) {
                        return Err(io::ErrorKind::Interrupted.into());
                    }
                }
                deadline = None;
            } else if deadline.is_none() {
                deadline = Some(Instant::now() + BATCH_INTERVAL);
            }
            if finished {
                break;
            }
        }
        if cancelled.load(Relaxed) {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            Ok(())
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    #[test]
    fn finds_nested_names_and_obeys_hidden_setting() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        for path in [
            "Photo.txt",
            "album/2026/照片PHOTO.jpg",
            "album/.photo.raw",
            ".private/album/photo.jpg",
            "unrelated.txt",
        ] {
            let path = root.path().join(path);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, [])?;
        }
        fs::write(root.path().join(".gitignore"), "album/\n")?;
        fs::write(root.path().join(".ignore"), "Photo.txt\n")?;

        let search = |show_hidden| {
            let mut paths = Vec::new();
            search_directory(
                root.path(),
                &NameMatcher::new("photo", false, false).unwrap(),
                show_hidden,
                &AtomicBool::new(false),
                |batch| {
                    assert_eq!(batch.read_errors, 0);
                    paths.extend(
                        batch
                            .entries
                            .into_iter()
                            .map(|entry| entry.path.strip_prefix(root.path()).unwrap().to_owned()),
                    );
                    true
                },
            )?;
            paths.sort_unstable();
            Ok::<_, io::Error>(paths)
        };
        assert_eq!(
            search(false)?,
            ["Photo.txt", "album/2026/照片PHOTO.jpg"].map(PathBuf::from)
        );
        assert_eq!(
            search(true)?,
            [
                ".private/album/photo.jpg",
                "Photo.txt",
                "album/.photo.raw",
                "album/2026/照片PHOTO.jpg"
            ]
            .map(PathBuf::from)
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn searches_an_opened_directory_link_without_following_nested_links() -> io::Result<()> {
        use std::os::unix::fs::symlink;
        use vfs::EntryKind;

        let temp = tempfile::tempdir()?;
        let target = temp.path().join("target");
        let root = temp.path().join("alias");
        fs::create_dir(&target)?;
        fs::write(target.join("match.txt"), [])?;
        symlink(&target, &root)?;
        symlink(&target, target.join("match-loop"))?;

        let mut found = Vec::new();
        search_directory(
            &root,
            &NameMatcher::new("match", false, false).unwrap(),
            false,
            &AtomicBool::new(false),
            |batch| {
                assert_eq!(batch.read_errors, 0);
                found.extend(
                    batch
                        .entries
                        .into_iter()
                        .map(|entry| (entry.path, entry.kind)),
                );
                true
            },
        )?;
        found.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            found,
            [
                (root.join("match-loop"), EntryKind::Symlink),
                (root.join("match.txt"), EntryKind::File)
            ]
        );
        Ok(())
    }

    #[test]
    fn stops_when_result_consumer_closes() -> io::Result<()> {
        let root = tempfile::tempdir()?;
        for index in 0..BATCH_SIZE * 4 {
            fs::write(root.path().join(format!("match-{index}")), [])?;
        }
        let mut batches = 0;
        let error = search_directory(
            root.path(),
            &NameMatcher::new("match", false, false).unwrap(),
            false,
            &AtomicBool::new(false),
            |batch| {
                assert_ne!(batch.entries, [] as [vfs::Entry; 0]);
                batches += 1;
                false
            },
        )
        .unwrap_err();
        assert_eq!(batches, 1);
        assert_eq!(error.kind(), io::ErrorKind::Interrupted);
        Ok(())
    }
}
