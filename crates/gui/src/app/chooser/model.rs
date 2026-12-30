use super::FileFilter;
use settings::config::{bookmark::BookmarkKind, workspace::Workspace};
use std::sync::atomic::{AtomicBool, Ordering};
use vfs::{Entry, FileIdentity};

use globset::Glob;
use std::{
    collections::HashSet,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub enum Mode {
    Open { directory: bool, multiple: bool },
    Save(PathBuf),
    Batch(Vec<PathBuf>),
}

impl Mode {
    pub fn folders(&self) -> bool {
        matches!(
            self,
            Self::Open {
                directory: true,
                ..
            } | Self::Batch(_)
        )
    }
    pub fn multiple(&self) -> bool {
        matches!(self, Self::Open { multiple: true, .. })
    }
    pub fn label(&self) -> &'static str {
        match self {
            Self::Open {
                directory: true, ..
            } => tr!("chooser.select"),
            Self::Open { .. } => tr!("file.open"),
            _ => tr!("chooser.save"),
        }
    }
}

pub struct Row {
    pub entry: Entry,
    pub folder: bool,
}

pub fn list(
    folder: &Path,
    hidden: bool,
    folders: bool,
    filter: Option<&FileFilter>,
    cancelled: &AtomicBool,
) -> io::Result<Vec<Row>> {
    let mut globs = globset::GlobSetBuilder::new();
    let mut mime = Vec::new();
    if let Some(f) = filter {
        for pattern in f.pattern_filters() {
            if let Ok(g) = Glob::new(pattern) {
                globs.add(g);
            }
        }
        mime = f.mimetype_filters();
    }
    let globs = globs.build().map_err(io::Error::other)?;
    let mut rows = Vec::new();
    for item in vfs::read_directory(folder, || cancelled.load(Ordering::Relaxed))?.entries {
        if cancelled.load(Ordering::Relaxed) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        if !hidden && item.name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let dir = item.kind == vfs::EntryKind::Directory
            || (item.kind == vfs::EntryKind::Symlink && item.path.is_dir());
        if !dir
            && (folders
                || (filter.is_some()
                    && !globs.is_match(&item.name)
                    && !matches_mime(&item.name, &mime)))
        {
            continue;
        }
        rows.push(Row {
            entry: item,
            folder: dir,
        });
    }
    rows.sort_unstable_by(|a, b| {
        b.folder
            .cmp(&a.folder)
            .then_with(|| vfs::natural_name(&a.entry.name, &b.entry.name))
    });
    Ok(rows)
}

fn matches_mime(name: &OsStr, types: &[&str]) -> bool {
    !types.is_empty()
        && sys::mime::icon_names(name).0.is_some_and(|mime| {
            types.iter().any(|t| {
                *t == mime
                    || *t == "*/*"
                    || t.strip_suffix("/*").is_some_and(|major| {
                        mime.split_once('/').is_some_and(|(kind, _)| kind == major)
                    })
            })
        })
}

pub fn places() -> Vec<(String, PathBuf)> {
    let mut places = Vec::new();
    let mut seen = HashSet::new();
    let mut add = |path: PathBuf, label: Option<String>| {
        if path.is_absolute() && seen.insert(path.clone()) {
            let title = label.unwrap_or_else(|| {
                path.file_name()
                    .unwrap_or(path.as_os_str())
                    .to_string_lossy()
                    .into_owned()
            });
            places.push((title, path));
        }
    };
    if let Ok(workspace) = Workspace::load() {
        for bookmark in workspace
            .bookmarks
            .items()
            .iter()
            .filter(|b| b.kind == BookmarkKind::Directory)
        {
            add(bookmark.path.0.clone(), bookmark.label.clone());
        }
    }
    for path in crate::model::default_bookmarks()
        .into_iter()
        .filter(|p| p.is_dir())
    {
        add(path, None);
    }
    places
}

#[derive(Debug, PartialEq, Eq)]
pub struct Targets {
    pub paths: Vec<PathBuf>,
    pub conflicts: Vec<(PathBuf, FileIdentity)>,
}

pub fn valid_name(name: &Path) -> bool {
    name.file_name() == Some(name.as_os_str()) && !name.as_os_str().as_encoded_bytes().contains(&0)
}

// 只允许在确认的目录下拼接单个文件名，并区分文件不存在与父目录已移走。
pub fn targets(dir: &Path, names: &[PathBuf], cancelled: &AtomicBool) -> Option<Targets> {
    if names.is_empty() || !dir.is_absolute() || !dir.is_dir() {
        return None;
    }
    let mut seen = HashSet::new();
    let mut paths = Vec::new();
    let mut conflicts = Vec::new();
    for name in names {
        if cancelled.load(Ordering::Relaxed) || !valid_name(name) || !seen.insert(name) {
            return None;
        }
        let target = dir.join(name);
        match target.symlink_metadata() {
            // 指向普通文件的链接写入时会落到链接目标，同样需要确认覆盖；悬空链接仍然拒绝。
            Ok(m)
                if m.is_file()
                    || (m.is_symlink() && target.metadata().is_ok_and(|t| t.is_file())) =>
            {
                conflicts.push((target.clone(), FileIdentity::from_metadata(&m).ok()?))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            _ => return None,
        }
        paths.push(target);
    }
    dir.is_dir().then_some(Targets { paths, conflicts })
}

// 路径栏和文件名框共用：展开 `~`，相对路径以当前目录为基准。
pub fn resolve(input: &str, base: &Path, home: &Path) -> PathBuf {
    match input.strip_prefix('~') {
        Some("") => home.to_owned(),
        Some(rest) if rest.starts_with('/') => home.join(rest.trim_start_matches('/')),
        _ => base.join(input),
    }
}

// 保存时默认只选中主文件名，隐藏文件的前导点不算扩展名。
pub fn stem_len(name: &str) -> usize {
    name.rfind('.').filter(|&i| i > 0).unwrap_or(name.len())
}

pub fn validate(
    mode: &Mode,
    dir: &Path,
    selected: Vec<PathBuf>,
    cancelled: &AtomicBool,
) -> Option<Targets> {
    match mode {
        Mode::Save(name) => targets(dir, std::slice::from_ref(name), cancelled),
        Mode::Batch(names) => targets(
            selected.first().map_or(dir, PathBuf::as_path),
            names,
            cancelled,
        ),
        Mode::Open { directory, .. } => {
            let paths = if *directory && selected.is_empty() {
                vec![dir.to_owned()]
            } else {
                selected
            };
            (!paths.is_empty()
                && paths.iter().all(|p| {
                    !cancelled.load(Ordering::Relaxed)
                        && if *directory { p.is_dir() } else { p.is_file() }
                }))
            .then_some(Targets {
                paths,
                conflicts: Vec::new(),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, os::unix::ffi::OsStrExt as _};
    #[test]
    fn save_targets_stay_in_the_selected_directory() {
        let root = std::env::temp_dir().join(format!("ktfm-test-targets-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let dir = root.as_path();
        let targets = |p: &Path, names: &[PathBuf]| targets(p, names, &AtomicBool::new(false));
        for invalid in ["", "..", ".", "a/", "/etc/passwd", "../x", "sub/f", "a\0b"] {
            assert!(targets(dir, &[invalid.into()]).is_none());
        }
        assert!(targets(dir, &["a".into(), "a".into()]).is_none());
        assert_eq!(
            targets(dir, &["b".into(), "一 #.txt".into()]).map(|t| t.paths),
            Some(vec![dir.join("b"), dir.join("一 #.txt")])
        );
        fs::write(dir.join("b"), []).unwrap();
        let names = ["a".into(), "b".into()];
        let raw = PathBuf::from(OsStr::from_bytes(b"\xff.txt"));
        let result = validate(
            &Mode::Save(raw.clone()),
            dir,
            Vec::new(),
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.paths, [dir.join(raw)]);
        assert!(
            validate(
                &Mode::Batch(names.to_vec()),
                dir,
                Vec::new(),
                &AtomicBool::new(true)
            )
            .is_none()
        );
        let before = targets(dir, &names).unwrap();
        assert_eq!(before.conflicts.len(), 1);
        fs::write(dir.join("a"), []).unwrap();
        assert_ne!(targets(dir, &names).unwrap(), before);
        fs::remove_dir_all(dir).unwrap();
        assert!(targets(dir, &names).is_none());
    }
    #[test]
    fn symlinked_files_need_confirmation_and_dangling_links_are_rejected() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("ktfm-test-links-{}", std::process::id()));
        fs::create_dir_all(&dir)?;
        fs::write(dir.join("real"), [])?;
        std::os::unix::fs::symlink(dir.join("real"), dir.join("link"))?;
        std::os::unix::fs::symlink(dir.join("missing"), dir.join("dangling"))?;
        std::os::unix::fs::symlink(&dir, dir.join("folder"))?;
        let check = |name: &str| targets(&dir, &[name.into()], &AtomicBool::new(false));
        assert_eq!(check("link").map(|t| t.conflicts.len()), Some(1));
        assert!(check("dangling").is_none());
        assert!(check("folder").is_none());
        fs::remove_dir_all(dir)
    }
    #[test]
    fn typed_paths_expand_home_and_stems_skip_extensions() {
        let (base, home) = (Path::new("/data"), Path::new("/home/u"));
        assert_eq!(resolve("~", base, home), home);
        assert_eq!(resolve("~/a/b", base, home), home.join("a/b"));
        assert_eq!(resolve("~x", base, home), base.join("~x"));
        assert_eq!(resolve("sub/f.txt", base, home), base.join("sub/f.txt"));
        assert_eq!(resolve("/tmp", base, home), Path::new("/tmp"));
        assert_eq!(stem_len("a.tar.gz"), 5);
        assert_eq!(stem_len(".bashrc"), 7);
        assert_eq!(stem_len("文件"), "文件".len());
    }
    #[test]
    fn filters_keep_directories_and_hide_dot_files() -> io::Result<()> {
        let dir = std::env::temp_dir().join(format!("ktfm-test-chooser-{}", std::process::id()));
        fs::create_dir_all(dir.join("folder"))?;
        for file in ["a.txt", "b.png", ".c.txt"] {
            fs::write(dir.join(file), [])?;
        }
        let filter = FileFilter::new("Text").glob("*.txt");
        let list = |path: &Path, hidden, folders, filter: Option<&FileFilter>| {
            list(path, hidden, folders, filter, &AtomicBool::new(false))
        };
        assert!(super::list(&dir, false, false, None, &AtomicBool::new(true)).is_err());
        let rows = list(&dir, false, false, Some(&filter))?;
        assert_eq!(rows.len(), 2);
        assert!(rows[0].folder);
        assert_eq!(rows[1].entry.path, dir.join("a.txt"));
        assert_eq!(list(&dir, true, true, None)?.len(), 1);
        assert_eq!(list(&dir, true, false, Some(&filter))?.len(), 3);
        fs::remove_dir_all(dir)
    }
}
