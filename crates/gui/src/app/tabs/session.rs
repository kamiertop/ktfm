use super::{App, BrowserPane, BrowserTab, PaneLayout, PaneNavigation};
use crate::app::panes::clamp_zoom_step;
use crate::app::workspace::WorkspaceWriter;
use gpui_kit::Window;
use gpui_kit::prelude::*;
use settings::config::tab::{Location, PaneSession, Session, TabSession};
use settings::config::view::ViewMode;
use settings::config::workspace::Workspace;
use settings::tag::Tag;
use std::path::PathBuf;
use std::time::Duration;
use uuid::Uuid;

use crate::app::file_table::sort_column;
use daemon::browse::{FileSort, SortDirection};
use settings::config::file_columns::FileColumn;

struct PaneSeed {
    locked: bool,
    sort: FileSort,
    navigation: PaneNavigation,
    mode: Option<ViewMode>,
    zoom: i8,
}

pub(in crate::app) struct TabSeed {
    pinned: bool,
    id: Uuid,
    panes: Vec<PaneSeed>,
    active_pane: usize,
    layout: PaneLayout,
}

impl TabSeed {
    pub(in crate::app) fn revealing(path: PathBuf, files: Vec<PathBuf>) -> Self {
        let mut seed = Self::single(Some(Location::directory(path)));
        let navigation = &mut seed.panes[0].navigation;
        navigation.show_hidden = files.iter().any(|file| {
            file.file_name()
                .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."))
        });
        navigation.initial_selection = files;
        seed
    }

    pub(in crate::app) fn single(location: Option<Location>) -> Self {
        Self {
            pinned: false,
            id: Uuid::new_v4(),
            panes: vec![PaneSeed {
                locked: false,
                sort: FileSort::default(),
                navigation: PaneNavigation::new(location),
                mode: None,
                zoom: 0,
            }],
            active_pane: 0,
            layout: PaneLayout::default(),
        }
    }

    pub(super) fn new_in_view(location: Option<Location>, pane: &BrowserPane) -> Self {
        let mut seed = Self::single(location);
        seed.panes[0].mode = Some(pane.view_mode);
        seed.panes[0].zoom = pane.zoom_step;
        seed
    }

    pub(super) fn from_pane(pane: &BrowserPane) -> Self {
        Self {
            pinned: false,
            id: Uuid::new_v4(),
            panes: vec![Self::copy_pane(pane)],
            active_pane: 0,
            layout: PaneLayout::default(),
        }
    }

    fn copy_pane(pane: &BrowserPane) -> PaneSeed {
        let mut navigation = pane.navigation.copy_for_window();
        navigation
            .browse_state
            .get_or_insert_with(|| pane.browser.copy_browse_state());
        PaneSeed {
            locked: pane.locked,
            sort: pane.browser.sort(),
            navigation,
            mode: Some(pane.view_mode),
            zoom: pane.zoom_step,
        }
    }

    pub(in crate::app) fn build(self, window: &mut Window, cx: &mut Context<App>) -> BrowserTab {
        let panes = self
            .panes
            .into_iter()
            .map(
                |PaneSeed {
                     locked,
                     sort,
                     navigation,
                     mode,
                     zoom,
                 }| {
                    let mut pane = BrowserPane::new(navigation, window, cx);
                    pane.locked = locked;
                    pane.browser.restore_sort(pane.navigation.location(), sort);
                    pane.view_mode = mode.unwrap_or(pane.view_mode);
                    pane.zoom_step = clamp_zoom_step(pane.view_mode, zoom);
                    pane
                },
            )
            .collect();
        BrowserTab {
            pinned: self.pinned,
            id: self.id,
            panes,
            active_pane: self.active_pane,
            pane_layout: self.layout,
        }
    }
}

impl BrowserTab {
    pub(super) fn copy_for_window(&self) -> TabSeed {
        TabSeed {
            pinned: false,
            id: Uuid::new_v4(),
            panes: self.panes.iter().map(TabSeed::copy_pane).collect(),
            active_pane: self.active_pane,
            layout: PaneLayout {
                columns: self.pane_layout.columns.clone(),
            },
        }
    }

    fn snapshot(&self) -> Option<TabSession> {
        Some(TabSession {
            pinned: self.pinned,
            id: self.id,
            columns: self.pane_layout.columns.clone(),
            active_pane: self.active_pane,
            panes: self
                .panes
                .iter()
                .map(|pane| {
                    Some(PaneSession {
                        locked: pane.locked,
                        sort: pane
                            .browser
                            .sort()
                            .selection()
                            .and_then(|(column, direction)| {
                                let key = FileColumn::ALL
                                    .into_iter()
                                    .find(|key| sort_column(*key) == Some(column))?;
                                Some((key, direction == SortDirection::Descending))
                            }),
                        location: pane.navigation.location()?.clone(),
                        show_hidden: pane.navigation.show_hidden,
                        view_mode: Some(pane.view_mode),
                        zoom_step: pane.zoom_step,
                    })
                })
                .collect::<Option<_>>()?,
        })
    }
}

pub(in crate::app) fn restore_tabs(
    workspace: &Workspace,
    tags: Option<&Tag>,
    home: Option<PathBuf>,
) -> (Vec<TabSeed>, usize) {
    let (mut tabs, active) = restore_session(&workspace.session, tags, home.clone());
    if tabs.is_empty() {
        tabs.push(TabSeed::single(home.map(Location::directory)));
    }
    (tabs, active)
}

/// 显式切换时不能用启动时的默认标签页掩盖损坏的布局。
pub(in crate::app) fn restore_named_tabs(
    session: &Session,
    tags: Option<&Tag>,
    home: Option<PathBuf>,
) -> Option<(Vec<TabSeed>, usize)> {
    let (tabs, active) = restore_session(session, tags, home);
    if tabs.is_empty()
        || tabs.len() != session.tabs.len()
        || session.active.is_some_and(|id| tabs[active].id != id)
        || tabs.iter().zip(&session.tabs).any(|(tab, saved)| {
            tab.active_pane != saved.active_pane
                || tab
                    .panes
                    .iter()
                    .zip(&saved.panes)
                    .any(|(pane, original)| pane.navigation.location() != Some(&original.location))
        })
    {
        return None;
    }
    Some((tabs, active))
}

fn restore_session(
    session: &Session,
    tags: Option<&Tag>,
    home: Option<PathBuf>,
) -> (Vec<TabSeed>, usize) {
    let mut tabs = Vec::new();
    for item in &session.tabs {
        let Some(layout) = PaneLayout::restore(item.columns.clone(), item.panes.len()) else {
            continue;
        };
        if tabs.iter().any(|tab: &TabSeed| tab.id == item.id) {
            continue;
        }
        let panes = item
            .panes
            .iter()
            .map(|pane| {
                let valid = match &pane.location {
                    Location::Directory { path } => path.0.is_absolute(),
                    Location::Tag { id } => tags.is_none_or(|tags| tags.get(*id).is_some()),
                    Location::Recent => true,
                    Location::Trash => cfg!(target_os = "linux"),
                    Location::TrashFolder { root, relative, .. } => {
                        cfg!(target_os = "linux")
                            && root.0.is_absolute()
                            && relative.0.is_relative()
                    }
                };
                let location = if valid {
                    Some(pane.location.clone())
                } else {
                    home.clone().map(Location::directory)
                };
                let mut nav = PaneNavigation::new(location);
                nav.show_hidden = pane.show_hidden;
                PaneSeed {
                    locked: pane.locked && valid,
                    sort: pane
                        .sort
                        .and_then(|(column, descending)| {
                            Some(FileSort::new(
                                sort_column(column)?,
                                if descending {
                                    SortDirection::Descending
                                } else {
                                    SortDirection::Ascending
                                },
                            ))
                        })
                        .unwrap_or_default(),
                    navigation: nav,
                    mode: pane.view_mode,
                    zoom: pane.zoom_step,
                }
            })
            .collect();
        tabs.push(TabSeed {
            pinned: item.pinned,
            id: item.id,
            layout,
            panes,
            active_pane: item.active_pane.min(item.panes.len() - 1),
        });
    }
    let active = tabs
        .iter()
        .position(|tab| Some(tab.id) == session.active)
        .unwrap_or(0);
    (tabs, active)
}

impl App {
    pub(in crate::app) fn session_snapshot(&self) -> Session {
        Session {
            tabs: self.tabs.iter().filter_map(BrowserTab::snapshot).collect(),
            active: Some(self.tab().id),
        }
    }

    pub(in crate::app) fn save_workspace(&mut self, cx: &mut Context<Self>) {
        if self.persist_session && self.workspace_writable {
            // 先合并连续切换和拖动，再构造包含所有窗格的快照。
            let timer = cx.background_executor().timer(Duration::from_millis(250));
            self.session_save = Some(cx.spawn(async move |owner, cx| {
                timer.await;
                let _ = owner.update(cx, |app, cx| {
                    app.session_save = None;
                    cx.global::<WorkspaceWriter>()
                        .clone()
                        .save_session(app.session_snapshot(), cx);
                });
            }));
        }
        cx.notify();
    }

    pub(in crate::app) fn flush_session(&mut self, writer: &WorkspaceWriter) {
        // 关闭主窗口和退出应用都可能先于定时器，最后一次变更只提交一次。
        if self.session_save.take().is_some() {
            writer.save_final_session(self.session_snapshot());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Location, PaneSession, TabSession, Tag, Uuid, Workspace, restore_tabs};
    #[test]
    fn reveal_keeps_selection_until_activation_and_shows_hidden_targets() {
        use std::path::PathBuf;

        let paths = vec![
            PathBuf::from("/shots/.hidden.png"),
            "/shots/image.png".into(),
        ];
        let tab = super::TabSeed::revealing("/shots".into(), paths.clone());
        let navigation = &tab.panes[0].navigation;
        assert_eq!(
            navigation.location(),
            Some(&Location::directory("/shots".into()))
        );
        assert!(navigation.show_hidden);
        assert_eq!(navigation.initial_selection, paths);
    }

    #[test]
    fn named_workspace_does_not_replace_invalid_layout_with_home() {
        let mut workspace = Workspace::default();
        let id = Uuid::new_v4();
        workspace.session.tabs.push(TabSession {
            pinned: false,
            id,
            columns: vec![settings::config::tab::PaneColumn::default()],
            panes: vec![PaneSession {
                locked: false,
                sort: None,
                location: Location::directory("/tmp".into()),
                show_hidden: false,
                view_mode: None,
                zoom_step: 0,
            }],
            active_pane: 0,
        });
        assert!(super::restore_named_tabs(&workspace.session, None, None).is_some());
        workspace.session.active = Some(Uuid::new_v4());
        assert!(super::restore_named_tabs(&workspace.session, None, None).is_none());
        workspace.session.active = Some(id);
        workspace.session.tabs[0].columns.clear();
        assert!(super::restore_named_tabs(&workspace.session, None, None).is_none());
        assert_eq!(restore_tabs(&workspace, None, None).0.len(), 1);
    }

    #[test]
    fn restore_keeps_independent_layouts_and_active_panes() {
        use settings::config::tab::PaneColumn;
        let mut workspace = Workspace::default();
        let pane = |dir: &str| PaneSession {
            locked: false,
            sort: None,
            location: Location::directory(dir.into()),
            show_hidden: false,
            view_mode: None,
            zoom_step: 0,
        };
        let single = TabSession {
            pinned: false,
            id: Uuid::new_v4(),
            columns: vec![PaneColumn::default()],
            panes: vec![pane("/one")],
            active_pane: 0,
        };
        let split = TabSession {
            pinned: false,
            id: Uuid::new_v4(),
            columns: vec![
                PaneColumn {
                    width_ratio: 0.25,
                    ..Default::default()
                },
                PaneColumn {
                    width_ratio: 0.75,
                    ..Default::default()
                },
            ],
            panes: vec![pane("/left"), pane("/right")],
            active_pane: 1,
        };
        workspace.session.active = Some(split.id);
        workspace.session.tabs = vec![single, split];
        workspace.session.tabs[1].pinned = true;
        workspace.session.tabs[1].panes[1].locked = true;
        workspace.session.tabs[1].panes[1].sort = Some((super::FileColumn::Size, true));
        let (tabs, active) = restore_tabs(&workspace, None, None);
        assert_eq!(active, 1);
        assert!(tabs[1].pinned && tabs[1].panes[1].locked);
        assert_eq!(tabs[0].panes.len(), 1);
        assert_eq!(tabs[0].active_pane, 0);
        assert_eq!(tabs[1].active_pane, 1);
        assert!(tabs[1].panes[0].sort.is_default());
        assert!(
            tabs[1].panes[1].sort.selection()
                == Some((
                    daemon::browse::SortColumn::Size,
                    super::SortDirection::Descending
                ))
        );
        assert_eq!(
            tabs[1].panes[1].navigation.location(),
            Some(&Location::directory("/right".into()))
        );
        assert!((tabs[1].layout.columns[0].width_ratio - 0.25).abs() < f32::EPSILON);
    }

    #[test]
    fn restores_valid_tabs_and_falls_back_when_the_active_tag_is_missing() {
        let id = Uuid::new_v4();
        let mut workspace = Workspace::default();
        workspace.session.active = Some(id);
        workspace.session.tabs = vec![TabSession {
            pinned: false,
            id,
            columns: vec![settings::config::tab::PaneColumn {
                rows: 2,
                ..Default::default()
            }],
            panes: [
                Location::directory("/tmp".into()),
                Location::Tag { id: Uuid::new_v4() },
            ]
            .into_iter()
            .map(|location| PaneSession {
                locked: false,
                sort: None,
                location,
                show_hidden: true,
                view_mode: None,
                zoom_step: 0,
            })
            .collect(),
            active_pane: 1,
        }];
        let (tabs, active) = restore_tabs(&workspace, Some(&Tag::default()), Some("/".into()));
        assert_eq!(active, 0);
        assert_eq!(tabs[0].active_pane, 1);
        assert_eq!(
            tabs[0].panes[1].navigation.location(),
            Some(&Location::directory("/".into()))
        );
        assert!(tabs[0].panes[0].navigation.show_hidden);
    }
}
