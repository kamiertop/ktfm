use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::{fs, io};

use directories::ProjectDirs;
use serde::{Deserialize, Serialize};

use super::bookmark::Bookmarks;
use super::file_columns::FileListColumns;
use super::tab::Session;
use super::{APP_NAME, AppConfig};
use crate::{Error, Result};

const FILE_NAME: &str = "workspace.toml";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Workspace {
    pub bookmarks: Bookmarks,
    pub directory_modes: Vec<(SavedPath, super::view::ViewMode)>,
    pub favorite_commands: Vec<String>,
    #[serde(rename = "tab_session")]
    pub session: Session,
    pub workspaces: BTreeMap<String, Session>,
    pub recent: Vec<RecentEntry>,
    pub file_list_columns: FileListColumns,
    /// 上次记住的窗口大小，下次启动时恢复
    pub window_size: Option<WindowSize>,
    /// 上次记住的侧边栏宽度，逻辑像素
    pub sidebar_width: Option<f32>,
    /// 是否已把 XDG 常用目录（不含主目录，主目录固定在侧栏顶部）播种
    /// 为书签。只播种一次，之后用户的删除不会被下次启动重新加回。
    pub default_directories_seeded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntry {
    pub path: SavedPath,
    pub directory: bool,
}
impl RecentEntry {
    pub fn path(&self) -> &Path {
        &self.path.0
    }
}

/// 记住的窗口大小（逻辑像素）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSize {
    pub width: f32,
    pub height: f32,
}

impl WindowSize {
    /// 丢弃 NaN/无穷/过小等异常值，避免把不可用的尺寸写进工作区。
    pub fn sanitize(self) -> Option<Self> {
        (self.width.is_finite() && self.height.is_finite() && self.width >= 1. && self.height >= 1.)
            .then_some(self)
    }
}

impl Workspace {
    pub fn load() -> Result<Self> {
        Self::load_from(&Self::path()?)
    }

    /// 在跨进程锁内读取最新工作区并更新，锁文件本身不会被原子替换。
    pub fn update(change: impl FnOnce(&mut Self)) -> Result<Self> {
        Self::try_update(|workspace| {
            change(workspace);
            Ok(())
        })
    }

    /// 在同一把锁内校验并修改，校验失败时不触碰原文件。
    pub fn try_update(change: impl FnOnce(&mut Self) -> Result<()>) -> Result<Self> {
        Self::update_at(&Self::path()?, change)
    }

    fn update_at(path: &Path, change: impl FnOnce(&mut Self) -> Result<()>) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let _lock = crate::file_lock::acquire(&path.with_extension("lock"))?;
        let mut workspace = Self::load_from(path)?;
        change(&mut workspace)?;
        workspace.save_to(path)?;
        Ok(workspace)
    }

    pub fn path() -> Result<PathBuf> {
        let dirs = ProjectDirs::from("", "", APP_NAME).ok_or(Error::NoConfigDir)?;
        Ok(dirs.config_dir().join(FILE_NAME))
    }

    fn load_from(path: &Path) -> Result<Self> {
        match fs::read_to_string(path) {
            Ok(content) => Ok(toml::from_str(&content)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn save_to(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        AppConfig::atomic_write(path, &toml::to_string_pretty(self)?)
    }
}

/// 普通路径用字符串存储，非 UTF-8 路径保留操作系统原始编码。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(from = "PathEncoding", into = "PathEncoding")]
pub struct SavedPath(pub PathBuf);

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum PathEncoding {
    Text(String),
    Native(OsString),
}

impl From<SavedPath> for PathEncoding {
    fn from(path: SavedPath) -> Self {
        match path.0.into_os_string().into_string() {
            Ok(text) => Self::Text(text),
            Err(native) => Self::Native(native),
        }
    }
}

impl From<PathEncoding> for SavedPath {
    fn from(encoding: PathEncoding) -> Self {
        Self(match encoding {
            PathEncoding::Text(text) => text.into(),
            PathEncoding::Native(native) => native.into(),
        })
    }
}

impl std::borrow::Borrow<Path> for SavedPath {
    fn borrow(&self) -> &Path {
        &self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::bookmark::BookmarkKind;
    use crate::config::tab::{Location, PaneColumn, PaneSession, TabSession};

    use uuid::Uuid;

    #[test]
    fn missing_workspace_is_created_on_first_update() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("ktfm-test-first-save-{}", Uuid::new_v4()));
        let path = dir.join(FILE_NAME);
        assert_eq!(
            Workspace::load_from(&path)?.favorite_commands,
            Vec::<String>::new()
        );
        assert!(!path.exists());
        Workspace::update_at(&path, |workspace| {
            workspace.favorite_commands.push("复制".into());
            Ok(())
        })?;
        assert_eq!(Workspace::load_from(&path)?.favorite_commands, ["复制"]);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn interrupted_write_keeps_last_committed_workspace() -> Result<()> {
        use crate::config::view::ViewMode;
        let dir = std::env::temp_dir().join(format!("ktfm-test-recovery-{}", Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let path = dir.join(FILE_NAME);
        #[cfg(unix)]
        let folder = {
            use std::os::unix::ffi::OsStringExt;
            SavedPath(OsString::from_vec(vec![b'/', 0xff]).into())
        };
        #[cfg(not(unix))]
        let folder = SavedPath("测试".into());
        let saved = Workspace::update_at(&path, |ws| {
            ws.directory_modes.push((folder, ViewMode::Grid));
            ws.favorite_commands.push("复制".into());
            Ok(())
        })?;
        fs::write(dir.join(".workspace.toml.incomplete"), "tab_session = {")?;
        let recovered = Workspace::load_from(&path)?;
        assert_eq!(saved.directory_modes, recovered.directory_modes);
        assert_eq!(saved.favorite_commands, recovered.favorite_commands);
        fs::remove_dir_all(dir)?;
        Ok(())
    }
    #[test]
    fn recent_paths_round_trip() {
        let mut workspace = Workspace::default();
        workspace.recent.push(RecentEntry {
            path: SavedPath("/new".into()),
            directory: true,
        });
        let encoded = toml::to_string_pretty(&workspace).unwrap();
        assert_eq!(
            toml::from_str::<Workspace>(&encoded).unwrap().recent,
            workspace.recent
        );
    }
    #[test]
    fn workspace_without_seed_flag_reads_as_unseeded() {
        // 没有播种标记的工作区视为未播种；置位后随文件持久化。
        let mut workspace: Workspace = toml::from_str("").unwrap();
        assert!(!workspace.default_directories_seeded);
        workspace.default_directories_seeded = true;
        let text = toml::to_string_pretty(&workspace).unwrap();
        assert!(text.contains("default_directories_seeded = true"));
    }

    #[test]
    fn rejected_update_keeps_file_unchanged() -> Result<()> {
        let dir =
            std::env::temp_dir().join(format!("ktfm-test-workspace-reject-{}", Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let file = dir.join(FILE_NAME);
        let original = "# 保留注释\nunknown = 42\n";
        fs::write(&file, original)?;
        let result = Workspace::update_at(&file, |workspace| {
            workspace.session.active = Some(Uuid::new_v4());
            Err(io::Error::other("工作区已变化").into())
        });
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(file)?, original);
        fs::remove_dir_all(dir)?;
        Ok(())
    }

    #[test]
    fn concurrent_workspace_updates_preserve_bookmarks_and_session() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("ktfm-test-workspace-lock-{}", Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let result = (|| {
            let file = dir.join(FILE_NAME);
            let start = std::sync::Barrier::new(2);
            let active = Uuid::new_v4();
            std::thread::scope(|scope| {
                let first = scope.spawn(|| {
                    start.wait();
                    Workspace::update_at(&file, |workspace| {
                        workspace
                            .bookmarks
                            .add(dir.join("a"), BookmarkKind::Directory);
                        Ok(())
                    })
                });
                start.wait();
                Workspace::update_at(&file, |workspace| {
                    workspace.session.active = Some(active);
                    workspace
                        .bookmarks
                        .add(dir.join("b"), BookmarkKind::Directory);
                    Ok(())
                })?;
                first.join().expect("工作区写入线程正常结束")?;
                Ok::<_, Error>(())
            })?;

            let workspace = Workspace::load_from(&file)?;
            assert_eq!(workspace.session.active, Some(active));
            assert_eq!(workspace.bookmarks.items().len(), 2);
            Ok(())
        })();
        fs::remove_dir_all(dir)?;
        result
    }

    #[test]
    fn restores_bookmarks_and_active_tab() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("ktfm-test-workspace-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let result = (|| {
            let file = dir.join(FILE_NAME);
            assert_eq!(Workspace::load_from(&file)?.session.tabs, []);

            let mut workspace = Workspace::default();
            let directory = dir.join("照片");
            let favorite = workspace
                .bookmarks
                .add(directory.clone(), BookmarkKind::Directory);
            assert_eq!(
                workspace
                    .bookmarks
                    .add(directory.clone(), BookmarkKind::Directory),
                favorite
            );
            let file_path = dir.join("照片.jpg");
            let bookmark = workspace
                .bookmarks
                .add(file_path.clone(), BookmarkKind::File);
            workspace.bookmarks.rename(bookmark, Some("封面".into()));
            let tag = Uuid::new_v4();
            let id = Uuid::new_v4();
            workspace.session.tabs = [
                Location::directory(directory.clone()),
                Location::Tag { id: tag },
                Location::Trash,
            ]
            .into_iter()
            .enumerate()
            .map(|(i, location)| TabSession {
                pinned: false,
                id: if i == 1 { id } else { Uuid::new_v4() },
                columns: vec![PaneColumn::default()],
                active_pane: 0,
                panes: vec![PaneSession {
                    locked: false,
                    sort: None,
                    location,
                    show_hidden: i == 0,
                    view_mode: None,
                    zoom_step: 0,
                }],
            })
            .collect();
            workspace.session.active = Some(id);
            workspace.session.tabs[0].panes[0].sort =
                Some((crate::config::file_columns::FileColumn::Size, true));
            workspace
                .workspaces
                .insert("研究.项目".into(), workspace.session.clone());
            workspace.save_to(&file)?;
            let saved = Workspace::load_from(&file)?;
            assert_eq!(saved.workspaces["研究.项目"], workspace.session);

            let restored = Workspace::load_from(&file)?;
            assert!(restored.session.tabs[0].panes[0].show_hidden);
            assert!(!restored.session.tabs[1].panes[0].show_hidden);
            assert_eq!(restored.bookmarks.find(&directory).unwrap().id, favorite);
            let file_bookmark = restored.bookmarks.find(&file_path).unwrap();
            assert_eq!(file_bookmark.kind, BookmarkKind::File);
            assert_eq!(file_bookmark.label.as_deref(), Some("封面"));
            assert_eq!(restored.session.active, Some(id));
            assert_eq!(
                restored.session.tabs[1].panes[0].location,
                Location::Tag { id: tag }
            );
            assert_eq!(restored.session.tabs[2].panes[0].location, Location::Trash);
            Ok(())
        })();
        fs::remove_dir_all(dir)?;
        result
    }

    #[test]
    fn restores_six_panes_with_independent_column_splits() -> Result<()> {
        use crate::config::view::ViewMode;

        let pane = |index: i8| PaneSession {
            locked: false,
            sort: None,
            show_hidden: false,
            location: Location::directory(format!("/pane/{index}").into()),
            zoom_step: (index - 2).min(1),
            view_mode: Some(if index == 0 {
                ViewMode::Grid
            } else {
                ViewMode::List
            }),
        };
        let mut workspace = Workspace::default();
        let id = Uuid::new_v4();
        workspace.session.active = Some(id);
        workspace.session.tabs.push(TabSession {
            pinned: false,
            id,
            columns: [(2, [2, 1], 0.35), (2, [1, 1], 0.5), (1, [1, 1], 0.75)]
                .into_iter()
                .map(|(rows, row_panes, top_ratio)| PaneColumn {
                    rows,
                    row_panes,
                    width_ratio: 1. / 3.,
                    top_ratio,
                    ..PaneColumn::default()
                })
                .collect(),
            panes: (0..6).map(pane).collect(),
            active_pane: 5,
        });

        let restored: Workspace = toml::from_str(&toml::to_string_pretty(&workspace)?)?;
        assert_eq!(restored.session.active, Some(id));
        let grid = &restored.session.tabs[0];
        assert_eq!(grid.active_pane, 5);
        assert_eq!(grid.panes[0].view_mode, Some(ViewMode::Grid));
        assert_eq!(grid.panes[0].zoom_step, -2);
        assert_eq!(
            grid.columns
                .iter()
                .map(|column| column.top_ratio)
                .collect::<Vec<_>>(),
            [0.35, 0.5, 0.75]
        );
        assert_eq!(grid.columns[0].row_panes, [2, 1]);
        assert_eq!(grid.columns[0].pane_count(), 3);
        assert_eq!(grid.panes.len(), 6);
        assert_eq!(grid.panes[5].view_mode, Some(ViewMode::List));
        assert_eq!(grid.panes[5].zoom_step, 1);
        assert_eq!(
            grid.panes[5].location,
            Location::directory("/pane/5".into())
        );
        Ok(())
    }

    #[test]
    fn window_size_roundtrips_and_defaults_to_none() -> Result<()> {
        let dir = std::env::temp_dir().join(format!("ktfm-test-window-size-{}", Uuid::new_v4()));
        fs::create_dir(&dir)?;
        let result = (|| {
            let file = dir.join(FILE_NAME);
            let workspace = Workspace {
                window_size: Some(WindowSize {
                    width: 1440.,
                    height: 860.,
                }),
                ..Workspace::default()
            };
            workspace.save_to(&file)?;

            let restored = Workspace::load_from(&file)?;
            assert_eq!(
                restored.window_size,
                Some(WindowSize {
                    width: 1440.,
                    height: 860.,
                })
            );

            Ok(())
        })();
        fs::remove_dir_all(dir)?;
        result
    }

    #[test]
    fn sidebar_width_roundtrips_and_defaults_to_none() -> Result<()> {
        let mut workspace = Workspace::default();
        assert_eq!(workspace.sidebar_width, None);
        workspace.sidebar_width = Some(240.);
        let text = toml::to_string_pretty(&workspace)?;
        let restored: Workspace = toml::from_str(&text)?;
        assert_eq!(restored.sidebar_width, Some(240.));
        Ok(())
    }

    #[test]
    fn window_size_sanitizes_invalid_values() {
        assert_eq!(
            WindowSize {
                width: 800.,
                height: 600.
            }
            .sanitize(),
            Some(WindowSize {
                width: 800.,
                height: 600.
            })
        );
        assert_eq!(
            WindowSize {
                width: f32::NAN,
                height: 600.
            }
            .sanitize(),
            None
        );
        assert_eq!(
            WindowSize {
                width: 0.,
                height: 600.
            }
            .sanitize(),
            None,
            "过小的尺寸不应写入工作区"
        );
    }

    #[cfg(unix)]
    #[test]
    fn preserves_non_utf8_paths_in_toml() -> Result<()> {
        use std::os::unix::ffi::OsStringExt;

        let raw = PathBuf::from(OsString::from_vec(b"/tmp/non-utf8-\xff".to_vec()));
        let mut workspace = Workspace::default();
        workspace.bookmarks.add(raw.clone(), BookmarkKind::File);
        let content = toml::to_string_pretty(&workspace)?;
        let restored: Workspace = toml::from_str(&content)?;
        assert!(restored.bookmarks.find(&raw).is_some());
        Ok(())
    }
}
